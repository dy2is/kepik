//! Generic direct Responses transport only, not an OAuth/SIWC connector.
//! Fixture cases come from OpenAI's [Errors and recovery] and [Models and inference].
//!
//! [Errors and recovery]: https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery
//! [Models and inference]: https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference

use std::future::Future;
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt};
use kepik_core::engine_error::{classify_provider_error, EngineError, ErrorClassification};
use kepik_core::provider::{
    ChatMessage, ChatToolCall, FinishReason, ProjectedRequest, ProviderClient, ProviderError,
    ProviderEvent, ProviderProtocol, ProviderStream, RequestOptions, ResponsesFailureKind,
    WireLayout,
};
use kepik_core::{recover_session, Engine, EngineEvent, RecoveryDisposition};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::timeout;

const MODEL: &str = "opaque-fixture-model";
const USAGE_LIMIT: &str = "subscription_sharing_usage_limit_exceeded";
const USAGE_UNAVAILABLE: &str = "subscription_sharing_usage_unavailable";
const CALL_ID: &str = "call_fixture_read";
const ITEM_ID: &str = "fc_fixture_read";

fn stateless_client(address: std::net::SocketAddr) -> ProviderClient {
    ProviderClient::with_direct_protocol(
        format!("http://{address}"),
        "",
        ProviderProtocol::OpenAiResponses,
    )
    .unwrap()
    .with_responses_storage_disabled()
}

async fn call(client: ProviderClient) -> Result<ProviderStream, ProviderError> {
    client
        .stream_chat(
            MODEL.into(),
            vec![ChatMessage {
                role: "user".into(),
                content: "Fixture input".into(),
                ..Default::default()
            }],
        )
        .await
}

async fn single_dispatch<R: Future<Output = ()>, C: Future<Output = ()>>(
    respond: impl FnOnce(TcpStream) -> R,
    check: impl FnOnce(ProviderClient) -> C,
) {
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = stateless_client(listener.local_addr().unwrap());
        let (accepted, first_connection) = oneshot::channel();
        let serve = async {
            let (socket, _) = listener.accept().await.unwrap();
            accepted.send(()).unwrap();
            respond(read_request(socket).await).await;
        };
        tokio::select! {
            _ = async { tokio::join!(serve, check(client)); } => {}
            _ = async {
                first_connection.await.unwrap();
                listener.accept().await.unwrap();
            } => panic!("unexpected second connection to the fixture"),
        }

        // The first response closes its connection. A redirect or another
        // dispatch must open a second one. Also check after the scenario
        // completes in case another dispatch was queued at the boundary.
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "unexpected second connection to the fixture"
        );
    })
    .await
    .expect("loopback Responses fixture timed out");
}

async fn read_request(socket: TcpStream) -> TcpStream {
    let (socket, body) = capture_request(socket).await;
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["stream"], true);
    assert_eq!(body["store"], false);
    assert!(body["input"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| { item["role"] == "user" && item["content"][0]["text"] == "Fixture input" }));
    socket
}

