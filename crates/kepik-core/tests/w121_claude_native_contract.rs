//! Loopback wire contract only; the fixture does not establish live model support.

use std::{collections::BTreeMap, time::Duration};

use futures_util::StreamExt;
use kepik_core::provider::{
    ChatMessage, FinishReason, ProjectedRequest, ProviderClient, ProviderError, ProviderEvent,
    ProviderProtocol, RequestOptions, Usage, WireLayout,
};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const KEY: &str = "w121-dummy-key";
const MODEL: &str = "fixture-Claude-Exact";
const DECOY: &str = "fixture-claude-exact";
const SYSTEM: &str = "Reply in plain text.";
const FIRST: &str = "Remember the word cobalt.";
const FOLLOW_UP: &str = "Which word did I ask you to remember?";

#[tokio::test]
async fn direct_anthropic_catalog_then_two_plain_messages_turns() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let client =
        ProviderClient::with_direct_protocol(origin, KEY, ProviderProtocol::Anthropic).unwrap();

    let conversation = async {
        let catalog = client.list_native_models().await.unwrap();
        assert_eq!(
            catalog
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            [DECOY, MODEL]
        );
        let selected = catalog.iter().find(|entry| entry.id == MODEL).unwrap();

        let mut history = vec![message("system", SYSTEM), message("user", FIRST)];
        let reply = plain_turn(&client, &selected.id, &history, ["Noted: ", "cobalt."]).await;
        history.push(message("assistant", &reply));
        history.push(message("user", FOLLOW_UP));
        plain_turn(
            &client,
            &selected.id,
            &history,
            ["The word was ", "cobalt."],
        )
        .await;
    };
    timeout(Duration::from_secs(10), async {
        tokio::join!(serve(listener), conversation);
    })
    .await
    .expect("Anthropic loopback contract timed out");
}

#[tokio::test]
async fn anthropic_inconsistent_tool_terminal_is_a_protocol_error_in_both_layouts() {
    for layout in [WireLayout::Legacy, WireLayout::Projected] {
        for conflicting_reasons in [false, true] {
            let mut frames = vec![
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Partial."}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_fixture", "name": "fixture_label", "input": {}}}),
                json!({"type": "content_block_stop", "index": 1}),
                json!({"type": "message_delta", "delta": {}, "usage": {"output_tokens": 7}}),
            ];
            let mut expected = vec![
                ProviderEvent::Text("Partial.".into()),
                ProviderEvent::Usage(Usage {
                    prompt_tokens: None,
                    completion_tokens: Some(7),
                    total_tokens: None,
                    raw: json!({"output_tokens": 7}),
                }),
            ];
            if conflicting_reasons {
                // A later tool_use reason must not erase an earlier contradiction.
                for (reason, mapped) in [
                    ("end_turn", FinishReason::Stop),
                    ("tool_use", FinishReason::ToolCalls),
                ] {
                    let delta = json!({"stop_reason": reason});
                    frames.push(json!({"type": "message_delta", "delta": &delta}));
                    expected.push(ProviderEvent::FinishMetadata(delta));
                    expected.push(ProviderEvent::Finish(mapped));
                }
            }
            frames.push(json!({"type": "message_stop"}));
            let body: String = frames
                .iter()
                .map(|frame| format!("data: {frame}\n\n"))
                .collect();

            let events = timeout(Duration::from_secs(10), async {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let origin = format!("http://{}", listener.local_addr().unwrap());
                let client =
                    ProviderClient::with_direct_protocol(origin, KEY, ProviderProtocol::Anthropic)
                        .unwrap();
                let server = async {
                    let (socket, request) =
                        read_request(&listener, "POST /v1/messages HTTP/1.1", "2023-06-01").await;
                    assert_eq!(
                        serde_json::from_slice::<Value>(&request).unwrap(),
                        json!({
                            "model": MODEL,
                            "max_tokens": 32,
                            "stream": true,
                            "messages": [wire_message("user", FIRST)]
                        })
                    );
                    respond(socket, "text/event-stream", &body).await;
                };
                let collect = async {
                    let options = RequestOptions {
                        max_output_tokens: Some(32),
                        ..RequestOptions::default()
                    };
                    let messages = vec![message("user", FIRST)];
                    let stream = match layout {
                        WireLayout::Legacy => {
                            client
                                .stream_chat_with_options(MODEL.into(), messages, options)
                                .await
                        }
                        WireLayout::Projected => {
                            let projected = ProjectedRequest {
                                messages,
                                ..ProjectedRequest::default()
                            };
                            client
                                .stream_chat_projected(
                                    ProviderProtocol::Anthropic,
                                    MODEL.into(),
                                    &projected,
                                    &options,
                                )
                                .await
                        }
                    };
                    stream.unwrap().collect::<Vec<_>>().await
                };
                let ((), events) = tokio::join!(server, collect);
                events
            })
            .await
            .expect("Anthropic terminal fixture timed out");

            let label = format!("{layout:?}, conflicting_reasons={conflicting_reasons}");
            assert!(
                matches!(events.last(), Some(Err(ProviderError::Protocol(_)))),
                "{label}: {events:?}"
            );
            assert_eq!(events.len(), expected.len() + 1, "{label}: {events:?}");
            for (actual, expected) in events.into_iter().zip(expected) {
                assert_eq!(actual.unwrap(), expected, "{label}");
            }
        }
    }
}

