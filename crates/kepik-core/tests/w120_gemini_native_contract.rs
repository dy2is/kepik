//! Loopback Gemini Developer API contract at the ProviderClient boundary.

use std::{collections::BTreeMap, time::Duration};

use futures_util::{StreamExt, TryStreamExt};
use kepik_core::provider::{
    ChatMessage, FinishReason, ProjectedRequest, ProviderClient, ProviderError, ProviderEvent,
    ProviderProtocol, ProviderStream, RequestOptions, ToolSchema, Usage, WireLayout,
};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};

const KEY: &str = "w120-loopback-dummy-key";
const MODEL: &str = "fixture-Qx7-v002";
const STREAM_PATH: &str = "/v1beta/models/fixture-Qx7-v002:streamGenerateContent?alt=sse";
const FIRST_PROMPT: &str = "Name the red planet.";
const FIRST_REPLY: &str = "The red planet is Mars.";
const SECOND_PROMPT: &str = "What is its position from the Sun?";

#[tokio::test]
async fn direct_gemini_lists_native_models_then_streams_two_plain_turns() {
    timeout(Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ProviderClient::with_direct_protocol(
            format!("http://{}", listener.local_addr().unwrap()),
            KEY,
            ProviderProtocol::Gemini,
        )
        .unwrap();

        tokio::join!(serve_fixture(&listener), async {
            let models = client.list_native_models().await.unwrap();
            assert_eq!(models.len(), 2);
            assert_eq!(models[0].id, "fixture-embedding-v001");
            assert_eq!(models[0].capabilities.get("generation"), Some(&false));
            let selected = models.iter().find(|entry| entry.id == MODEL).unwrap();
            assert_eq!(selected.label.as_deref(), Some("Fixture model"));
            assert_eq!(selected.max_input_tokens, Some(32768));
            assert_eq!(selected.max_output_tokens, Some(8192));
            assert_eq!(selected.capabilities.get("generation"), Some(&true));
            assert_eq!(
                selected.generation_methods,
                Some(vec!["generateContent".to_owned(), "countTokens".to_owned()])
            );

            let first = message("user", FIRST_PROMPT);
            let reply = streamed_turn(
                &client,
                &selected.id,
                vec![first.clone()],
                ["The red planet ", "is Mars."],
            )
            .await;
            assert_eq!(reply, FIRST_REPLY);

            // Gemini Developer API takes caller-supplied history in contents.
            // Replay the text actually decoded from turn one, not canned history.
            let second = streamed_turn(
                &client,
                &selected.id,
                vec![
                    first,
                    message("assistant", &reply),
                    message("user", SECOND_PROMPT),
                ],
                ["It is the ", "fourth planet."],
            )
            .await;
            assert_eq!(second, "It is the fourth planet.");
        });
    })
    .await
    .expect("native Gemini catalog and both streams must finish within the loopback deadline");
}

fn message(role: &str, content: &str) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: content.into(),
        ..ChatMessage::default()
    }
}

const W178_PROMPT: &str = "Fixture prompt for portable Gemini metadata.";

fn w178_usage_metadata() -> Value {
    json!({
        "promptTokenCount": 17,
        "candidatesTokenCount": 4,
        "thoughtsTokenCount": 3,
        "cachedContentTokenCount": 5,
        "totalTokenCount": 24
    })
}

fn w178_usage_event() -> ProviderEvent {
    ProviderEvent::Usage(Usage {
        prompt_tokens: Some(17),
        // Thinking is billed as output, on top of the visible answer.
        completion_tokens: Some(7),
        total_tokens: Some(24),
        raw: w178_usage_metadata(),
    })
}

async fn w178_request(
    client: &ProviderClient,
    layout: WireLayout,
    messages: Vec<ChatMessage>,
    options: &RequestOptions,
) -> Result<ProviderStream, ProviderError> {
    match layout {
        WireLayout::Legacy => {
            client
                .stream_chat_with_protocol_options(
                    ProviderProtocol::Gemini,
                    MODEL.into(),
                    messages,
                    options,
                )
                .await
        }
        WireLayout::Projected => {
            let projected = ProjectedRequest {
                messages,
                ..ProjectedRequest::default()
            };
            client
                .stream_chat_projected(ProviderProtocol::Gemini, MODEL.into(), &projected, options)
                .await
        }
    }
}