async fn capture_request(socket: TcpStream) -> (TcpStream, Value) {
    let mut request = BufReader::new(socket);
    let mut line = String::new();
    request.read_line(&mut line).await.unwrap();
    assert_eq!(line, "POST /v1/responses HTTP/1.1\r\n");
    let mut content_length = None;
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        let name = name.to_ascii_lowercase();
        assert!(
            !matches!(
                name.as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "x-api-key"
                    | "api-key"
                    | "x-goog-api-key"
            ),
            "the uncredentialed fixture unexpectedly sent {name}"
        );
        if name == "content-length" {
            content_length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let length = content_length.unwrap();
    // The composed system prompt is part of the request body now; 4 KiB was
    // sized for the old prompt and truncates a legitimate request.
    assert!(
        length <= 16_384,
        "unexpectedly large fixture request: {length}"
    );
    let mut body = vec![0; length];
    request.read_exact(&mut body).await.unwrap();
    assert!(request.buffer().is_empty(), "unexpected pipelined data");
    (request.into_inner(), serde_json::from_slice(&body).unwrap())
}

fn read_candidate(index: usize) -> (Value, [Value; 3]) {
    let arguments = r#"{ "path": "fixture-only.txt" }"#;
    let call = json!({
        "type": "function_call", "id": ITEM_ID, "call_id": CALL_ID,
        "name": "read", "arguments": arguments, "status": "completed"
    });
    let mut added = call.clone();
    added["arguments"] = json!("");
    added["status"] = json!("in_progress");
    let frames = [
        json!({"type": "response.output_item.added", "output_index": index, "item": added}),
        json!({"type": "response.function_call_arguments.done", "output_index": index,
            "item_id": ITEM_ID, "name": "read", "arguments": arguments}),
        json!({"type": "response.output_item.done", "output_index": index, "item": call}),
    ];
    (call, frames)
}

fn sse(frames: impl IntoIterator<Item = Value>) -> String {
    frames
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect()
}

async fn stream_history(
    client: &ProviderClient,
    layout: WireLayout,
    messages: Vec<ChatMessage>,
) -> Result<ProviderStream, ProviderError> {
    let protocol = ProviderProtocol::OpenAiResponses;
    let options = RequestOptions::default();
    match layout {
        WireLayout::Legacy => {
            client
                .stream_chat_with_protocol_options(protocol, MODEL.into(), messages, &options)
                .await
        }
        WireLayout::Projected => {
            client
                .stream_chat_projected(
                    protocol,
                    MODEL.into(),
                    &ProjectedRequest {
                        messages,
                        ..Default::default()
                    },
                    &options,
                )
                .await
        }
    }
}

#[tokio::test]
async fn responses_stateless_tool_history_is_refused_before_second_http() {
    const OPAQUE: &str = "fixture-opaque-reasoning-marker";
    const RESULT: &str = "fabricated read result";
    let text = |role: &str, content: &str| ChatMessage {
        role: role.into(),
        content: content.into(),
        ..Default::default()
    };
    for layout in [WireLayout::Legacy, WireLayout::Projected] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = stateless_client(listener.local_addr().unwrap());
        let server = TcpListener::from_std(listener.try_clone().unwrap()).unwrap();

        // Valid text-only continuation on the same client. The script then
        // injects a read candidate without advertising or invoking any tool.
        let mut history = vec![
            text("developer", "Answer briefly."),
            text("user", "What comes after A?"),
            text("assistant", "B."),
            text("user", "What does the fixture say?"),
        ];
        let serve = async {
            let (socket, _) = server.accept().await.unwrap();
            let (mut socket, request) = capture_request(socket).await;
            assert_eq!(
                request,
                json!({
                    "model": MODEL,
                    "input": [
                        {"role": "developer", "content": [{"type": "input_text", "text": "Answer briefly."}]},
                        {"role": "user", "content": [{"type": "input_text", "text": "What comes after A?"}]},
                        {"role": "assistant", "content": [{"type": "input_text", "text": "B."}]},
                        {"role": "user", "content": [{"type": "input_text", "text": "What does the fixture say?"}]},
                    ],
                    "store": false,
                    "stream": true,
                })
            );
            let reasoning = json!({
                "type": "reasoning", "id": "rs_fixture", "summary": [], "encrypted_content": OPAQUE
            });
            let (call, frames) = read_candidate(1);
            let body = sse([json!({
                "type": "response.output_item.done", "output_index": 0, "item": reasoning
            })]
            .into_iter()
            .chain(frames)
            .chain([json!({
                "type": "response.completed",
                "response": {"status": "completed", "output": [reasoning, call]},
            })]));
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        };
        let receive = async {
            stream_history(&client, layout, history.clone())
                .await
                .unwrap()
                .try_collect::<Vec<_>>()
                .await
                .unwrap()
        };
        let ((), events) = timeout(Duration::from_secs(5), async {
            tokio::join!(serve, receive)
        })
        .await
        .expect("loopback control timed out");
        let [ProviderEvent::Artifact(artifact), ProviderEvent::ToolCall(call), ProviderEvent::FinishMetadata(_), ProviderEvent::Finish(FinishReason::ToolCalls), ProviderEvent::Done] =
            events.as_slice()
        else {
            panic!("expected an artifact and exactly one call at successful completion");
        };
        assert_eq!(artifact["id"], "rs_fixture");
        assert_eq!(call.id, CALL_ID);
        assert_eq!(call.name, "read");
        assert_eq!(call.provider_index, 1);
        assert_eq!(call.arguments, json!({"path": "fixture-only.txt"}));

        let assistant_index = history.len();
        history.push(ChatMessage {
            tool_calls: Some(vec![ChatToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            }]),
            ..text("assistant", "")
        });
        let result_index = history.len();
        history.push(ChatMessage {
            tool_call_id: Some(call.id.clone()),
            tool_name: Some(call.name.clone()),
            ..text("tool", RESULT)
        });
        let mut wrong_id = history.clone();
        wrong_id[result_index].tool_call_id = Some(ITEM_ID.into());
        let mut unbound_artifact = history.clone();
        unbound_artifact[assistant_index].reasoning_signature = Some(OPAQUE.into());
        for (case, messages, expected) in [
            ("item ID in result", wrong_id, "call correlation"),
            (
                "unbound artifact",
                unbound_artifact,
                "issuer-bound artifact",
            ),
            (
                "matched but flattened",
                history,
                "bound native output batch",
            ),
        ] {
            let outcome = timeout(
                Duration::from_secs(2),
                stream_history(&client, layout, messages),
            )
            .await;
            assert!(
                matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                "{layout:?}/{case} attempted a second HTTP connection"
            );
            let Ok(Err(error @ ProviderError::Configuration(_))) = outcome else {
                panic!("{layout:?}/{case} did not return a configuration refusal");
            };
            assert_eq!(error.retry_class(), None);
            let message = error.to_string();
            assert!(message.contains(expected), "{layout:?}/{case}: {message}");
            for marker in [CALL_ID, ITEM_ID, OPAQUE, RESULT] {
                assert!(!message.contains(marker), "{layout:?}/{case} leaked input");
            }
        }
    }
}