fn message(role: &str, text: &str) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: text.into(),
        ..ChatMessage::default()
    }
}

async fn plain_turn(
    client: &ProviderClient,
    model: &str,
    history: &[ChatMessage],
    expected_deltas: [&str; 2],
) -> String {
    let mut stream = client
        .stream_chat_with_options(
            model.into(),
            history.to_vec(),
            RequestOptions {
                max_output_tokens: Some(32),
                ..RequestOptions::default()
            },
        )
        .await
        .unwrap();
    let mut text = String::new();
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        let event = event.unwrap();
        match &event {
            ProviderEvent::Usage(_) => continue, // No token accounting claim.
            ProviderEvent::Text(delta) => text.push_str(delta),
            _ => {}
        }
        events.push(event);
    }
    assert_eq!(
        events,
        [
            ProviderEvent::Text(expected_deltas[0].into()),
            ProviderEvent::Text(expected_deltas[1].into()),
            ProviderEvent::FinishMetadata(
                json!({"stop_reason": "end_turn", "stop_sequence": null})
            ),
            ProviderEvent::Finish(FinishReason::Stop),
            ProviderEvent::Done,
        ]
    );
    text
}

async fn serve(listener: TcpListener) {
    let (socket, body) = read_request(&listener, "GET /v1/models HTTP/1.1", "2026-10-21").await;
    assert!(body.is_empty());
    let data = [DECOY, MODEL].map(|id| {
        json!({
            "type": "model",
            "id": id,
            "display_name": "Fixture Claude",
            "created_at": "2026-01-01T00:00:00Z",
        })
    });
    let catalog = json!({
        "data": data,
        "first_id": DECOY,
        "last_id": MODEL,
        "has_more": false,
    });
    respond(socket, "application/json", &catalog.to_string()).await;

    for (id, expected_messages, deltas) in [
        (
            "msg_fixture_first",
            json!([wire_message("user", FIRST)]),
            ["Noted: ", "cobalt."],
        ),
        (
            "msg_fixture_second",
            json!([
                wire_message("user", FIRST),
                wire_message("assistant", "Noted: cobalt."),
                wire_message("user", FOLLOW_UP),
            ]),
            ["The word was ", "cobalt."],
        ),
    ] {
        let (socket, body) =
            read_request(&listener, "POST /v1/messages HTTP/1.1", "2023-06-01").await;
        // Compare the whole object, not selected fields: no extra options,
        // tool declarations, or server-side conversation identifiers.
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "model": MODEL,
                "system": SYSTEM,
                "max_tokens": 32,
                "stream": true,
                "messages": expected_messages,
            }),
        );
        respond(socket, "text/event-stream", &message_sse(id, deltas)).await;
    }
}

fn wire_message(role: &str, text: &str) -> Value {
    json!({"role": role, "content": [{"type": "text", "text": text}]})
}

fn message_sse(id: &str, deltas: [&str; 2]) -> String {
    [
        json!({"type": "message_start", "message": {
            "id": id, "type": "message", "role": "assistant", "model": MODEL, "content": [],
            "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": 12, "output_tokens": 1},
        }}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": deltas[0]}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": deltas[1]}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null},
            "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ]
    .iter()
    .map(|frame| format!("event: {}\ndata: {frame}\n\n", frame["type"].as_str().unwrap()))
    .collect()
}

async fn read_request(
    listener: &TcpListener,
    expected_line: &str,
    version: &str,
) -> (TcpStream, Vec<u8>) {
    const MAX_HEADER: usize = 8 * 1024;
    const MAX_BODY: usize = 8 * 1024;
    let (socket, peer) = listener.accept().await.unwrap();
    assert!(peer.ip().is_loopback());
    let mut reader = BufReader::new(socket);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < MAX_HEADER, "fixture request headers too large");
        head.push(reader.read_u8().await.unwrap());
    }
    let mut lines = std::str::from_utf8(&head).unwrap().trim_end().lines();
    assert_eq!(lines.next(), Some(expected_line));
    let mut headers = BTreeMap::new();
    for line in lines {
        let (name, value) = line.split_once(':').unwrap();
        assert!(
            headers
                .insert(name.to_ascii_lowercase(), value.trim())
                .is_none(),
            "duplicate request header: {name}",
        );
    }
    assert_eq!(headers.get("x-api-key").copied(), Some(KEY));
    assert_eq!(headers.get("anthropic-version").copied(), Some(version));
    for absent in ["authorization", "proxy-authorization", "transfer-encoding"] {
        assert!(!headers.contains_key(absent), "unexpected header: {absent}");
    }
    let length = headers
        .get("content-length")
        .map_or(0, |value| value.parse::<usize>().unwrap());
    assert!(length <= MAX_BODY, "fixture request body too large");
    if expected_line.starts_with("POST ") {
        assert_eq!(
            headers.get("content-type").copied(),
            Some("application/json")
        );
        assert!(length > 0);
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    assert!(reader.buffer().is_empty(), "extra buffered request bytes");
    (reader.into_inner(), body)
}

async fn respond(mut socket: TcpStream, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}