async fn w178_stream(layout: WireLayout, body: &str) -> Vec<Result<ProviderEvent, ProviderError>> {
    timeout(Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ProviderClient::with_direct_protocol(
            format!("http://{}", listener.local_addr().unwrap()),
            KEY, // W120's literal dummy header value, not an account credential.
            ProviderProtocol::Gemini,
        )
        .unwrap();
        let request_line = format!("POST {STREAM_PATH} HTTP/1.1");
        let options = RequestOptions::default();
        let ((), events) = tokio::join!(
            exchange(
                &listener,
                &request_line,
                Some(json!({
                    "contents": [{"role": "user", "parts": [{"text": W178_PROMPT}]}]
                })),
                "text/event-stream",
                body,
            ),
            async {
                w178_request(
                    &client,
                    layout,
                    vec![message("user", W178_PROMPT)],
                    &options,
                )
                .await
                .unwrap()
                .collect::<Vec<_>>()
                .await
            },
        );
        events
    })
    .await
    .expect("synthetic Gemini exchange must finish within its loopback deadline")
}

#[tokio::test]
async fn w178_gemini_portable_finish_keeps_only_the_reason() {
    for layout in [WireLayout::Legacy, WireLayout::Projected] {
        // Run the marked case first so the current adapter's failure exposes the
        // opaque pass-through, not just a difference in benign candidate fields.
        for marked in [true, false] {
            let mut early = json!({"candidates": [{
                "index": 0, "content": {"role": "model", "parts": [
                    {"text": "Fixture "},
                    {"text": "Fixture summary.", "thought": true}
                ]}
            }]});
            let mut terminal = json!({
                "candidates": [{
                    "index": 0, "finishReason": "STOP",
                    "content": {"role": "model", "parts": [{"text": "answer."}]}
                }],
                "usageMetadata": w178_usage_metadata()
            });
            if marked {
                early["candidates"][0]["content"]["parts"][0]["thoughtSignature"] =
                    json!("W178_EARLY_SIGNED_TEXT");
                terminal["candidates"][0]["content"]["parts"] = json!([
                    {"text": "answer.", "thoughtSignature": "W178_FINAL_SIGNED_TEXT"},
                    {"thoughtSignature": "W178_SIGNATURE_ONLY"},
                    {"inlineData": {"mimeType": "image/png", "data": "VzE3OF9JTkxJTkU="}},
                    {"fileData": {"mimeType": "image/png", "fileUri": "fixture://w178/file"}},
                    {"fixtureFuturePart": {"value": "W178_UNKNOWN_PART"}}
                ]);
                terminal["candidates"][0]["fixtureFutureCandidateField"] =
                    json!({"value": "W178_UNKNOWN_CANDIDATE_FIELD"});
            }
            // Native completion comes from the final candidate, not a [DONE] line.
            let body = format!("data: {early}\n\ndata: {terminal}\n\n");
            let events = w178_stream(layout, &body)
                .await
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                events,
                [
                    ProviderEvent::Text("Fixture ".into()),
                    ProviderEvent::Thinking {
                        text: "Fixture summary.".into(),
                        signature: None,
                        summary: true,
                    },
                    ProviderEvent::Text("answer.".into()),
                    w178_usage_event(),
                    ProviderEvent::FinishMetadata(json!({"finishReason": "STOP"})),
                    ProviderEvent::Finish(FinishReason::Stop),
                    ProviderEvent::Done,
                ],
                "{layout:?}, marked={marked}"
            );
        }
    }
}

#[tokio::test]
async fn w178_gemini_length_or_eof_does_not_commit_pending_call() {
    for layout in [WireLayout::Legacy, WireLayout::Projected] {
        for reason in [Some("MAX_TOKENS"), None] {
            let mut frame = json!({
                "candidates": [{"index": 0, "content": {"role": "model", "parts": [
                    {"text": "Fixture partial."},
                    {
                        "functionCall": {
                            "name": "fixture_never_called",
                            "id": "W178_UNCOMMITTED_ID",
                            "args": {"value": "W178_UNCOMMITTED_ARGUMENT"}
                        },
                        "thoughtSignature": "W178_UNCOMMITTED_SIGNATURE"
                    }
                ]}}],
                "usageMetadata": w178_usage_metadata()
            });
            if let Some(reason) = reason {
                frame["candidates"][0]["finishReason"] = json!(reason);
            }
            let body = format!("data: {frame}\n\n");
            let events = w178_stream(layout, &body).await;
            match (reason, events.as_slice()) {
                (
                    Some("MAX_TOKENS"),
                    [Ok(ProviderEvent::Text(text)), Ok(usage), Ok(ProviderEvent::FinishMetadata(metadata)), Ok(ProviderEvent::Finish(FinishReason::Length)), Ok(ProviderEvent::Done)],
                ) => {
                    assert_eq!(text, "Fixture partial.");
                    assert_eq!(usage, &w178_usage_event());
                    assert_eq!(metadata, &json!({"finishReason": "MAX_TOKENS"}));
                }
                (
                    None,
                    [Ok(ProviderEvent::Text(text)), Ok(usage), Err(ProviderError::Incomplete(message))],
                ) => {
                    assert_eq!(text, "Fixture partial.");
                    assert_eq!(usage, &w178_usage_event());
                    assert_eq!(message, "Gemini stream ended without finish reason");
                }
                _ => panic!("{layout:?}/{reason:?}: unexpected Gemini stream events: {events:?}"),
            }
        }
    }
}