#[tokio::test]
async fn responses_failure_after_provisional_text_is_not_completion() {
    const DELTA: &str = "Provisional text";

    for (frame, kind, code) in [
        (
            json!({"type": "response.failed", "response": {
                "id": "not_the_request_id", "status": "failed",
                "error": {"code": USAGE_LIMIT, "message": "never-display-message"},
                "usage": {"output_tokens": 4}, "output": ["never-display-output"],
            }}),
            ResponsesFailureKind::Failed,
            Some(USAGE_LIMIT),
        ),
        (
            json!({"type": "response.failed", "response": {
                "status": "failed", "error": {"code": USAGE_UNAVAILABLE}
            }}),
            ResponsesFailureKind::Failed,
            Some(USAGE_UNAVAILABLE),
        ),
        (
            json!({"type": "error", "code": USAGE_UNAVAILABLE, "message": "never-display-message"}),
            ResponsesFailureKind::ErrorEvent,
            Some(USAGE_UNAVAILABLE),
        ),
        (
            json!({"type": "error", "code": "rate_limit_exceeded"}),
            ResponsesFailureKind::ErrorEvent,
            Some("rate_limit_exceeded"),
        ),
        (
            json!({"type": "response.failed", "response": {
                "status": "failed", "error": {"code": "never_display_opaque_value"}
            }}),
            ResponsesFailureKind::Failed,
            None,
        ),
        (
            json!({"type": "response.incomplete", "response": {
                "status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"},
                "output": ["never-display-output"],
            }}),
            ResponsesFailureKind::Incomplete,
            Some("max_output_tokens"),
        ),
        (
            json!({"type": "response.completed", "response": {"status": "failed"}}),
            ResponsesFailureKind::InvalidCompletion,
            None,
        ),
    ] {
        let (observed, wait_for_delta) = oneshot::channel();
        single_dispatch(
            |mut socket| async move {
                let delta = format!(
                    "data: {}\n\n",
                    json!({"type": "response.output_text.delta", "delta": DELTA})
                );
                let failure = format!(
                    "data: {frame}\n\ndata: {}\n\n",
                    json!({"type": "response.completed", "response": {"status": "completed"}})
                );
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                     x-request-id: req_fixture_stream\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n",
                    delta.len() + failure.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(delta.as_bytes()).await.unwrap();
                wait_for_delta.await.unwrap();
                socket.write_all(failure.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            },
            |client| async move {
                let mut stream = call(client).await.unwrap();
                assert!(matches!(
                    stream.next().await,
                    Some(Ok(ProviderEvent::Text(text))) if text == DELTA
                ));
                observed.send(()).unwrap();

                let Some(Err(error @ ProviderError::Responses(_))) = stream.next().await else {
                    panic!("expected a structured terminal failure immediately after the delta");
                };
                assert!(error.retry_class().is_none());
                assert_eq!(error.http_status(), None);
                let expected = match code {
                    Some(USAGE_LIMIT | "rate_limit_exceeded") => ErrorClassification::RateLimit,
                    Some(USAGE_UNAVAILABLE) => ErrorClassification::Server,
                    _ => ErrorClassification::Unknown,
                };
                assert_eq!(classify_provider_error(&error), expected);
                assert_safe_failure_diagnostic(&error);
                let ProviderError::Responses(failure) = error else {
                    unreachable!()
                };
                assert_eq!(failure.kind(), kind);
                assert_eq!(failure.code(), code);
                assert_eq!(failure.request_id(), Some("req_fixture_stream"));
                // No error event, finish, usage, tool call or Done after failure.
                assert!(stream.next().await.is_none());
            },
        )
        .await;
    }
}

