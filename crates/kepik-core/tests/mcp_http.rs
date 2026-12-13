use kepik_core::provider::ToolCall;
use kepik_core::tools::mcp_http::{
    validate_http_url, McpHttpHub, MAX_SEARCH_RESULTS, MAX_TOOL_OUTPUT_BYTES,
};
use kepik_core::tools::ToolHost;
use kepik_core::{Journal, RuntimeToolHost, ToolStatus};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone, Copy)]
enum MockWireMode {
    Json,
    Sse,
}

#[derive(Default)]
struct MockStats {
    initialize_count: AtomicUsize,
    initialized_notif_count: AtomicUsize,
    tools_list_count: AtomicUsize,
    tools_call_count: AtomicUsize,
    seen_session_ids: Mutex<Vec<Option<String>>>,
}

async fn spawn_mock_mcp_server(
    mode: MockWireMode,
    session_id: &'static str,
    tool_count: usize,
) -> (String, Arc<MockStats>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stats = Arc::new(MockStats::default());
    let stats_bg = stats.clone();

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let stats = stats_bg.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;

                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let head = String::from_utf8_lossy(&raw[..pos]);
                            for line in head.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len {
                            break;
                        }
                    }
                }

                let Some(end) = header_end else {
                    return;
                };
                let head = String::from_utf8_lossy(&raw[..end]);
                let mut headers = HashMap::new();
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                    }
                }
                let req_sid = headers.get("mcp-session-id").cloned();
                let body_bytes = &raw[end..raw.len().min(end + content_len)];
                let req: Value = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                let id = req.get("id").cloned();

                if method == "notifications/initialized" {
                    stats.initialized_notif_count.fetch_add(1, Ordering::SeqCst);
                    stats.seen_session_ids.lock().unwrap().push(req_sid);
                    let resp = format!(
                        "HTTP/1.1 202 Accepted\r\nMcp-Session-Id: {session_id}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                let rpc_payload = match method {
                    "initialize" => {
                        stats.initialize_count.fetch_add(1, Ordering::SeqCst);
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "mock-mcp", "version": "1.0.0" }
                            }
                        })
                    }
                    "tools/list" => {
                        stats.tools_list_count.fetch_add(1, Ordering::SeqCst);
                        stats.seen_session_ids.lock().unwrap().push(req_sid);
                        let mut tools = Vec::new();
                        for idx in 1..=tool_count {
                            let (name, desc) = if idx == 1 {
                                (
                                    "web_search".to_owned(),
                                    "Search the web via SearXNG and return snippets.".to_owned(),
                                )
                            } else if idx == 2 {
                                (
                                    "deep_search".to_owned(),
                                    "Run multi-hop web research with synthesis.".to_owned(),
                                )
                            } else {
                                (
                                    format!("extra_tool_{idx:02}"),
                                    format!("Auxiliary mock tool number {idx} for bloat testing."),
                                )
                            };
                            tools.push(json!({
                                "name": name,
                                "description": desc,
                                "inputSchema": {
                                    "type": "object",
                                    "required": ["query"],
                                    "properties": {
                                        "query": { "type": "string", "description": "Search query" }
                                    }
                                }
                            }));
                        }
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "tools": tools }
                        })
                    }
                    "tools/call" => {
                        stats.tools_call_count.fetch_add(1, Ordering::SeqCst);
                        stats.seen_session_ids.lock().unwrap().push(req_sid);
                        let tool_name = req
                            .pointer("/params/name")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let query = req
                            .pointer("/params/arguments/query")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        match tool_name {
                            "web_search" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{
                                        "type": "text",
                                        "text": format!("Results for '{query}': leaked token ghp_1234567890abcdef1234567890abcdef1234")
                                    }]
                                }
                            }),
                            "huge_output" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{
                                        "type": "text",
                                        "text": "X".repeat(MAX_TOOL_OUTPUT_BYTES + 4096)
                                    }]
                                }
                            }),
                            "rpc_error_tool" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32602,
                                    "message": "invalid parameters from mock server"
                                }
                            }),
                            "tool_is_error" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "isError": true,
                                    "content": [{ "type": "text", "text": "upstream search backend failed" }]
                                }
                            }),
                            _ => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": format!("called {tool_name}") }]
                                }
                            }),
                        }
                    }
                    _ => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": "method not found" }
                    }),
                };

                let (content_type, body) = match mode {
                    MockWireMode::Json => (
                        "application/json",
                        serde_json::to_string(&rpc_payload).unwrap(),
                    ),
                    MockWireMode::Sse => (
                        "text/event-stream",
                        format!(
                            "event: message\ndata: {}\n\n",
                            serde_json::to_string(&rpc_payload).unwrap()
                        ),
                    ),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nMcp-Session-Id: {session_id}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}/mcp"), stats, handle)
}

