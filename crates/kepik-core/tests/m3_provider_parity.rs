//! Focused protocol-parity regressions discovered during the M3 §4.4 audit.
//! Every wire case uses a loopback fixture or a pure decoder; no provider
//! credentials or external network calls are used.

use futures_util::StreamExt;
use kepik_core::provider::{
    ChatMessage, FinishReason, ProviderClient, ProviderError, ProviderEvent, ProviderProtocol,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn fixture(
    extra_headers: &'static str,
    response_body: &'static str,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0_u8; 2048];
        loop {
            let count = socket.read(&mut chunk).await.unwrap();
            assert_ne!(count, 0);
            request.extend_from_slice(&chunk[..count]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                let header_end = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .unwrap()
                    + 4;
                let headers = String::from_utf8_lossy(&request[..header_end]);
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if request.len() >= header_end + content_length {
                    break;
                }
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
            response_body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    (format!("http://{address}"), server)
}

async fn collect(
    protocol: ProviderProtocol,
    body: &'static str,
) -> Vec<Result<ProviderEvent, ProviderError>> {
    let (base_url, server) = fixture("Content-Type: text/event-stream\r\n", body).await;
    let events = ProviderClient::with_protocol(base_url, "fixture-secret", protocol)
        .stream_chat(
            "fixture-model".into(),
            vec![ChatMessage {
                role: "user".into(),
                content: "fixture prompt".into(),
                ..Default::default()
            }],
        )
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    server.await.unwrap();
    events
}

#[tokio::test]
async fn gemini_tool_calls_are_withheld_until_successful_finish_and_normalized() {
    let body = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"id\":\"fixture-call\",\"name\":\"read\",\"args\":\"{\\\"path\\\": \\\"note.txt\\\",}\"}}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[]},\"finishReason\":\"STOP\"}]}\n\n",
    );
    let events = collect(ProviderProtocol::Gemini, body).await;
    let call = events
        .iter()
        .find_map(|event| match event {
            Ok(ProviderEvent::ToolCall(call)) => Some(call),
            _ => None,
        })
        .expect("successful Gemini response commits tool call");
    assert_eq!(call.name, "read");
    assert_eq!(call.arguments, serde_json::json!({"path":"note.txt"}));
    assert!(call.args_repaired);
    assert!(call.error.is_none());
    assert_eq!(call.provider_index, 0);
    assert_eq!(call.id, "fixture-call");
    assert!(events
        .iter()
        .any(|event| matches!(event, Ok(ProviderEvent::Finish(FinishReason::ToolCalls)))));
    assert!(matches!(events.last(), Some(Ok(ProviderEvent::Done))));
}

#[tokio::test]
async fn gemini_incomplete_stream_never_yields_pending_function_call() {
    let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"read\",\"args\":{\"path\":\"note.txt\"}}}]}}]}\n\n";
    let events = collect(ProviderProtocol::Gemini, body).await;
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, Ok(ProviderEvent::ToolCall(_)))),
        "{events:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(Err(ProviderError::Incomplete(message))) if message.contains("without finish reason")
        ),
        "{events:?}"
    );
    assert!(events
        .iter()
        .all(|event| !matches!(event, Ok(ProviderEvent::Done))));
}

#[tokio::test]
async fn gemini_stop_with_tools_is_normalized_to_tool_continuation() {
    let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"id\":\"provider-call\",\"name\":\"read\",\"args\":{\"path\":\"x\"}}}]},\"finishReason\":\"STOP\"}]}\n\n";
    let events = collect(ProviderProtocol::Gemini, body).await;
    assert!(events.iter().any(
        |event| matches!(event, Ok(ProviderEvent::ToolCall(call)) if call.id == "provider-call")
    ));
    assert!(events
        .iter()
        .any(|event| matches!(event, Ok(ProviderEvent::Finish(FinishReason::ToolCalls)))));
}