#[tokio::test]
async fn responses_pre_stream_failures_keep_only_checked_metadata() {
    let cases = [
        (
            "401 Unauthorized",
            401,
            json!({"detail": "never-display-message", "request_id": "not_the_request_id"}),
            None,
            "x-request-id: req_fixture_http\r\n",
            Some("req_fixture_http"),
        ),
        (
            "403 Forbidden",
            403,
            json!({"error": {
                "code": "subscription_sharing_user_not_eligible",
                "message": "never-display-message", "param": "never-display-param"
            }}),
            Some("subscription_sharing_user_not_eligible"),
            "x-request-id: req_fixture_http\r\nx-request-id: req_fixture_another\r\n",
            None,
        ),
        (
            "403 Forbidden",
            403,
            json!({"error": {"code": "server_error"}}),
            Some("server_error"),
            "",
            None,
        ),
        (
            "500 Internal Server Error",
            500,
            json!({"error": {"code": "server_error"}}),
            Some("server_error"),
            "",
            None,
        ),
        (
            "429 Too Many Requests",
            429,
            json!({"error": {
                "code": USAGE_LIMIT, "message": "never-display-message"
            }}),
            Some(USAGE_LIMIT),
            "x-request-id: req_fixture_http\r\n",
            Some("req_fixture_http"),
        ),
        (
            "503 Service Unavailable",
            503,
            json!({"error": {"code": "never_display_opaque_value"}}),
            None,
            "x-request-id: req_fixture_http, req_fixture_another\r\n",
            None,
        ),
        (
            "429 Too Many Requests",
            429,
            json!({"error": {"code": USAGE_LIMIT, "message": "x".repeat(64 * 1024)}}),
            None,
            "",
            None,
        ),
    ];
    for (status_line, status, body, code, request_id_header, request_id) in cases {
        let body = body.to_string();
        single_dispatch(
            |mut socket| async move {
                let response = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\n\
                     {request_id_header}x-fixture-other: never-display-header\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            },
            |client| async move {
                let Err(error @ ProviderError::Responses(_)) = call(client).await else {
                    panic!("expected HTTP {status} without opening a stream");
                };
                assert_eq!(error.http_status(), Some(status));
                // A decoded plan limit is terminal, even on a 429.
                assert_eq!(
                    error.retry_class().is_some(),
                    matches!(status, 429 | 500 | 503) && code != Some(USAGE_LIMIT)
                );
                let expected = match status {
                    429 => ErrorClassification::RateLimit,
                    500..=599 => ErrorClassification::Server,
                    _ => ErrorClassification::Content,
                };
                assert_eq!(classify_provider_error(&error), expected);
                assert_safe_failure_diagnostic(&error);
                let ProviderError::Responses(failure) = error else {
                    unreachable!()
                };
                assert_eq!(failure.kind(), ResponsesFailureKind::Http(status));
                assert_eq!(failure.code(), code);
                assert_eq!(failure.request_id(), request_id);
            },
        )
        .await;
    }
}

