use std::time::Duration;

use futures_util::StreamExt;
use kepik_core::provider::{
    ChatMessage, FinishReason, ProviderClient, ProviderEvent, ProviderProtocol,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

#[tokio::test]
async fn explicit_poe_responses_plain_chat_matches_documented_wire() {
    // Public example ID and synthetic credential; never contact Poe from this test.
    const MODEL: &str = "Claude-Sonnet-4.5";
    const KEY: &str = "w119-dummy-key";
    const PROMPT: &str = "Say hello.";
    const SSE: &str = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hel\"}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"lo\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_fixture\",",
        "\"object\":\"response\",\"status\":\"completed\",\"usage\":",
        "{\"input_tokens\":15,\"output_tokens\":2,\"total_tokens\":17}}}\n\n",
        "data: [DONE]\n\n",
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = ProviderClient::with_direct_protocol(
        format!("http://{}/v1", listener.local_addr().unwrap()),
        KEY,
        ProviderProtocol::OpenAiResponses,
    )
    .unwrap()
    .with_responses_storage_disabled();

    let serve = async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut request = BufReader::new(socket);
        let mut line = String::new();
        request.read_line(&mut line).await.unwrap();
        assert_eq!(line, "POST /v1/responses HTTP/1.1\r\n");

        let (mut authorization, mut content_type, mut content_length) = (None, None, None);
        loop {
            line.clear();
            assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            match name.to_ascii_lowercase().as_str() {
                "authorization" => {
                    assert!(authorization.replace(value.trim().to_owned()).is_none())
                }
                "content-type" => content_type = Some(value.trim().to_owned()),
                "content-length" => content_length = Some(value.trim().parse::<usize>().unwrap()),
                "x-api-key" | "x-goog-api-key" => panic!("unexpected alternate key header"),
                _ => {}
            }
        }
        assert_eq!(authorization.unwrap(), format!("Bearer {KEY}"));
        assert_eq!(content_type.as_deref(), Some("application/json"));
        let mut body = vec![0; content_length.unwrap()];
        request.read_exact(&mut body).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "model": MODEL,
                "input": [{"role": "user", "content": [{"type": "input_text", "text": PROMPT}]}],
                "stream": true,
                "store": false,
            })
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
            SSE.len()
        );
        request
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    };

    let chat = async {
        let mut stream = client
            .stream_chat(
                MODEL.into(),
                vec![ChatMessage {
                    role: "user".into(),
                    content: PROMPT.into(),
                    ..ChatMessage::default()
                }],
            )
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event.unwrap());
        }
        let [ProviderEvent::Text(first), ProviderEvent::Text(second), ProviderEvent::Usage(usage), ProviderEvent::FinishMetadata(metadata), ProviderEvent::Finish(FinishReason::Stop), ProviderEvent::Done] =
            events.as_slice()
        else {
            panic!("unexpected plain-chat events: {events:?}");
        };
        assert_eq!((first.as_str(), second.as_str()), ("Hel", "lo"));
        assert_eq!(usage.prompt_tokens, Some(15));
        assert_eq!(usage.completion_tokens, Some(2));
        assert_eq!(usage.total_tokens, Some(17));
        assert_eq!(metadata["status"], "completed");
    };

    timeout(Duration::from_secs(10), async { tokio::join!(serve, chat) })
        .await
        .expect("Poe Responses loopback fixture timed out");
}