#[tokio::test]
async fn gemini_content_block_error_discards_pending_calls_and_is_redacted() {
    let body = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"read\",\"args\":{}}}]}}]}\n\n",
        "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n",
    );
    let events = collect(ProviderProtocol::Gemini, body).await;
    assert!(
        events.iter().all(|event| {
            !matches!(event, Ok(ProviderEvent::ToolCall(_) | ProviderEvent::Done))
        }),
        "{events:?}"
    );
    // Error events start a retry before the engine reads a following verdict.
    assert!(matches!(
        &events[..],
        [Err(ProviderError::Protocol(message))] if message.contains("SAFETY")
    ));
}

#[tokio::test]
async fn gemini_signed_and_thinking_refusals_are_final() {
    for (body, expected) in [
        (
            "data: {\"error\":{\"code\":400,\"status\":\"INVALID_ARGUMENT\",\"message\":\"Invalid thought_signature private-part\"}}\n\n",
            "saved thinking",
        ),
        (
            "data: {\"error\":{\"message\":\"Thinking level MINIMAL is not supported for this model\"}}\n\n",
            "reasoning setting",
        ),
        (
            "data: {\"promptFeedback\":{\"blockReason\":\"private-part\"}}\n\n",
            "unknown reason",
        ),
    ] {
        let events = collect(ProviderProtocol::Gemini, body).await;
        assert!(matches!(&events[..], [Err(ProviderError::Protocol(message))]
            if message.contains(expected) && !message.contains("private-part")));
    }
}

#[tokio::test]
async fn gemini_temporary_stream_errors_keep_the_provider_event() {
    for body in [
        "data: {\"error\":{\"code\":503,\"message\":\"thinkingConfig temporarily rejected\"}}\n\n",
        "data: {\"error\":{\"status\":\"RESOURCE_EXHAUSTED\",\"message\":\"thinkingLevel temporarily rejected\"}}\n\n",
        "data: {\"error\":{\"message\":\"Timeout checking thinkingLevel\"}}\n\n",
        "data: {\"error\":{\"message\":\"Try later\"}}\n\n",
    ] {
        let events = collect(ProviderProtocol::Gemini, body).await;
        assert!(matches!(&events[..], [
            Ok(ProviderEvent::Error(_)), Err(ProviderError::Incomplete(_))
        ]));
    }
}

#[tokio::test]
async fn gemini_provider_error_message_scrubs_secret_material() {
    let body = "data: {\"error\":{\"message\":\"upstream rejected sk-ABCDEFGHIJKLMNOPQRST\"}}\n\n";
    let events = collect(ProviderProtocol::Gemini, body).await;
    assert!(
        events.iter().any(|event| {
            matches!(event, Ok(ProviderEvent::Error(message))
            if message.contains("[REDACTED]") && !message.contains("sk-ABCDEFGHIJKLMNOPQRST"))
        }),
        "{events:?}"
    );
    assert!(events
        .iter()
        .all(|event| !matches!(event, Ok(ProviderEvent::Done))));
}

#[tokio::test]
async fn gemini_mislabeled_html_200_is_an_http_error() {
    let (base_url, server) = fixture(
        "Content-Type: application/octet-stream\r\n",
        "<html><title>gateway unavailable</title><body>try later</body></html>",
    )
    .await;
    let events =
        ProviderClient::with_protocol(base_url, "fixture-secret", ProviderProtocol::Gemini)
            .stream_chat("fixture-model".into(), vec![])
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
    server.await.unwrap();
    assert!(
        matches!(
            events.last(),
            Some(Err(ProviderError::Http { status: 200, body, .. })) if body.contains("gateway unavailable")
        ),
        "{events:?}"
    );
}

#[tokio::test]
async fn openai_error_ends_the_stream_without_later_content_or_tools() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
        "data: {\"error\":{\"message\":\"upstream failed\"}}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"must not surface\"}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let events = collect(ProviderProtocol::OpenAi, body).await;
    assert!(matches!(events.as_slice(), [
        Ok(ProviderEvent::Text(text)),
        Ok(ProviderEvent::Error(_)),
        Err(ProviderError::Incomplete(_)),
    ] if text == "partial"));
}