#[tokio::test]
async fn server_retry_then_silent_usage_limit_is_a_closed_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = stateless_client(listener.local_addr().unwrap());
    let serve = async {
        let failures = [
            (
                "500 Internal Server Error",
                "application/json",
                json!({"error":{"code":"server_error"}}).to_string(),
            ),
            (
                "200 OK",
                "text/event-stream",
                sse([json!({"type":"error","code":USAGE_LIMIT})]),
            ),
        ];
        for (status, mime, body) in failures {
            let mut socket = read_request(listener.accept().await.unwrap().0).await;
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    };
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let state = root.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    let mut engine =
        Engine::new_with_workspace_and_provider(&state, "quota", workspace, client, MODEL).unwrap();
    let mut events = Vec::new();
    let error = timeout(Duration::from_secs(5), async {
        let ((), result) = tokio::join!(
            serve,
            engine.chat_events("Fixture input", |event| events.push(event))
        );
        result.unwrap_err()
    })
    .await
    .expect("the usage limit must not trigger another dispatch");
    assert_eq!(error.classification(), ErrorClassification::RateLimit);
    assert!(matches!(
        error,
        EngineError::ProviderStream { provider_code: Some(code), .. } if code == USAGE_LIMIT
    ));
    assert!(!events.iter().any(|event| matches!(
        event,
        EngineEvent::AssistantCommitted { .. } | EngineEvent::AssistantDelta { .. }
    )));
    let recovered = recover_session(&state, "quota").unwrap();
    assert_eq!(recovered.retry_count, 1);
    assert_eq!(recovered.provider_attempts.len(), 2);
    assert_eq!(recovered.disposition, RecoveryDisposition::Failed);
    assert!(!recovered.requires_operator_review());
    assert!(!recovered.can_resume_without_repeating_effects());
}