#[tokio::test]
async fn gemini_failed_generation_never_reports_partial_text_as_success() {
    for layout in [WireLayout::Legacy, WireLayout::Projected] {
        for reason in [
            "MALFORMED_FUNCTION_CALL",
            "UNEXPECTED_TOOL_CALL",
            "MISSING_THOUGHT_SIGNATURE",
            "TOO_MANY_TOOL_CALLS",
            "MALFORMED_RESPONSE",
            "UNKNOWN_W178_PRIVATE",
            "CONTINUATION",
        ] {
            let frame = json!({
                "candidates": [{
                    "content": {"parts":[
                        {"text":"partial"},
                        {"functionCall":{"name":"read","args":{}},"thoughtSignature":"W178_PRIVATE"}
                    ]},
                    "finishReason":reason, "finishMessage":"W178_PRIVATE"
                }],
                "usageMetadata":w178_usage_metadata()
            });
            let stop = json!({"candidates":[{"finishReason":"STOP"}]});
            let raw = format!("data: {frame}\n\ndata: {stop}\n\n");
            let events = w178_stream(layout, &raw).await;
            assert!(matches!(&events[..2], [
                Ok(ProviderEvent::Text(text)), Ok(usage)
            ] if text == "partial" && usage == &w178_usage_event()));
            if reason == "CONTINUATION" {
                assert!(matches!(
                    &events[2..],
                    [
                        Ok(ProviderEvent::FinishMetadata(_)),
                        Ok(ProviderEvent::Finish(FinishReason::Length)),
                        Ok(ProviderEvent::Done)
                    ]
                ));
            } else {
                assert!(
                    matches!(&events[2..], [Err(ProviderError::Protocol(_))]),
                    "{reason}"
                );
                assert!(events[2].as_ref().unwrap_err().retry_class().is_none());
            }
            assert!(!format!("{events:?}").contains("W178_PRIVATE"));
        }
    }
}

#[tokio::test]
async fn w178_gemini_unbound_signature_is_still_refused() {
    const SIGNATURE: &str = "W178_STAGED_SIGNATURE";

    // A bound but unserved listener detects any connection attempt.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = ProviderClient::with_direct_protocol(
        format!("http://{}", listener.local_addr().unwrap()),
        KEY,
        ProviderProtocol::Gemini,
    )
    .unwrap();
    for layout in [WireLayout::Legacy, WireLayout::Projected] {
        let signed = ChatMessage {
            reasoning_signature: Some(SIGNATURE.into()),
            ..message("assistant", "Fixture prior answer.")
        };
        // The same turn with a tool: the signature alone is refused.
        let options = RequestOptions {
            tools: vec![ToolSchema {
                name: "fixture_tool".into(),
                description: "Synthetic schema control.".into(),
                input_schema: json!({"type": "object"}),
            }],
            ..RequestOptions::default()
        };
        let messages = vec![
            message("user", "Fixture prior prompt."),
            signed,
            message("user", W178_PROMPT),
        ];
        let result = timeout(
            Duration::from_secs(2),
            w178_request(&client, layout, messages, &options),
        )
        .await;
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "{layout:?}: attempted transport with a staged signature"
        );
        let error = result
            .expect("preflight must finish without opening a connection")
            .err()
            .expect("unqualified inputs must be refused");
        assert!(
            matches!(&error, ProviderError::Configuration(reason) if reason.contains("issuer-bound artifact")),
            "{layout:?}: unexpected preflight result: {error:?}"
        );
        assert_eq!(error.retry_class(), None);
        assert!(!format!("{error} {error:?}").contains(SIGNATURE));
    }
}
async fn streamed_turn(
    client: &ProviderClient,
    model: &str,
    messages: Vec<ChatMessage>,
    expected_parts: [&str; 2],
) -> String {
    let events: Vec<ProviderEvent> = client
        .stream_chat(model.to_owned(), messages)
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();

    // Require both native text chunks and exactly one successful terminal
    // sequence (no tool, reasoning, or compatibility stream events).
    match events.as_slice() {
        [ProviderEvent::Text(first), ProviderEvent::Text(second), ProviderEvent::FinishMetadata(candidate), ProviderEvent::Finish(FinishReason::Stop), ProviderEvent::Done] =>
        {
            assert_eq!([first.as_str(), second.as_str()], expected_parts);
            assert_eq!(candidate["finishReason"], "STOP");
            format!("{first}{second}")
        }
        _ => panic!("unexpected Gemini stream events: {events:?}"),
    }
}

