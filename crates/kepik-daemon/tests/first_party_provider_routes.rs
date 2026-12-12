//! Integration tests for Block 1.3 — First-Party Live Provider Routes.
//!
//! Exercises direct first-party route resolution, fail-closed auth & model
//! admission, and real loopback HTTP round-trips for:
//! - OpenAI Responses (`/v1/responses`, `Authorization: Bearer ...`, `store: false`)
//! - Google Gemini (`/v1beta/models/<model>:streamGenerateContent?alt=sse`, `x-goog-api-key`)
//! - Anthropic Messages (`/v1/messages`, `x-api-key`, `anthropic-version: 2023-06-01`)

use futures_util::StreamExt;
use kepik_core::provider::{ChatMessage, ProviderEvent, ProviderProtocol};
use kepik_daemon::provider_routes::{
    resolve_first_party_route, NativeProvider, ANTHROPIC_API_VERSION,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct CapturedHttpRequest {
    request_line: String,
    headers: BTreeMap<String, String>,
    body: String,
}

async fn spawn_loopback_sse_server(
    sse_payload: &'static str,
) -> (String, tokio::task::JoinHandle<CapturedHttpRequest>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());

    let handle = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);

        let mut request_line = String::new();
        reader.read_line(&mut request_line).await.unwrap();
        let request_line = request_line.trim_end_matches(&['\r', '\n'][..]).to_owned();

        let mut headers = BTreeMap::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                break;
            }
            if let Some((name, value)) = trimmed.split_once(':') {
                let lower = name.trim().to_ascii_lowercase();
                let val = value.trim().to_owned();
                if lower == "content-length" {
                    content_length = val.parse().unwrap_or(0);
                }
                headers.insert(lower, val);
            }
        }

        let mut body_bytes = vec![0u8; content_length];
        if content_length > 0 {
            reader.read_exact(&mut body_bytes).await.unwrap();
        }
        let body = String::from_utf8(body_bytes).unwrap();

        let mut socket = reader.into_inner();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sse_payload.len(),
            sse_payload
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();

        CapturedHttpRequest {
            request_line,
            headers,
            body,
        }
    });

    (base_url, handle)
}

#[tokio::test]
async fn direct_openai_responses_route_round_trip() {
    const KEY: &str = "sk-openai-direct-loopback-test";
    const MODEL: &str = "gpt-5.4";
    const SSE: &str = concat!(
        "event: response.output_text.delta\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello from OpenAI Responses\"}\n\n",
        "event: response.completed\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":4}}}\n\n"
    );

    let (server_base, server) = spawn_loopback_sse_server(SSE).await;
    let override_url = format!("{server_base}/v1/responses");

    let route = resolve_first_party_route(&|name| match name {
        "KEPIK_PROVIDER" => Some("openai".into()),
        "OPENAI_API_KEY" => Some(KEY.into()),
        "KEPIK_OPENAI_BASE_URL" => Some(override_url.clone()),
        "KEPIK_MODEL" => Some(MODEL.into()),
        "KEPIK_PROVIDER_ACCOUNT" => Some("openai-direct".into()),
        "KEPIK_BASE_URL" | "KEPIK_API_KEY" => {
            panic!("legacy proxy var {name} must not be consulted for direct route")
        }
        _ => None,
    })
    .unwrap()
    .expect("openai route should resolve");

    assert_eq!(route.provider(), NativeProvider::OpenAi);
    assert_eq!(route.protocol(), ProviderProtocol::OpenAiResponses);
    assert_eq!(route.endpoint_url(), format!("{server_base}/v1/responses"));
    assert_eq!(route.account(), Some("openai-direct"));
    assert_eq!(route.model(), Some(MODEL));
    route.admit_model(MODEL).unwrap();

    let client = route.build_client().unwrap();
    let mut stream = client
        .stream_chat(
            MODEL.into(),
            vec![ChatMessage {
                role: "user".into(),
                content: "Ping".into(),
                ..Default::default()
            }],
        )
        .await
        .unwrap();

    let mut text = String::new();
    let mut saw_done = false;
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ProviderEvent::Text(chunk) => text.push_str(&chunk),
            ProviderEvent::Done => saw_done = true,
            _ => {}
        }
    }
    assert_eq!(text, "Hello from OpenAI Responses");
    assert!(saw_done);

    let captured = server.await.unwrap();
    assert_eq!(captured.request_line, "POST /v1/responses HTTP/1.1");
    assert_eq!(
        captured.headers.get("authorization").map(String::as_str),
        Some("Bearer sk-openai-direct-loopback-test")
    );
    let body: Value = serde_json::from_str(&captured.body).unwrap();
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["store"], false);
}