#[tokio::test]
async fn engine_responses_usage_limit_ends_once_without_retry_or_commit() {
    const DELTA: &str = "Provisional answer before usage limit";
    const SESSION: &str = "responses-usage-limit";

    let (observed, wait_for_delta) = oneshot::channel();
    single_dispatch(
        |mut socket| async move {
            let (call, frames) = read_candidate(0);
            let provisional = sse(frames
                .into_iter()
                .chain([json!({"type": "response.output_text.delta", "delta": DELTA})]));
            let terminal = sse([
                json!({"type": "response.failed", "response": {
                    "status": "failed", "error": {
                        "code": USAGE_LIMIT, "message": "never-display-provider-body"
                    }
                }}),
                // A contradictory later completion cannot release the call.
                json!({"type": "response.completed", "response": {
                    "status": "completed", "output": [call]
                }}),
            ]);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 x-request-id: req_fixture_engine\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                provisional.len() + terminal.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(provisional.as_bytes()).await.unwrap();
            wait_for_delta.await.unwrap();
            socket.write_all(terminal.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        },
        |client| async move {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let state = root.path().join("state");
            std::fs::create_dir(&workspace).unwrap();
            let mut engine =
                Engine::new_with_workspace_and_provider(&state, SESSION, workspace, client, MODEL)
                    .unwrap();
            let mut observed = Some(observed);
            let mut emitted = Vec::new();
            let error = engine
                .chat_events("Fixture input", |event| {
                    if matches!(&event, EngineEvent::AssistantDelta { text } if text == DELTA) {
                        observed.take().expect("one delta").send(()).unwrap();
                    }
                    emitted.push(event);
                })
                .await
                .expect_err("the provisional answer must not succeed");
            assert!(matches!(&error, EngineError::ProviderStream { .. }));
            assert_eq!(error.classification(), ErrorClassification::RateLimit);
            let message = error.terminal_text();
            assert!(message.contains(USAGE_LIMIT));
            assert_safe_diagnostic(message);
            let public_errors: Vec<_> = emitted
                .iter()
                .filter_map(|event| match event {
                    EngineEvent::Error {
                        message,
                        provider_code,
                        classification,
                        journal_n,
                        ..
                    } => {
                        assert_eq!(*classification, ErrorClassification::RateLimit);
                        assert!(journal_n.is_some());
                        assert_eq!(provider_code.as_deref(), Some(USAGE_LIMIT));
                        Some(message.as_str())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(public_errors, [message]);
            assert!(!emitted.iter().any(|event| matches!(
                event,
                EngineEvent::AssistantCommitted { .. }
                    | EngineEvent::ToolCall { .. }
                    | EngineEvent::ToolResult(_)
                    | EngineEvent::Provider(ProviderEvent::Finish(_) | ProviderEvent::Done)
            )));

            drop(engine);
            let journal =
                std::fs::read_to_string(state.join("sessions").join(SESSION).join("events.jsonl"))
                    .unwrap();
            assert_safe_diagnostic(&journal);
            let rows: Vec<Value> = journal
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let of_kind = |kind: &str| {
                rows.iter()
                    .filter(|row| row["kind"] == kind)
                    .collect::<Vec<_>>()
            };
            assert_eq!(of_kind("provider_request").len(), 1);
            assert_eq!(of_kind("provider_error").len(), 1);
            for forbidden in ["retry", "action", "tool_result", "provider_done"] {
                assert!(of_kind(forbidden).is_empty(), "unexpected {forbidden} row");
            }
            let [partial]: [&Value; 1] =
                of_kind("assistant").try_into().expect("one assistant row");
            assert_eq!(partial["text"], DELTA);
            assert_eq!(partial["partial"], true);
            let [terminal]: [&Value; 1] = of_kind("error").try_into().expect("one error terminal");
            assert_eq!(terminal["stage"], "stream");
            assert_eq!(terminal["classification"], "rate_limit");
            assert_eq!(terminal["provider_code"], USAGE_LIMIT);
            assert_eq!(terminal["text"], message);
            let [end]: [&Value; 1] = of_kind("turn_end").try_into().expect("one turn closure");
            assert_eq!(end["reason"], "error");
            assert_eq!(end["turn_id"], terminal["turn_id"]);
            assert_eq!(end["turn_id"], partial["turn_id"]);
            let recovered = recover_session(&state, SESSION).unwrap();
            assert_eq!(recovered.disposition, RecoveryDisposition::Failed);
            assert!(!recovered.requires_operator_review());
            assert!(!recovered.can_resume_without_repeating_effects());
        },
    )
    .await;
}

fn assert_safe_failure_diagnostic(error: &ProviderError) {
    for diagnostic in [error.to_string(), format!("{error:?}")] {
        assert_safe_diagnostic(&diagnostic);
    }
}

fn assert_safe_diagnostic(diagnostic: &str) {
    for marker in [
        "never-display",
        "never_display",
        "req_fixture",
        "not_the_request_id",
    ] {
        assert!(
            !diagnostic.contains(marker),
            "unexpected diagnostic content"
        );
    }
}

#[tokio::test]
async fn responses_direct_transport_does_not_follow_redirect() {
    single_dispatch(
        |mut socket| async move {
            socket
                .write_all(
                    b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /redirected\r\n\
                      Content-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            socket.shutdown().await.unwrap();
        },
        |client| async move {
            let Err(error) = call(client).await else {
                panic!("expected redirect to be reported as an error");
            };
            assert_eq!(error.http_status(), Some(307));
            assert!(error.retry_class().is_none());
        },
    )
    .await;
}
