use kepik_core::engine::Engine;
use kepik_core::provider::{ProviderClient, ProviderProtocol};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[tokio::test]
async fn prebound_provider_drives_a_plain_chat_turn_for_an_opaque_model() {
    const STREAM: &str = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hello\"}]},\"finishReason\":\"STOP\"}]}\n\n";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut request = BufReader::new(socket);
        let mut request_line = String::new();
        request.read_line(&mut request_line).await.unwrap();
        let mut content_length = None;
        loop {
            let mut header = String::new();
            assert_ne!(request.read_line(&mut header).await.unwrap(), 0);
            if header == "\r\n" {
                break;
            }
            if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; content_length.unwrap()];
        request.read_exact(&mut body).await.unwrap();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{STREAM}",
            STREAM.len(),
        );
        request
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
        (
            request_line,
            serde_json::from_slice::<Value>(&body).unwrap(),
        )
    });

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let client =
        ProviderClient::with_protocol(format!("http://{address}"), "", ProviderProtocol::Gemini);
    let mut engine = Engine::new_with_workspace_and_provider(
        root.path().join("state"),
        "bound-provider",
        &workspace,
        client,
        "opaque-123",
    )
    .unwrap();

    let reply = engine.chat("Say hello").await.unwrap();
    let (request_line, body) = server.await.unwrap();
    assert_eq!(
        request_line,
        "POST /v1beta/models/opaque-123:streamGenerateContent?alt=sse HTTP/1.1\r\n"
    );
    assert!(body.get("tools").is_none(), "{body}");
    assert_eq!(reply, "hello");
}