#[tokio::test]
async fn direct_google_gemini_route_round_trip() {
    const KEY: &str = "AIza-gemini-direct-loopback-test";
    const MODEL: &str = "gemini-2.5-pro";
    const SSE: &str = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hello from Gemini\"}]},\"finishReason\":\"STOP\"}]}\n\n";

    let (server_base, server) = spawn_loopback_sse_server(SSE).await;
    let override_url = format!("{server_base}/v1beta");

    let route = resolve_first_party_route(&|name| match name {
        "KEPIK_PROVIDER" => Some("google".into()),
        "GOOGLE_API_KEY" => Some(KEY.into()),
        "KEPIK_GEMINI_BASE_URL" => Some(override_url.clone()),
        "KEPIK_MODEL" => Some(MODEL.into()),
        "KEPIK_BASE_URL" | "KEPIK_API_KEY" => {
            panic!("legacy proxy var {name} must not be consulted for direct route")
        }
        _ => None,
    })
    .unwrap()
    .expect("google route should resolve");

    assert_eq!(route.provider(), NativeProvider::Gemini);
    assert_eq!(route.protocol(), ProviderProtocol::Gemini);
    assert_eq!(route.api_key_source(), "GOOGLE_API_KEY");
    assert_eq!(route.endpoint_url(), format!("{server_base}/v1beta"));
    route.admit_model(MODEL).unwrap();

    let client = route.build_client().unwrap();
    let mut stream = client
        .stream_chat(
            MODEL.into(),
            vec![ChatMessage {
                role: "user".into(),
                content: "Ping".into(),
                ..Default::default()
            }],
        )
        .await
        .unwrap();

    let mut text = String::new();
    let mut saw_done = false;
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ProviderEvent::Text(chunk) => text.push_str(&chunk),
            ProviderEvent::Done => saw_done = true,
            _ => {}
        }
    }
    assert_eq!(text, "Hello from Gemini");
    assert!(saw_done);

    let captured = server.await.unwrap();
    assert_eq!(
        captured.request_line,
        "POST /v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse HTTP/1.1"
    );
    assert_eq!(
        captured.headers.get("x-goog-api-key").map(String::as_str),
        Some(KEY)
    );
    assert!(
        !captured.headers.contains_key("authorization"),
        "Gemini direct route must authenticate with x-goog-api-key, not Bearer"
    );
}

#[tokio::test]
async fn direct_anthropic_messages_route_round_trip() {
    const KEY: &str = "sk-ant-direct-loopback-test";
    const MODEL: &str = "claude-sonnet-4-6";
    const SSE: &str = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello from Anthropic Messages\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    );

    let (server_base, server) = spawn_loopback_sse_server(SSE).await;
    let override_url = format!("{server_base}/v1/messages");

    let route = resolve_first_party_route(&|name| match name {
        "KEPIK_PROVIDER" => Some("anthropic".into()),
        "ANTHROPIC_API_KEY" => Some(KEY.into()),
        "KEPIK_ANTHROPIC_BASE_URL" => Some(override_url.clone()),
        "KEPIK_MODEL" => Some(MODEL.into()),
        "KEPIK_BASE_URL" | "KEPIK_API_KEY" => {
            panic!("legacy proxy var {name} must not be consulted for direct route")
        }
        _ => None,
    })
    .unwrap()
    .expect("anthropic route should resolve");

    assert_eq!(route.provider(), NativeProvider::Anthropic);
    assert_eq!(route.protocol(), ProviderProtocol::Anthropic);
    assert_eq!(route.anthropic_version(), Some(ANTHROPIC_API_VERSION));
    assert_eq!(route.endpoint_url(), format!("{server_base}/v1/messages"));
    route.admit_model(MODEL).unwrap();

    let client = route.build_client().unwrap();
    let mut stream = client
        .stream_chat(
            MODEL.into(),
            vec![ChatMessage {
                role: "user".into(),
                content: "Ping".into(),
                ..Default::default()
            }],
        )
        .await
        .unwrap();

    let mut text = String::new();
    let mut saw_done = false;
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ProviderEvent::Text(chunk) => text.push_str(&chunk),
            ProviderEvent::Done => saw_done = true,
            _ => {}
        }
    }
    assert_eq!(text, "Hello from Anthropic Messages");
    assert!(saw_done);

    let captured = server.await.unwrap();
    assert_eq!(captured.request_line, "POST /v1/messages HTTP/1.1");
    assert_eq!(
        captured.headers.get("x-api-key").map(String::as_str),
        Some(KEY)
    );
    assert_eq!(
        captured
            .headers
            .get("anthropic-version")
            .map(String::as_str),
        Some("2023-06-01")
    );
    let body: Value = serde_json::from_str(&captured.body).unwrap();
    assert_eq!(body["model"], MODEL);
}