#[tokio::test]
async fn openai_length_without_visible_text_preserves_usage_and_requires_done() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":8,\"total_tokens\":10}}\n\n",
        "data: [DONE]\n\n",
    );
    for (body, complete) in [
        (body, true),
        (body.trim_end_matches('\n'), true),
        (body.strip_suffix("data: [DONE]\n\n").unwrap(), false),
    ] {
        let events = collect(ProviderProtocol::OpenAi, body).await;
        let [Ok(ProviderEvent::FinishMetadata(_)), Ok(ProviderEvent::Finish(FinishReason::Length)), Ok(ProviderEvent::Usage(usage)), terminal] =
            events.as_slice()
        else {
            panic!("expected length, usage, and terminal: {events:?}");
        };
        assert_eq!(usage.prompt_tokens, Some(2));
        assert_eq!(usage.completion_tokens, Some(8));
        assert_eq!(usage.total_tokens, Some(10));
        if complete {
            assert!(matches!(terminal, Ok(ProviderEvent::Done)), "{events:?}");
        } else {
            assert!(
                matches!(terminal, Err(ProviderError::Incomplete(_))),
                "{events:?}"
            );
        }
    }
}

#[tokio::test]
async fn anthropic_open_block_at_message_stop_discards_the_entire_batch() {
    let body = concat!(
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"a\",\"name\":\"read\",\"input\":{}}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"b\",\"name\":\"read\",\"input\":{}}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let events = collect(ProviderProtocol::Anthropic, body).await;
    assert!(events
        .iter()
        .all(|event| !matches!(event, Ok(ProviderEvent::ToolCall(_) | ProviderEvent::Done))));
    assert!(matches!(
        events.last(),
        Some(Err(ProviderError::Incomplete(_)))
    ));
}

#[tokio::test]
async fn gemini_length_finish_discards_pending_calls() {
    let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"id\":\"fixture-call\",\"name\":\"read\"}}]},\"finishReason\":\"MAX_TOKENS\"}]}\n\n";
    let events = collect(ProviderProtocol::Gemini, body).await;
    assert!(events
        .iter()
        .all(|event| !matches!(event, Ok(ProviderEvent::ToolCall(_)))));
    assert!(events
        .iter()
        .any(|event| matches!(event, Ok(ProviderEvent::Finish(FinishReason::Length)))));
}

#[tokio::test]
async fn probe_marker_without_successful_finish_is_not_measured() {
    use futures_util::future::BoxFuture;
    use kepik_core::probe::{probe_once, ProbeFailureClass, ProbeOutcome, ProbeTransport};
    use kepik_core::provider::{ProviderStream, RequestOptions};

    struct MarkerOnly;
    impl ProbeTransport for MarkerOnly {
        fn resolved_protocol(&self, _: &str) -> Result<ProviderProtocol, ProviderError> {
            Ok(ProviderProtocol::Anthropic)
        }

        fn stream_chat<'a>(
            &'a self,
            _: ProviderProtocol,
            _: String,
            _: Vec<ChatMessage>,
            _: &'a RequestOptions,
        ) -> BoxFuture<'a, Result<ProviderStream, ProviderError>> {
            Box::pin(async {
                let stream: ProviderStream = Box::pin(futures_util::stream::iter([Ok(
                    ProviderEvent::Text("KEPIK-OK".into()),
                )]));
                Ok(stream)
            })
        }
    }

    let ProbeOutcome::Failed(failure) = probe_once(&MarkerOnly, "fixture-model", &[]).await else {
        panic!("a marker alone does not prove successful completion");
    };
    assert!(matches!(
        failure.classification,
        ProbeFailureClass::StreamError(_)
    ));
}

#[tokio::test]
async fn anthropic_provider_error_message_scrubs_secret_material() {
    let body = "data: {\"type\":\"error\",\"error\":{\"message\":\"upstream rejected sk-ABCDEFGHIJKLMNOPQRST\"}}\n\n";
    let events = collect(ProviderProtocol::Anthropic, body).await;
    assert!(
        events.iter().any(|event| {
            matches!(event, Ok(ProviderEvent::Error(message))
            if message.contains("[REDACTED]") && !message.contains("sk-ABCDEFGHIJKLMNOPQRST"))
        }),
        "{events:?}"
    );
}
