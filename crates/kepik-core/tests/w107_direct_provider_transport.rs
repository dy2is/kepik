use std::net::SocketAddrV4;
use std::time::Duration;

use kepik_core::provider::{ProviderClient, ProviderError, ProviderProtocol};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::time::timeout;

const FIXTURE_ADDRESS: &str = "KEPIK_W107_FIXTURE_ADDRESS";
const TEST_NAME: &str = "direct_protocol_bypasses_ambient_proxy_and_refuses_redirect";

#[tokio::test]
async fn direct_protocol_bypasses_ambient_proxy_and_refuses_redirect() {
    if let Some(address) = std::env::var_os(FIXTURE_ADDRESS) {
        let address: SocketAddrV4 = address.to_str().unwrap().parse().unwrap();
        assert!(address.ip().is_loopback());
        let base_url = format!("http://{address}");
        let protocol = ProviderProtocol::Anthropic;
        let legacy = ProviderClient::with_protocol(&base_url, "fixture-key", protocol);
        let direct =
            ProviderClient::with_direct_protocol(&base_url, "fixture-key", protocol).unwrap();
        for client in [legacy, direct] {
            // An opaque model and an invalid KEPIK_PROTOCOL must not override
            // the explicitly selected Anthropic route.
            assert!(matches!(
                client.stream_chat("opaque-model".into(), vec![]).await,
                Err(ProviderError::Http { status: 307, .. })
            ));
        }
        return;
    }

    // One dummy socket plays both roles: an HTTP proxy sees the absolute URL;
    // a direct origin sees only the path. The legacy request is the control.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", TEST_NAME])
        .env_clear()
        .env(FIXTURE_ADDRESS, address.to_string())
        .env("HTTP_PROXY", format!("http://{address}"))
        .env("KEPIK_PROTOCOL", "not-a-protocol")
        .kill_on_drop(true);

    let serve = async move {
        for target in [
            format!("http://{address}/v1/messages"),
            "/v1/messages".to_owned(),
        ] {
            let (socket, _) = listener.accept().await.unwrap();
            let mut request = BufReader::new(socket);
            let mut line = String::new();
            request.read_line(&mut line).await.unwrap();
            assert_eq!(line, format!("POST {target} HTTP/1.1\r\n"));
            let mut content_length = None;
            let mut api_key = None;
            loop {
                line.clear();
                assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = Some(value.trim().parse::<usize>().unwrap());
                } else if name.eq_ignore_ascii_case("x-api-key") {
                    api_key = Some(value.trim().to_owned());
                }
                assert!(!name.eq_ignore_ascii_case("authorization"));
            }
            assert_eq!(api_key.as_deref(), Some("fixture-key"));
            request
                .read_exact(&mut vec![0; content_length.unwrap()])
                .await
                .unwrap();
            request
                .get_mut()
                .write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        }
    };

    let (output, ()) = timeout(Duration::from_secs(10), async {
        tokio::join!(child.output(), serve)
    })
    .await
    .expect("loopback transport fixture timed out");
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