#[tokio::test]
async fn streamable_http_json_and_sse_anti_bloat_lazy_discovery_and_call() {
    let (json_url, json_stats, h1) =
        spawn_mock_mcp_server(MockWireMode::Json, "sid-json-1", 25).await;
    let (sse_url, sse_stats, h2) = spawn_mock_mcp_server(MockWireMode::Sse, "sid-sse-2", 4).await;

    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(
        home.path().join("mcp.json"),
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "rpi-json": {
                    "type": "streamable-http",
                    "url": json_url
                },
                "rpi-sse": {
                    "transport": "http",
                    "serverUrl": sse_url
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let hub = McpHttpHub::from_kepik_home(home.path()).expect("hub should load from mcp.json");
    assert_eq!(hub.server_names(), vec!["rpi-json", "rpi-sse"]);

    let journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "mcp-session").unwrap(),
    ));
    let host = RuntimeToolHost::new(journal, workspace.path(), "mcp-session")
        .unwrap()
        .with_read_only_tools()
        .with_mcp_hub(hub.clone());

    // Anti-bloat proof: even with 25 + 4 = 29 remote tools, only 2 compact
    // meta-tools are ever exposed to the model.
    let extra = host.extra_descriptors();
    assert_eq!(extra.len(), 2);
    assert_eq!(extra[0].name, "mcp_search");
    assert_eq!(extra[1].name, "mcp_call");
    assert!(extra[0].description.contains("rpi-json"));
    assert!(extra[0].description.contains("rpi-sse"));
    // Lazy discovery: zero network calls happened at startup.
    assert_eq!(json_stats.initialize_count.load(Ordering::SeqCst), 0);
    assert_eq!(sse_stats.initialize_count.load(Ordering::SeqCst), 0);

    // 1. Broad mcp_search across both servers: capped at MAX_SEARCH_RESULTS (10).
    let search_all = host
        .execute(&ToolCall {
            id: "c-search-all".into(),
            name: "mcp_search".into(),
            arguments: json!({}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(
        search_all.status,
        ToolStatus::Succeeded,
        "{}",
        search_all.text
    );
    assert_eq!(search_all.meta["total_matched"], 29);
    assert_eq!(search_all.meta["returned"], MAX_SEARCH_RESULTS);
    assert_eq!(search_all.meta["truncated"], true);
    assert_eq!(json_stats.initialize_count.load(Ordering::SeqCst), 1);
    assert_eq!(json_stats.initialized_notif_count.load(Ordering::SeqCst), 1);
    assert_eq!(json_stats.tools_list_count.load(Ordering::SeqCst), 1);
    assert_eq!(sse_stats.initialize_count.load(Ordering::SeqCst), 1);
    assert_eq!(sse_stats.tools_list_count.load(Ordering::SeqCst), 1);

    // 2. Second filtered mcp_search uses the cache (0 additional tools/list RPCs).
    let search_web = host
        .execute(&ToolCall {
            id: "c-search-web".into(),
            name: "mcp_search".into(),
            arguments: json!({"query": "searxng", "server": "rpi-json"}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(search_web.status, ToolStatus::Succeeded);
    assert_eq!(search_web.meta["total_matched"], 1);
    assert!(search_web.text.contains("web_search"));
    assert!(search_web.text.contains("inputSchema"));
    assert_eq!(json_stats.tools_list_count.load(Ordering::SeqCst), 1);

    // 3. mcp_call over SSE server + redaction + untrusted framing + Mcp-Session-Id.
    let call_sse = host
        .execute(&ToolCall {
            id: "c-call-sse".into(),
            name: "mcp_call".into(),
            arguments: json!({
                "server": "rpi-sse",
                "tool": "web_search",
                "arguments": {"query": "rust mcp"}
            }),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(call_sse.status, ToolStatus::Succeeded, "{}", call_sse.text);
    assert!(call_sse.text.contains("Results for 'rust mcp'"));
    assert!(
        !call_sse
            .text
            .contains("ghp_1234567890abcdef1234567890abcdef1234"),
        "secret token must be redacted: {}",
        call_sse.text
    );
    assert!(call_sse
        .text
        .contains(kepik_core::tools::redact::UNTRUSTED_FOOTER));
    assert_eq!(call_sse.meta["untrusted"], true);
    let sse_sids = sse_stats.seen_session_ids.lock().unwrap().clone();
    assert!(
        sse_sids
            .iter()
            .all(|sid| sid.as_deref() == Some("sid-sse-2")),
        "expected Mcp-Session-Id propagation on every post-init request: {sse_sids:?}"
    );

    // 4. Bounded output cap (32 KiB).
    let call_huge = host
        .execute(&ToolCall {
            id: "c-call-huge".into(),
            name: "mcp_call".into(),
            arguments: json!({
                "server": "rpi-json",
                "tool": "huge_output",
                "arguments": {}
            }),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(call_huge.status, ToolStatus::Succeeded);
    assert_eq!(call_huge.meta["truncated"], true);
    assert!(call_huge.text.contains("[truncated: output exceeded"));

    // 5. Server JSON-RPC error, isError=true, and unknown server return clean failures.
    let call_rpc_err = host
        .execute(&ToolCall {
            id: "c-rpc-err".into(),
            name: "mcp_call".into(),
            arguments: json!({"server": "rpi-json", "tool": "rpc_error_tool", "arguments": {}}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(call_rpc_err.status, ToolStatus::Failed);
    assert!(call_rpc_err
        .text
        .contains("invalid parameters from mock server"));

    let call_is_err = host
        .execute(&ToolCall {
            id: "c-is-err".into(),
            name: "mcp_call".into(),
            arguments: json!({"server": "rpi-json", "tool": "tool_is_error", "arguments": {}}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(call_is_err.status, ToolStatus::Failed);
    assert!(call_is_err.text.contains("upstream search backend failed"));

    let call_unknown = host
        .execute(&ToolCall {
            id: "c-unknown".into(),
            name: "mcp_call".into(),
            arguments: json!({"server": "does-not-exist", "tool": "web_search", "arguments": {}}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(call_unknown.status, ToolStatus::Failed);
    assert!(call_unknown
        .text
        .contains("unknown MCP server 'does-not-exist'"));

    h1.abort();
    h2.abort();
}

#[tokio::test]
async fn offline_server_is_reported_cleanly_without_panicking() {
    // Bind and immediately drop a loopback listener so the port is closed.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = listener.local_addr().unwrap();
    drop(listener);

    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(
        home.path().join("mcp.json"),
        serde_json::to_string(&json!({
            "mcpServers": {
                "offline-pi": {
                    "type": "streamable-http",
                    "url": format!("http://{dead_addr}/mcp")
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let hub = McpHttpHub::from_kepik_home(home.path()).expect("offline server still loads cleanly");
    let journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "offline-session").unwrap(),
    ));
    let host = RuntimeToolHost::new(journal, workspace.path(), "offline-session")
        .unwrap()
        .with_read_only_tools()
        .with_mcp_hub(hub);

    let search = host
        .execute(&ToolCall {
            id: "c-offline-search".into(),
            name: "mcp_search".into(),
            arguments: json!({}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(search.status, ToolStatus::Succeeded);
    assert_eq!(search.meta["returned"], 0);
    assert!(
        search.meta["server_errors"]["offline-pi"]
            .as_str()
            .is_some_and(|s| s.contains("initialize failed")),
        "expected clean server error: {}",
        search.meta
    );

    let call = host
        .execute(&ToolCall {
            id: "c-offline-call".into(),
            name: "mcp_call".into(),
            arguments: json!({"server": "offline-pi", "tool": "web_search", "arguments": {}}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(call.status, ToolStatus::Failed);
    assert!(call.text.contains("offline-pi"));
}

#[tokio::test]
async fn negative_controls_missing_empty_stdio_and_invalid_urls_expose_zero_mcp_tools() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();

    // 1. Missing mcp.json -> None and 0 extra descriptors.
    assert!(McpHttpHub::from_kepik_home(home.path()).is_none());
    let journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "neg-session").unwrap(),
    ));
    let host = RuntimeToolHost::new(journal, workspace.path(), "neg-session")
        .unwrap()
        .with_read_only_tools();
    assert!(host.extra_descriptors().is_empty());
    let refused = host
        .execute(&ToolCall {
            id: "c-refused".into(),
            name: "mcp_search".into(),
            arguments: json!({}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(refused.status, ToolStatus::Rejected);

    // 2. Empty mcpServers -> None.
    std::fs::write(home.path().join("mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
    assert!(McpHttpHub::from_kepik_home(home.path()).is_none());

    // 3. Stdio-only / invalid URL entries -> None.
    std::fs::write(
        home.path().join("mcp.json"),
        serde_json::to_string(&json!({
            "mcpServers": {
                "quarantined-stdio": { "type": "stdio", "command": "cat" },
                "bad-scheme": { "type": "streamable-http", "url": "file:///etc/passwd" },
                "bad-ctrl": { "type": "streamable-http", "url": "http://127.0.0.1:8765/mcp\r\nX: y" },
                "disabled-ok": { "type": "streamable-http", "url": "http://127.0.0.1:8765/mcp", "disabled": true }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(McpHttpHub::from_kepik_home(home.path()).is_none());

    // Direct URL validator checks.
    assert!(validate_http_url("http://10.42.0.10:8765/mcp").is_ok());
    assert!(validate_http_url("https://mcp.example.com/v1").is_ok());
    assert!(validate_http_url("ftp://example.com/mcp").is_err());
    assert!(validate_http_url("http://").is_err());
    assert!(validate_http_url("http://host/path\nHeader: bad").is_err());
}
