//! Loopback evidence for the explicit OpenAI-compatible Chat route only.
//! This does not qualify any first-party API, installed runtime, or tool support.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use futures_util::StreamExt;
use kepik_core::provider::{
    ChatMessage, FinishReason, ProviderClient, ProviderError, ProviderEvent, ProviderProtocol,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::time::timeout;

const TEST: &str = "explicit_gateway_chat_uses_exact_catalog_id_without_fallback";
const FIXTURE_ADDR: &str = "KEPIK_W129_GATEWAY_FIXTURE_ADDR";
const PREFIX: &str = "/tenant/compat";
const DUMMY_KEY: &str = "w129-fixture-only";
// The prefix would select Anthropic on the implicit route without KEPIK_PROTOCOL.
const MODEL: &str = "claude-LocalLab/Chat.Q4_K_M:Rev+2";
const PROMPT: &str = "Fixture text only";
const REPLY: &str = "Loopback fixture reply";

fn messages() -> Vec<ChatMessage> {
    vec![ChatMessage {
        role: "user".into(),
        content: PROMPT.into(),
        ..ChatMessage::default()
    }]
}

#[tokio::test]
async fn explicit_gateway_chat_uses_exact_catalog_id_without_fallback() {
    if let Some(address) = std::env::var_os(FIXTURE_ADDR) {
        let address: SocketAddrV4 = address.to_str().unwrap().parse().unwrap();
        assert!(address.ip().is_loopback());
        let client = ProviderClient::with_direct_protocol(
            format!("http://{address}{PREFIX}/v1/"),
            DUMMY_KEY,
            ProviderProtocol::OpenAi,
        )
        .unwrap();

        let catalog = client.list_models().await.unwrap();
        assert_eq!(catalog.len(), 1);
        let model = &catalog[0].id;
        assert_eq!(model, MODEL);

        let mut stream = client.stream_chat(model.clone(), messages()).await.unwrap();
        let mut text = String::new();
        let mut terminal = Vec::new();
        while let Some(event) = stream.next().await {
            match event.unwrap() {
                ProviderEvent::Text(delta) => text.push_str(&delta),
                event @ (ProviderEvent::Finish(FinishReason::Stop) | ProviderEvent::Done) => {
                    terminal.push(event);
                }
                event => panic!("unexpected event for text-only gateway fixture: {event:?}"),
            }
        }
        assert_eq!(text, REPLY);
        assert_eq!(
            terminal,
            vec![
                ProviderEvent::Finish(FinishReason::Stop),
                ProviderEvent::Done
            ]
        );

        assert!(matches!(
            client.list_models().await,
            Err(ProviderError::Http { status: 307, .. })
        ));
        for expected in [307, 404] {
            assert!(matches!(
                client.stream_chat(model.clone(), messages()).await,
                Err(ProviderError::Http { status, .. }) if status == expected
            ));
        }
        return;
    }

    let origin = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let proxy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let mut child = Command::new(std::env::current_exe().unwrap());
    // Exercise conflicting ambient defaults without changing the parent's env.
    child
        .args(["--exact", TEST])
        .env_clear()
        .env(FIXTURE_ADDR, origin.local_addr().unwrap().to_string())
        .env("HTTP_PROXY", &proxy_url)
        .env("ALL_PROXY", &proxy_url)
        .env("KEPIK_PROTOCOL", "anthropic")
        .kill_on_drop(true);

    let output = timeout(Duration::from_secs(10), async {
        tokio::select! {
            biased;
            _ = serve(&origin) => unreachable!("server must watch for extra requests"),
            result = proxy.accept() => panic!("gateway request tried to use the dummy proxy: {result:?}"),
            output = child.output() => output.unwrap(),
        }
    })
    .await
    .expect("loopback gateway fixture timed out");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn serve(origin: &TcpListener) {
    let catalog = json!({"data": [{"id": MODEL, "name": "Not the model ID"}]}).to_string();
    let completion = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {"content": REPLY}}]})
    );
    for (method, path, status, content_type, body) in [
        (
            "GET",
            "models",
            "200 OK",
            "application/json",
            catalog.as_str(),
        ),
        (
            "POST",
            "chat/completions",
            "200 OK",
            "text/event-stream",
            completion.as_str(),
        ),
        (
            "GET",
            "models",
            "307 Temporary Redirect",
            "application/json",
            "",
        ),
        (
            "POST",
            "chat/completions",
            "307 Temporary Redirect",
            "application/json",
            "",
        ),
        (
            "POST",
            "chat/completions",
            "404 Not Found",
            "application/json",
            r#"{"error":{"code":"model_not_found","message":"Fixture model unavailable"}}"#,
        ),
    ] {
        let (socket, _) = origin.accept().await.unwrap();
        let mut request = BufReader::new(socket);
        let mut line = String::new();
        request.read_line(&mut line).await.unwrap();
        assert_eq!(line, format!("{method} {PREFIX}/v1/{path} HTTP/1.1\r\n"));

        let mut authorization = None;
        let mut length = 0;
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
                "content-length" => length = value.trim().parse::<usize>().unwrap(),
                "proxy-authorization" | "x-api-key" | "x-goog-api-key" => {
                    panic!("unexpected credential header: {name}");
                }
                _ => {}
            }
        }
        assert_eq!(authorization.unwrap(), format!("Bearer {DUMMY_KEY}"));
        if method == "POST" {
            assert!((1..4096).contains(&length));
            let mut bytes = vec![0; length];
            request.read_exact(&mut bytes).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["model"], MODEL);
            assert_eq!(body["stream"], true);
            assert_eq!(body["messages"], json!([{"role":"user","content":PROMPT}]));
            for field in ["tools", "tool_choice", "functions", "function_call"] {
                assert!(body.get(field).is_none(), "unexpected tool field: {field}");
            }
        } else {
            assert_eq!(length, 0);
        }

        let location = if status.starts_with("307") {
            "Location: /must-not-follow\r\n"
        } else {
            ""
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{location}Connection: close\r\n\r\n{body}",
            body.len()
        );
        request
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    }
    origin.accept().await.unwrap();
    panic!("unexpected extra gateway request after terminal HTTP failure");
}