#[test]
fn missing_api_key_fails_closed_without_proxy_or_provider_fallback() {
    for (selector, expected_env) in [
        ("openai", "OPENAI_API_KEY"),
        ("google", "GEMINI_API_KEY or GOOGLE_API_KEY"),
        ("anthropic", "ANTHROPIC_API_KEY"),
    ] {
        let err = resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some(selector.into()),
            "KEPIK_BASE_URL" => Some("http://127.0.0.1:8791".into()),
            "KEPIK_API_KEY" => Some("proxy-key-must-never-be-substituted".into()),
            // Supply every OTHER provider's key to prove zero cross-provider fallback.
            "OPENAI_API_KEY" if selector != "openai" => Some("other-openai-key".into()),
            "GEMINI_API_KEY" if selector != "google" => Some("other-gemini-key".into()),
            "ANTHROPIC_API_KEY" if selector != "anthropic" => Some("other-anthropic-key".into()),
            _ => None,
        })
        .unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let msg = err.to_string();
        assert!(
            msg.contains(expected_env),
            "expected diagnostic naming {expected_env}, got: {msg}"
        );
        assert!(
            !msg.contains("proxy-key-must-never-be-substituted"),
            "error must never echo secrets"
        );
    }
}

#[test]
fn mismatched_provider_and_model_is_rejected_at_resolution_and_admission() {
    // Resolution-time rejection via KEPIK_MODEL
    for (selector, key_var, mismatched_model) in [
        ("openai", "OPENAI_API_KEY", "claude-sonnet-4-6"),
        ("openai", "OPENAI_API_KEY", "gemini-4-neon"),
        ("google", "GEMINI_API_KEY", "gpt-5.4"),
        ("anthropic", "ANTHROPIC_API_KEY", "gemini-4-neon"),
        ("anthropic", "ANTHROPIC_API_KEY", "openai/gpt-5.4"),
    ] {
        let err = resolve_first_party_route(&|name| match name {
            "KEPIK_PROVIDER" => Some(selector.into()),
            var if var == key_var => Some("valid-test-key".into()),
            "KEPIK_MODEL" => Some(mismatched_model.into()),
            _ => None,
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(
            err.to_string().contains("refusing silent substitution"),
            "unexpected error for {selector}/{mismatched_model}: {err}"
        );
    }

    // Admission-time rejection against both cross-vendor model and pinned KEPIK_MODEL
    let route = resolve_first_party_route(&|name| match name {
        "KEPIK_PROVIDER" => Some("openai".into()),
        "OPENAI_API_KEY" => Some("valid-test-key".into()),
        "KEPIK_MODEL" => Some("gpt-5.4".into()),
        _ => None,
    })
    .unwrap()
    .unwrap();

    assert!(route.admit_model("gpt-5.4").is_ok());

    let cross_vendor_err = route.admit_model("claude-opus-4-6").unwrap_err();
    assert_eq!(cross_vendor_err.kind(), io::ErrorKind::InvalidInput);
    assert!(cross_vendor_err
        .to_string()
        .contains("refusing silent substitution"));

    let unpinned_err = route.admit_model("gpt-5.4-mini").unwrap_err();
    assert_eq!(unpinned_err.kind(), io::ErrorKind::InvalidInput);
    assert!(unpinned_err.to_string().contains("does not match pinned"));
}

#[test]
fn unset_provider_preserves_legacy_routing_without_consulting_keys() {
    let route = resolve_first_party_route(&|name| {
        assert_eq!(
            name, "KEPIK_PROVIDER",
            "unset KEPIK_PROVIDER must not read {name}"
        );
        None
    })
    .unwrap();
    assert!(route.is_none());
}