async fn serve_fixture(listener: &TcpListener) {
    // Native list shape with synthetic IDs: https://ai.google.dev/api/models
    // Report generateContent, not an invented streamGenerateContent listing
    // requirement. Streaming is exercised separately against the SSE endpoint.
    exchange(
        listener,
        "GET /v1beta/models HTTP/1.1",
        None,
        "application/json",
        &json!({
            "models": [{
                "name": "models/fixture-embedding-v001",
                "displayName": "Fixture model",
                "supportedGenerationMethods": ["embedContent"]
            }],
            "nextPageToken": "fixture/next+page"
        })
        .to_string(),
    )
    .await;
    exchange(
        listener,
        "GET /v1beta/models?pageToken=fixture%2Fnext%2Bpage HTTP/1.1",
        None,
        "application/json",
        &json!({
            "models": [{
                "name": "models/fixture-Qx7-v002",
                "displayName": "Fixture model",
                "inputTokenLimit": 32768,
                "outputTokenLimit": 8192,
                "supportedGenerationMethods": ["generateContent", "countTokens"]
            }]
        })
        .to_string(),
    )
    .await;

    let request_line = format!("POST {STREAM_PATH} HTTP/1.1");
    exchange(
        listener,
        &request_line,
        Some(json!({
            "contents": [{"role": "user", "parts": [{"text": FIRST_PROMPT}]}]
        })),
        "text/event-stream",
        &sse("The red planet ", "is Mars."),
    )
    .await;
    exchange(
        listener,
        &request_line,
        Some(json!({
            "contents": [
                {"role": "user", "parts": [{"text": FIRST_PROMPT}]},
                {"role": "model", "parts": [{"text": FIRST_REPLY}]},
                {"role": "user", "parts": [{"text": SECOND_PROMPT}]}
            ]
        })),
        "text/event-stream",
        &sse("It is the ", "fourth planet."),
    )
    .await;
}

fn sse(first: &str, last: &str) -> String {
    // StreamGenerateContent returns GenerateContentResponse objects as SSE.
    // The terminal candidate has finishReason; there is no Chat [DONE] frame.
    // https://ai.google.dev/api/generate-content#method:-models.streamgeneratecontent
    let first = json!({
        "candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": first}]}}]
    });
    let last = json!({
        "candidates": [{
            "index": 0,
            "content": {"role": "model", "parts": [{"text": last}]},
            "finishReason": "STOP"
        }]
    });
    format!("data: {first}\n\ndata: {last}\n\n")
}

async fn exchange(
    listener: &TcpListener,
    expected_request_line: &str,
    expected_json: Option<Value>,
    response_type: &str,
    response_body: &str,
) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = BufReader::new(socket);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 8192, "fixture request headers too large");
        head.push(socket.read_u8().await.unwrap());
    }
    let head = std::str::from_utf8(&head).unwrap();
    let mut lines = head.trim_end_matches("\r\n").split("\r\n");
    assert_eq!(lines.next(), Some(expected_request_line));
    let mut headers = BTreeMap::new();
    for line in lines {
        let (name, value) = line.split_once(':').unwrap();
        assert!(headers
            .insert(name.to_ascii_lowercase(), value.trim())
            .is_none());
    }
    assert_eq!(headers.get("x-goog-api-key").copied(), Some(KEY));
    for forbidden in [
        "authorization",
        "x-api-key",
        "anthropic-version",
        "transfer-encoding",
    ] {
        assert!(
            !headers.contains_key(forbidden),
            "unexpected {forbidden} header"
        );
    }
    let length = headers
        .get("content-length")
        .map_or(0, |value| value.parse::<usize>().unwrap());
    if let Some(expected) = expected_json {
        assert_eq!(
            headers.get("content-type").copied(),
            Some("application/json")
        );
        assert!((1..=8192).contains(&length), "unexpected JSON body length");
        let mut body = vec![0; length];
        socket.read_exact(&mut body).await.unwrap();
        // Whole-body equality also rejects tool fields and Chat-style messages.
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
    } else {
        assert_eq!(length, 0, "catalog GET must have no body");
    }

    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {response_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
        response_body.len()
    );
    socket
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .unwrap();
}
