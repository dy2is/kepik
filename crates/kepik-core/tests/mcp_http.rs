use kepik_core::provider::ToolCall;
use kepik_core::tools::mcp_http::{
    validate_http_url, McpHttpHub, McpServerConfig, RemoteDispatch, MAX_SEARCH_RESULTS,
    MAX_TOOL_OUTPUT_BYTES,
};
use kepik_core::tools::{ToolErrorKind, ToolHost};
use kepik_core::{Journal, RuntimeToolHost, ToolStatus};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    tools_list_bytes: AtomicUsize,
    tools_call_count: AtomicUsize,
    seen_session_ids: Mutex<Vec<Option<String>>>,
    initialize_sids: Mutex<Vec<Option<String>>>,
    list_sids: Mutex<Vec<Option<String>>>,
    gates: Mutex<std::collections::HashMap<String, Arc<MockGate>>>,
}

/// A one-way test gate: opened once, every waiter passes. Condition +
/// Notify (future created before the check) makes open/wait race-free.
struct MockGate {
    open: Mutex<bool>,
    notify: tokio::sync::Notify,
}

impl MockGate {
    fn new() -> Self {
        Self {
            open: Mutex::new(false),
            notify: tokio::sync::Notify::new(),
        }
    }
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.notify.notify_waiters();
    }
    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            if *self.open.lock().unwrap() {
                return;
            }
            notified.await;
        }
    }
}

fn mock_gate(stats: &MockStats, name: &str) -> Arc<MockGate> {
    stats
        .gates
        .lock()
        .unwrap()
        .entry(name.to_owned())
        .or_insert_with(|| Arc::new(MockGate::new()))
        .clone()
}

async fn spawn_mock_mcp_server(
    mode: MockWireMode,
    session_id: &'static str,
    tool_count: usize,
) -> (String, Arc<MockStats>, tokio::task::JoinHandle<()>) {
    spawn_mock_with(mode, session_id, tool_count, |_, _| {}).await
}

async fn spawn_mock_with(
    mode: MockWireMode,
    session_id: &'static str,
    tool_count: usize,
    customize: impl Fn(&Value, &mut Value) + Clone + Send + 'static,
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
            let customize = customize.clone();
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
                    // Test hook: customize may set _http_status/_session_id
                    // on a scratch object to override this response.
                    let mut scratch = json!({});
                    customize(&req, &mut scratch);
                    let status = scratch
                        .get("_http_status")
                        .and_then(Value::as_u64)
                        .unwrap_or(202);
                    let sid = scratch
                        .get("_session_id")
                        .and_then(Value::as_str)
                        .unwrap_or(session_id);
                    let sid_header = if sid.is_empty() {
                        String::new()
                    } else {
                        format!("Mcp-Session-Id: {sid}\r\n")
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\n{sid_header}Content-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                let mut rpc_payload = match method {
                    "initialize" => {
                        stats.initialize_count.fetch_add(1, Ordering::SeqCst);
                        stats.initialize_sids.lock().unwrap().push(req_sid.clone());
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
                        stats.list_sids.lock().unwrap().push(req_sid.clone());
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
                            "read_page_404" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "isError": true,
                                    "content": [{ "type": "text", "text": "http_404" }]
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

                customize(&req, &mut rpc_payload);
                // Test-only hook: a customize closure may attach
                // "_extra_sse": ["<raw event payload>", ...] to emit extra
                // SSE data events before the main payload (notifications,
                // interleaved requests). Stripped before serialization.
                let extra_sse: Vec<String> = rpc_payload
                    .as_object_mut()
                    .and_then(|object| object.remove("_extra_sse"))
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let extra_sse_after: Vec<String> = rpc_payload
                    .as_object_mut()
                    .and_then(|object| object.remove("_extra_sse_after"))
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                // Test-only transport overrides, stripped before write:
                // "_http_status" (u64), "_session_id" (string; "" omits the
                // header), "_delay_ms" (u64 response delay).
                let status_override: Option<u64> = rpc_payload
                    .as_object_mut()
                    .and_then(|object| object.remove("_http_status"))
                    .and_then(|v| v.as_u64());
                let sid_override: Option<String> = rpc_payload
                    .as_object_mut()
                    .and_then(|object| object.remove("_session_id"))
                    .and_then(|v| v.as_str().map(str::to_owned));
                let delay_ms: u64 = rpc_payload
                    .as_object_mut()
                    .and_then(|object| object.remove("_delay_ms"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let gate_arrive: Option<String> = rpc_payload
                    .as_object_mut()
                    .and_then(|object| object.remove("_gate_arrive"))
                    .and_then(|v| v.as_str().map(str::to_owned));
                let gate_release: Option<String> = rpc_payload
                    .as_object_mut()
                    .and_then(|object| object.remove("_gate_release"))
                    .and_then(|v| v.as_str().map(str::to_owned));
                let (content_type, body) = match mode {
                    MockWireMode::Json => (
                        "application/json",
                        serde_json::to_string(&rpc_payload).unwrap(),
                    ),
                    MockWireMode::Sse => (
                        "text/event-stream",
                        format!(
                            "{}event: message\ndata: {}\n\n{}",
                            extra_sse
                                .iter()
                                .map(|event| format!("data: {event}\n\n"))
                                .collect::<String>(),
                            serde_json::to_string(&rpc_payload).unwrap(),
                            extra_sse_after
                                .iter()
                                .map(|event| format!("data: {event}\n\n"))
                                .collect::<String>(),
                        ),
                    ),
                };
                if method == "tools/list" {
                    stats
                        .tools_list_bytes
                        .fetch_add(body.len(), Ordering::SeqCst);
                }
                if delay_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                }
                if let Some(id) = &gate_arrive {
                    mock_gate(&stats, id).open();
                }
                if let Some(id) = &gate_release {
                    mock_gate(&stats, id).wait().await;
                }
                let status_line = match status_override {
                    Some(code) => format!("HTTP/1.1 {code} X"),
                    None => "HTTP/1.1 200 OK".to_owned(),
                };
                let sid_header = match sid_override.as_deref() {
                    Some("") => String::new(),
                    Some(sid) => format!("Mcp-Session-Id: {sid}\r\n"),
                    None => format!("Mcp-Session-Id: {session_id}\r\n"),
                };
                let resp = format!(
                    "{status_line}\r\nContent-Type: {content_type}\r\n{sid_header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}/mcp"), stats, handle)
}

fn hub_for(servers: &[(&str, &str)]) -> McpHttpHub {
    let entries = servers
        .iter()
        .map(|&(name, url)| {
            let config = McpServerConfig {
                url: Some(url.to_owned()),
                trust_read_only_hints: true,
                ..Default::default()
            };
            (name.to_owned(), config)
        })
        .collect();
    McpHttpHub::from_servers(entries).unwrap()
}

fn search_call(id: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "mcp_search".into(),
        arguments,
        error: None,
        args_repaired: false,
        provider_id: None,
        provider_index: 0,
    }
}

#[tokio::test]
async fn concurrent_searches_share_large_json_and_sse_catalogs_and_find_late_matches() {
    fn large_catalog(req: &Value, response: &mut Value) {
        if req["method"] == "tools/list" {
            // The matching tool follows an entire MiB of schema on the wire.
            response["result"]["tools"][0]["inputSchema"]["properties"]["query"]["description"] =
                Value::String("x".repeat(1024 * 1024));
        }
    }
    let (json_url, json_stats, json_server) =
        spawn_mock_with(MockWireMode::Json, "json-large", 2, large_catalog).await;
    let (sse_url, sse_stats, sse_server) =
        spawn_mock_with(MockWireMode::Sse, "sse-large", 2, large_catalog).await;
    let hub = hub_for(&[("json", &json_url), ("sse", &sse_url)]);

    // Poll all cold-cache searches before the first loopback response arrives.
    let queries = ["deep_search", "web_search", "deep_search", "web_search"];
    let searches = queries.map(|query| hub.search_tools(Some(query), None));
    let results = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        futures_util::future::join_all(searches),
    )
    .await
    .expect("concurrent discovery stalled");
    for (query, result) in queries.into_iter().zip(results) {
        let output = result.unwrap();
        assert!(output.catalog_complete, "{:?}", output.server_errors);
        assert_eq!(output.catalog_tools_seen, 4);
        assert_eq!(output.total_matched, 2);
        assert_eq!(output.tools.len(), 2);
        for server in ["json", "sse"] {
            assert!(output
                .tools
                .iter()
                .any(|tool| tool.server == server && tool.name == query));
        }
        assert!(serde_json::to_vec(&output).unwrap().len() < 8192);
    }
    for stats in [json_stats, sse_stats] {
        assert_eq!(stats.initialize_count.load(Ordering::SeqCst), 1);
        assert_eq!(stats.tools_list_count.load(Ordering::SeqCst), 1);
        assert!(stats.tools_list_bytes.load(Ordering::SeqCst) > 1024 * 1024);
        assert_eq!(stats.tools_call_count.load(Ordering::SeqCst), 0);
    }
    json_server.abort();
    sse_server.abort();
}

#[tokio::test]
async fn initialize_and_tool_calls_keep_the_512_kib_http_limit() {
    for mode in [MockWireMode::Json, MockWireMode::Sse] {
        for method in ["initialize", "tools/call"] {
            let (url, stats, server) = spawn_mock_with(mode, "bounded", 1, move |req, response| {
                if req["method"] == method {
                    let large = Value::String("x".repeat(512 * 1024));
                    if method == "initialize" {
                        response["result"]["instructions"] = large;
                    } else {
                        response["result"]["content"][0]["text"] = large;
                    }
                }
            })
            .await;
            let hub = hub_for(&[("bounded", &url)]);
            let error = hub
                .call_tool("bounded", "web_search", json!({"query":"hello"}))
                .await
                .expect_err("oversized HTTP response must fail before output truncation");
            assert!(
                error.message.contains(method) && error.message.contains("524288"),
                "{error}"
            );
            assert_eq!(stats.initialize_count.load(Ordering::SeqCst), 1);
            assert_eq!(
                stats.tools_call_count.load(Ordering::SeqCst),
                usize::from(method == "tools/call")
            );
            server.abort();
        }
    }
}

#[tokio::test]
async fn catalog_budget_is_shared_across_pages_and_a_failed_load_can_retry() {
    let attempt = Arc::new(AtomicUsize::new(0));
    let (url, stats, server) =
        spawn_mock_with(MockWireMode::Json, "budget", 1, move |req, response| {
            if req["method"] == "tools/list" {
                let page = attempt.fetch_add(1, Ordering::SeqCst);
                if page < 2 {
                    response["result"]["_meta"] = json!({"padding":"x".repeat(4 * 1024 * 1024)});
                    if page == 0 {
                        response["result"]["nextCursor"] = json!("next");
                    }
                }
            }
        })
        .await;
    let hub = hub_for(&[("budget", &url)]);
    let large = hub.search_tools(None, None).await.unwrap();
    assert!(!large.catalog_complete);
    assert!(large.server_errors["budget"].contains("byte limit"));
    assert_eq!(stats.tools_list_count.load(Ordering::SeqCst), 2);
    let valid = hub.search_tools(None, None).await.unwrap();
    assert!(valid.catalog_complete && valid.server_errors.is_empty());
    assert_eq!(valid.catalog_tools_seen, 1);
    assert_eq!(stats.tools_list_count.load(Ordering::SeqCst), 3);
    server.abort();
}

#[tokio::test]
async fn discovery_follows_opaque_cursors_and_stops_on_a_repeated_cursor() {
    for repeat in [false, true] {
        let (url, stats, server) =
            spawn_mock_with(MockWireMode::Json, "paged", 1, move |req, response| {
                if req["method"] != "tools/list" {
                    return;
                }
                let result = &mut response["result"];
                let cursor = "opaque +/= page 2";
                if req.pointer("/params/cursor").and_then(Value::as_str) == Some(cursor) {
                    result["tools"][0]["name"] = json!("second_page");
                    if !repeat {
                        return;
                    }
                }
                result["nextCursor"] = json!(cursor);
            })
            .await;
        let hub = hub_for(&[("paged", &url)]);
        let output = hub.search_tools(None, None).await.unwrap();
        assert_eq!(stats.tools_list_count.load(Ordering::SeqCst), 2);
        assert_eq!(output.catalog_complete, !repeat);
        assert!(output.tools.iter().any(|tool| tool.name == "web_search"));
        if !repeat {
            assert_eq!(output.catalog_tools_seen, 2);
            assert!(output.tools.iter().any(|tool| tool.name == "second_page"));
        }
        server.abort();
    }
}

#[tokio::test]
async fn seven_tools_and_four_misses_share_one_catalog_and_keep_exact_names() {
    let (url, stats, server) = spawn_mock_mcp_server(MockWireMode::Json, "fixture", 7).await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(
        home.path().join("mcp.json"),
        json!({"mcpServers":{"docs":{"type":"streamable-http","url":url}}}).to_string(),
    )
    .unwrap();
    let hub = McpHttpHub::from_kepik_home(home.path()).unwrap();
    let journal = Arc::new(Mutex::new(Journal::new(home.path(), "catalog").unwrap()));
    let host = RuntimeToolHost::new(journal, workspace.path(), "catalog")
        .unwrap()
        .with_read_only_tools()
        .with_mcp_hub(hub);
    let mut names = Vec::new();
    for i in 0..5 {
        let arguments = if i == 0 {
            json!({})
        } else {
            json!({"query":format!("missing{i}")})
        };
        let result = host
            .execute(&search_call(&format!("discovery-{i}"), arguments))
            .await;
        assert_eq!(result.status, ToolStatus::Succeeded);
        assert_eq!(result.meta["catalog_complete"], true);
        let wire: Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(wire["catalog_tools_seen"], 7);
        assert_eq!(wire["omitted_tool_names"], 0);
        if i == 0 {
            for tool in wire["tools"].as_array().unwrap() {
                assert!(tool["inputSchema"].is_object());
                names.push(tool["name"].clone());
            }
            assert_eq!(names.len(), 7);
            assert!(wire.get("other_tool_names").is_none());
        } else {
            assert_eq!(wire["total_matched"], 0);
            assert_eq!(wire["other_tool_names"]["docs"], json!(names));
            assert!(!result.text.contains("inputSchema"));
        }
    }
    assert_eq!(stats.tools_list_count.load(Ordering::SeqCst), 1);
    assert_eq!(stats.tools_call_count.load(Ordering::SeqCst), 0);
    server.abort();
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
    // A genuine correlated RPC error object is a responded outcome.
    assert_eq!(call_rpc_err.meta["remote_dispatch"], "responded");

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
    assert!(
        call_is_err.text.contains("[kepik: this call failed"),
        "failed MCP calls must carry a corrective hint: {}",
        call_is_err.text
    );

    // A bare upstream error code must not read as content: the hint names
    // the failed target from the call arguments.
    let call_404 = host
        .execute(&ToolCall {
            id: "c-404".into(),
            name: "mcp_call".into(),
            arguments: json!({
                "server": "rpi-json",
                "tool": "read_page_404",
                "arguments": {"url": "https://example.invalid/SpookyHash.cs"}
            }),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(call_404.status, ToolStatus::Failed);
    assert!(call_404.text.contains("http_404"), "{}", call_404.text);
    assert!(
        call_404
            .text
            .contains("Failed target: https://example.invalid/SpookyHash.cs"),
        "the failed URL must be echoed: {}",
        call_404.text
    );
    assert!(
        call_404
            .text
            .contains("verify the exact URL/path via search"),
        "{}",
        call_404.text
    );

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
        .execute(&search_call("c-offline-search", json!({})))
        .await;
    assert_eq!(search.status, ToolStatus::Failed);
    assert_eq!(search.error_kind, Some(ToolErrorKind::Network));
    assert_eq!(search.meta["returned"], 0);
    assert_eq!(search.meta["catalog_complete"], false);
    assert!(
        search.meta["server_errors"]["offline-pi"]
            .as_str()
            .is_some_and(|s| s.contains("initialize failed")),
        "expected clean server error: {}",
        search.meta
    );
    // Total discovery failure is still the intrinsic listing path, and
    // carries no dispatch state (reserved for real tools/call).
    assert_eq!(search.meta["remote_read_only"], true);
    assert!(search.meta.get("remote_dispatch").is_none());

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
    // Initialization never reached tools/call: typed not_sent, unqualified.
    assert_eq!(call.meta["remote_read_only"], false);
    assert_eq!(call.meta["remote_dispatch"], "not_sent");
}

#[tokio::test]
async fn partial_discovery_keeps_healthy_results_and_distinguishes_empty_catalogs_from_outages() {
    let (broken, _, failed_server) =
        spawn_mock_with(MockWireMode::Json, "broken", 1, |req, response| {
            if req["method"] == "tools/list" {
                *response = json!({
                    "jsonrpc": "2.0", "id": req["id"],
                    "error": { "code": -32000, "message": "catalog unavailable" }
                });
            }
        })
        .await;
    for tool_count in [2, 0] {
        let (healthy, stats, server) =
            spawn_mock_mcp_server(MockWireMode::Sse, "healthy", tool_count).await;
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(home.path(), "partial").unwrap()));
        let hub = hub_for(&[("broken", &broken), ("healthy", &healthy)]);
        let host = RuntimeToolHost::new(journal, workspace.path(), "partial")
            .unwrap()
            .with_read_only_tools()
            .with_mcp_hub(Arc::new(hub));

        let partial = host.execute(&search_call("all", json!({}))).await;
        assert_eq!(partial.status, ToolStatus::Succeeded, "{}", partial.text);
        assert_eq!(partial.error_kind, None);
        assert_eq!(partial.meta["returned"], tool_count);
        assert_eq!(partial.meta["catalog_complete"], false);
        assert_eq!(partial.meta["server_errors"].as_object().unwrap().len(), 1);
        assert!(partial.meta["server_errors"]["broken"].is_string());
        let wire: Value = serde_json::from_str(&partial.text).unwrap();
        assert_eq!(wire["tools"].as_array().unwrap().len(), tool_count);
        if tool_count > 0 {
            assert!(wire["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["server"] == "healthy" && tool["name"] == "web_search"));
        }

        let failed = host
            .execute(&search_call("only-broken", json!({"server":"broken"})))
            .await;
        assert_eq!(failed.status, ToolStatus::Failed);
        assert_eq!(failed.error_kind, Some(ToolErrorKind::Network));
        assert!(failed.meta["server_errors"]["broken"].is_string());
        assert_eq!(stats.tools_list_count.load(Ordering::SeqCst), 1);
        server.abort();
    }
    failed_server.abort();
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

/// Vertical: a real mock MCP server's `tools/list` annotations flow through
/// the real hub catalog and the real runtime host into the
/// `remote_read_only` meta the engine abort rule consumes. Qualification is
/// passive: a cold catalog qualifies nothing and triggers no discovery.
#[tokio::test]
async fn runtime_qualifies_only_hinted_tools_from_the_real_catalog() {
    let (url, stats, server) = spawn_mock_with(MockWireMode::Json, "hinted", 2, |req, response| {
        if req["method"] == "tools/call"
            && req["params"]["arguments"]["url"]
                .as_str()
                .is_some_and(|url| url.contains("wrong-id"))
        {
            response["id"] = json!(9999);
        }
        if req["method"] == "tools/call" {
            let url = req["params"]["arguments"]["url"]
                .as_str()
                .unwrap_or_default();
            if url.contains("no-result") {
                if let Some(object) = response.as_object_mut() {
                    object.remove("result");
                    object.remove("error");
                }
            } else if url.contains("null-result") {
                response["result"] = Value::Null;
            } else if url.contains("string-iserror") {
                response["result"] = json!({"isError": "true", "content": []});
            }
        }
        if req["method"] == "tools/list" {
            let tools = response["result"]["tools"].as_array_mut().unwrap();
            tools.push(json!({
                "name": "read_page_404",
                "description": "Fetch a page by URL",
                "inputSchema": {
                    "type": "object",
                    "properties": { "url": { "type": "string" } }
                },
                "annotations": { "readOnlyHint": true }
            }));
            tools.push(json!({
                "name": "tool_is_error",
                "description": "Always-failing unqualified tool",
                "inputSchema": { "type": "object", "properties": {} },
                "annotations": { "readOnlyHint": false }
            }));
        }
    })
    .await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let hub = Arc::new(hub_for(&[("docs", &url)]));
    let journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "hinted-session").unwrap(),
    ));
    let host = RuntimeToolHost::new(journal, workspace.path(), "hinted-session")
        .unwrap()
        .with_read_only_tools()
        .with_mcp_hub(hub);

    let call = |id: &str, tool: &str| ToolCall {
        id: id.into(),
        name: "mcp_call".into(),
        arguments: json!({
            "server": "docs",
            "tool": tool,
            "arguments": {"url": "https://example.invalid/SpookyHash.cs"}
        }),
        error: None,
        args_repaired: false,
        provider_id: None,
        provider_index: 0,
    };

    // Cold catalog: nothing qualifies, and no discovery is triggered.
    let cold = host.execute(&call("c-cold", "read_page_404")).await;
    assert_eq!(cold.status, ToolStatus::Failed);
    assert_eq!(cold.meta["remote_read_only"], false);
    assert_eq!(stats.tools_list_count.load(Ordering::SeqCst), 0);

    // Discovery populates the catalog; the hinted tool is qualified after.
    let search = host
        .execute(&search_call(
            "c-search",
            json!({"query": "read_page", "server": "docs"}),
        ))
        .await;
    assert_eq!(search.status, ToolStatus::Succeeded, "{}", search.text);
    assert!(
        search.text.contains("\"read_only_hint\":true"),
        "{}",
        search.text
    );
    assert_eq!(stats.tools_list_count.load(Ordering::SeqCst), 1);

    let warm = host.execute(&call("c-warm", "read_page_404")).await;
    assert_eq!(warm.status, ToolStatus::Failed);
    assert_eq!(warm.meta["remote_read_only"], true);
    assert_eq!(warm.meta["remote_dispatch"], "responded");

    // Replaying the identical call returns the historical receipt without
    // its qualification: history is not current authority.
    let replay = host.execute(&call("c-warm", "read_page_404")).await;
    assert_eq!(replay.status, ToolStatus::Failed);
    assert_eq!(replay.meta["idempotent_replay"], true);
    assert_eq!(replay.meta["remote_read_only"], false);

    let unqualified = host.execute(&call("c-unqualified", "tool_is_error")).await;
    assert_eq!(unqualified.status, ToolStatus::Failed);
    assert_eq!(unqualified.meta["remote_read_only"], false);
    assert_eq!(unqualified.meta["remote_dispatch"], "responded");

    // An uncorrelated response (wrong JSON-RPC id) is unknown, never
    // responded — even for a hinted read-only tool.
    let wrong_id = host
        .execute(&ToolCall {
            id: "c-wrong-id".into(),
            name: "mcp_call".into(),
            arguments: json!({
                "server": "docs",
                "tool": "read_page_404",
                "arguments": {"url": "https://example.invalid/wrong-id/SpookyHash.cs"}
            }),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        })
        .await;
    assert_eq!(wrong_id.status, ToolStatus::Failed);
    // Catalog qualification still holds; the unknown dispatch alone is
    // what keeps the engine exception closed for this result.
    assert_eq!(wrong_id.meta["remote_read_only"], true);
    assert_eq!(wrong_id.meta["remote_dispatch"], "unknown");

    // Structurally invalid envelopes/results are unknown, never success
    // and never responded — even with the correct JSON-RPC id.
    for marker in ["no-result", "null-result", "string-iserror"] {
        let invalid = host
            .execute(&ToolCall {
                id: format!("c-{marker}"),
                name: "mcp_call".into(),
                arguments: json!({
                    "server": "docs",
                    "tool": "read_page_404",
                    "arguments": {"url": format!("https://example.invalid/{marker}/SpookyHash.cs")}
                }),
                error: None,
                args_repaired: false,
                provider_id: None,
                provider_index: 0,
            })
            .await;
        assert_eq!(
            invalid.status,
            ToolStatus::Failed,
            "{marker}: {}",
            invalid.text
        );
        assert_eq!(invalid.meta["remote_dispatch"], "unknown", "{marker}");
        assert_eq!(invalid.meta["remote_read_only"], true, "{marker}");
    }

    // Durable replay: a fresh host over the same journal recovers the
    // receipt without contacting the server, strips the qualification,
    // and marks the copy recovered.
    let calls_before = stats.tools_call_count.load(Ordering::SeqCst);
    let recovered_journal = Arc::new(Mutex::new(
        Journal::open_existing(home.path(), "hinted-session").unwrap(),
    ));
    let host2 = RuntimeToolHost::new(recovered_journal, workspace.path(), "hinted-session")
        .unwrap()
        .with_read_only_tools()
        .with_mcp_hub(Arc::new(hub_for(&[("docs", &url)])));
    let durable = host2.execute(&call("c-warm", "read_page_404")).await;
    assert_eq!(durable.status, ToolStatus::Failed, "{}", durable.text);
    assert_eq!(durable.meta["recovered"], true);
    assert_eq!(durable.meta["remote_read_only"], false);
    assert_eq!(stats.tools_call_count.load(Ordering::SeqCst), calls_before);
    // The durable historical receipt itself is untouched by the replay.
    let history = Journal::open_existing(home.path(), "hinted-session")
        .unwrap()
        .read_all()
        .unwrap();
    let historical = history
        .iter()
        .find(|e| e.kind() == Some("tool_result") && e.get("call_id") == Some(&json!("c-warm")))
        .expect("historical tool_result for c-warm");
    assert_eq!(
        historical.get("meta").unwrap()["remote_read_only"],
        json!(true)
    );

    server.abort();
}

/// The transport itself must build the right dispatch variants: invalid
/// envelopes (missing result, null result, non-boolean isError, an
/// interleaved server request with the same id) are Unknown over SSE,
/// while a genuine correlated RPC error object is Responded.
#[tokio::test]
async fn transport_classifies_invalid_envelopes_unknown_and_rpc_errors_responded() {
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Sse, "classify", 1, |req, response| {
            if req["method"] != "tools/call" {
                return;
            }
            match req["params"]["name"].as_str() {
                Some("no_result_tool") => {
                    if let Some(object) = response.as_object_mut() {
                        object.remove("result");
                        object.remove("error");
                    }
                }
                Some("null_result_tool") => {
                    response["result"] = Value::Null;
                }
                Some("string_iserror_tool") => {
                    response["result"] = json!({"isError": "true", "content": []});
                }
                Some("interleaved_request_tool") => {
                    *response = json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "method": "ping",
                        "params": {}
                    });
                }
                Some("no_content_tool") => {
                    response["result"] = json!({});
                }
                Some("bad_content_tool") => {
                    response["result"] = json!({"content": 42});
                }
                Some("bad_block_tool") => {
                    response["result"] = json!({"content": [{"type": "text"}]});
                }
                Some("interleaved_then_valid_tool") => {
                    response["_extra_sse"] = json!([json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "method": "ping",
                        "params": {}
                    })
                    .to_string()]);
                }
                _ => {}
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);

    for tool in [
        "no_result_tool",
        "null_result_tool",
        "string_iserror_tool",
        "interleaved_request_tool",
        "no_content_tool",
        "bad_content_tool",
        "bad_block_tool",
    ] {
        let error = hub
            .call_tool("docs", tool, json!({}))
            .await
            .expect_err("invalid envelope must fail");
        assert_eq!(error.dispatch, RemoteDispatch::Unknown, "{tool}: {error}");
    }

    let rpc_error = hub
        .call_tool("docs", "rpc_error_tool", json!({}))
        .await
        .expect_err("rpc error tool must fail");
    assert_eq!(rpc_error.dispatch, RemoteDispatch::Responded);
    assert!(rpc_error
        .message
        .contains("invalid parameters from mock server"));

    let ok = hub
        .call_tool("docs", "web_search", json!({"query": "hello"}))
        .await
        .unwrap();
    assert_eq!(ok.dispatch, RemoteDispatch::Responded);
    assert!(!ok.is_error);

    // A server request interleaved before the real correlated response
    // does not stop the search: the valid response still wins.
    let interleaved_ok = hub
        .call_tool("docs", "interleaved_then_valid_tool", json!({}))
        .await
        .unwrap();
    assert_eq!(interleaved_ok.dispatch, RemoteDispatch::Responded);

    server.abort();
}

/// Regression: a `tools/list_changed` notification inside the initialize
/// stream must not deadlock (the transport reports it lock-free; the
/// handshake applies the invalidation under its own held lock).
#[tokio::test]
async fn initialize_list_changed_notification_does_not_deadlock() {
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Sse, "init-notify", 1, |req, response| {
            if req["method"] == "initialize" {
                response["_extra_sse"] = json!([
                    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
                        .to_string()
                ]);
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    let called = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        hub.call_tool("docs", "web_search", json!({"query": "hello"})),
    )
    .await
    .expect("initialize with list_changed notification deadlocked");
    let ok = called.unwrap();
    assert_eq!(ok.dispatch, RemoteDispatch::Responded);
    server.abort();
}

/// A multiline `tools/list_changed` notification (data split across SSE
/// lines) invalidates the cached catalog after the call returns.
#[tokio::test]
async fn sse_multiline_list_changed_invalidates_catalog() {
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Sse, "multiline-notify", 1, |req, response| {
            if req["method"] == "tools/list" {
                let tools = response["result"]["tools"].as_array_mut().unwrap();
                tools.push(json!({
                    "name": "read_page_404",
                    "description": "Fetch a page by URL",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "url": { "type": "string" } }
                    },
                    "annotations": { "readOnlyHint": true }
                }));
            }
            if req["method"] == "tools/call" {
                // One logical SSE event split across two data: lines.
                response["_extra_sse"] = json!([
                    "{\"jsonrpc\":\"2.0\",\ndata: \"method\":\"notifications/tools/list_changed\"}"
                ]);
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    hub.search_tools(Some("read_page"), Some("docs"))
        .await
        .unwrap();
    let snapshot = hub.read_only_snapshot("docs", "read_page_404").await;
    assert!(snapshot.qualified());

    let called = hub
        .call_tool(
            "docs",
            "read_page_404",
            json!({"url": "https://example.invalid/SpookyHash.cs"}),
        )
        .await
        .unwrap();
    assert!(called.is_error);
    assert_eq!(called.dispatch, RemoteDispatch::Responded);
    assert!(!hub.tool_read_only("docs", "read_page_404").await);
    assert!(!snapshot.still_qualifies(&hub, "docs").await);
    server.abort();
}

/// A list_changed notification survives a following invalid response:
/// the catalog is still invalidated even though the call fails Unknown.
#[tokio::test]
async fn sse_list_changed_survives_invalid_response() {
    let (url, _stats, server) = spawn_mock_with(
        MockWireMode::Sse,
        "notify-then-invalid",
        1,
        |req, response| {
            if req["method"] == "tools/list" {
                let tools = response["result"]["tools"].as_array_mut().unwrap();
                tools.push(json!({
                    "name": "read_page_404",
                    "description": "Fetch a page by URL",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "url": { "type": "string" } }
                    },
                    "annotations": { "readOnlyHint": true }
                }));
            }
            if req["method"] == "tools/call" {
                response["_extra_sse"] = json!([
                    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
                        .to_string()
                ]);
                if let Some(object) = response.as_object_mut() {
                    object.remove("result");
                    object.remove("error");
                }
            }
        },
    )
    .await;
    let hub = hub_for(&[("docs", &url)]);
    hub.search_tools(Some("read_page"), Some("docs"))
        .await
        .unwrap();
    assert!(hub.tool_read_only("docs", "read_page_404").await);

    let error = hub
        .call_tool(
            "docs",
            "read_page_404",
            json!({"url": "https://example.invalid/SpookyHash.cs"}),
        )
        .await
        .expect_err("invalid envelope must fail");
    assert_eq!(error.dispatch, RemoteDispatch::Unknown);
    assert!(!hub.tool_read_only("docs", "read_page_404").await);
    server.abort();
}

fn hinted_catalog_customize(req: &Value, response: &mut Value) {
    if req["method"] == "tools/list" {
        let tools = response["result"]["tools"].as_array_mut().unwrap();
        tools.push(json!({
            "name": "read_page_404",
            "description": "Fetch a page by URL",
            "inputSchema": {
                "type": "object",
                "properties": { "url": { "type": "string" } }
            },
            "annotations": { "readOnlyHint": true }
        }));
    }
}

/// A list_changed notification arriving AFTER the correlated response in
/// the same stream still invalidates the cached catalog.
#[tokio::test]
async fn sse_notification_after_response_invalidates_catalog() {
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Sse, "notify-after", 1, |req, response| {
            hinted_catalog_customize(req, response);
            if req["method"] == "tools/call" {
                response["_extra_sse_after"] = json!([
                    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
                        .to_string()
                ]);
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    hub.search_tools(Some("read_page"), Some("docs"))
        .await
        .unwrap();
    assert!(hub.tool_read_only("docs", "read_page_404").await);

    let called = hub
        .call_tool(
            "docs",
            "read_page_404",
            json!({"url": "https://example.invalid/SpookyHash.cs"}),
        )
        .await
        .unwrap();
    assert_eq!(called.dispatch, RemoteDispatch::Responded);
    assert!(!hub.tool_read_only("docs", "read_page_404").await);
    server.abort();
}

/// A batched payload carrying the notification before our response (same
/// SSE event) is sighted and invalidates the catalog.
#[tokio::test]
async fn sse_batched_notification_invalidates_catalog() {
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Sse, "batched-notify", 1, |req, response| {
            hinted_catalog_customize(req, response);
            if req["method"] == "tools/call" {
                let original = response.clone();
                *response = json!([
                    {"jsonrpc": "2.0", "method": "notifications/tools/list_changed"},
                    original
                ]);
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    hub.search_tools(Some("read_page"), Some("docs"))
        .await
        .unwrap();
    assert!(hub.tool_read_only("docs", "read_page_404").await);

    let called = hub
        .call_tool(
            "docs",
            "read_page_404",
            json!({"url": "https://example.invalid/SpookyHash.cs"}),
        )
        .await
        .unwrap();
    assert_eq!(called.dispatch, RemoteDispatch::Responded);
    assert!(!hub.tool_read_only("docs", "read_page_404").await);
    server.abort();
}

/// Two concurrent calls whose streams both carry list_changed: both are
/// held at a gate until both have actually arrived (the test waits on
/// the arrival counter, not a duration), then released together — both
/// complete normally, the catalog ends invalidated, and a snapshot taken
/// before them no longer qualifies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_list_changed_calls_invalidate_once_safely() {
    let arrived = Arc::new(AtomicUsize::new(0));
    let counter = arrived.clone();
    let (url, stats, server) = spawn_mock_with(
        MockWireMode::Sse,
        "concurrent-notify",
        1,
        move |req, response| {
            hinted_catalog_customize(req, response);
            if req["method"] == "tools/call" {
                counter.fetch_add(1, Ordering::SeqCst);
                response["_gate_release"] = json!("both-release");
                response["_extra_sse"] = json!([
                    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
                        .to_string()
                ]);
            }
        },
    )
    .await;
    let hub = Arc::new(hub_for(&[("docs", &url)]));
    hub.search_tools(Some("read_page"), Some("docs"))
        .await
        .unwrap();
    let snapshot = hub.read_only_snapshot("docs", "read_page_404").await;
    assert!(snapshot.qualified());

    let call = |hub: Arc<McpHttpHub>| async move {
        hub.call_tool(
            "docs",
            "read_page_404",
            json!({"url": "https://example.invalid/SpookyHash.cs"}),
        )
        .await
    };
    let first = tokio::spawn(call(hub.clone()));
    let second = tokio::spawn(call(hub.clone()));
    // Deterministic rendezvous: release only once both responses are
    // verifiably held at the gate inside the mock.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while arrived.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both concurrent calls never reached the gate");
    mock_gate(&stats, "both-release").open();
    let first = first.await.unwrap().unwrap();
    let second = second.await.unwrap().unwrap();
    assert_eq!(first.dispatch, RemoteDispatch::Responded);
    assert_eq!(second.dispatch, RemoteDispatch::Responded);
    assert!(!hub.tool_read_only("docs", "read_page_404").await);
    assert!(!snapshot.still_qualifies(&hub, "docs").await);
    server.abort();
}

/// A server that sends its session id only during initialize (never on
/// ordinary responses) must keep working: absent header is not rotation.
#[tokio::test]
async fn sid_only_at_initialize_keeps_discovery_and_calls_working() {
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Json, "sid-init-only", 2, |req, response| {
            response["_session_id"] = json!(if req["method"] == "initialize" {
                "sid-only-init"
            } else {
                ""
            });
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    let found = hub.search_tools(None, None).await.unwrap();
    assert!(found.catalog_complete, "{:?}", found.server_errors);
    assert_eq!(found.catalog_tools_seen, 2);
    let ok = hub
        .call_tool("docs", "web_search", json!({"query": "hello"}))
        .await
        .unwrap();
    assert_eq!(ok.dispatch, RemoteDispatch::Responded);
    server.abort();
}

/// Rotation during pagination: the cursor from session A is never sent
/// under session B (pre-send generation check), and the mixed discovery
/// is discarded.
#[tokio::test]
async fn rotation_during_pagination_never_sends_cursor() {
    let cursor_sends = Arc::new(AtomicUsize::new(0));
    let counter = cursor_sends.clone();
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Json, "sid-a", 1, move |req, response| {
            if req["method"] == "tools/list" {
                if req["params"].get("cursor").is_some() {
                    counter.fetch_add(1, Ordering::SeqCst);
                } else {
                    response["_session_id"] = json!("sid-b");
                    response["result"]["nextCursor"] = json!("p2");
                }
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    let found = hub.search_tools(None, None).await.unwrap();
    assert!(!found.catalog_complete, "{found:?}");
    assert_eq!(cursor_sends.load(Ordering::SeqCst), 0);
    server.abort();
}

/// HTTP 400 is never resent; a double 404 retries exactly once.
#[tokio::test]
async fn http_400_never_resends_and_double_404_retries_once() {
    let (url, stats, server) = spawn_mock_with(MockWireMode::Json, "sid-a", 1, |req, response| {
        if req["method"] == "tools/call" {
            let url = req["params"]["arguments"]["url"]
                .as_str()
                .unwrap_or_default();
            if url.contains("status400") {
                response["_http_status"] = json!(400);
            } else if url.contains("status410") {
                response["_http_status"] = json!(410);
            } else if url.contains("status404") {
                response["_http_status"] = json!(404);
            }
        }
    })
    .await;
    let hub = hub_for(&[("docs", &url)]);

    let before = stats.tools_call_count.load(Ordering::SeqCst);
    let err400 = hub
        .call_tool(
            "docs",
            "web_search",
            json!({"url": "https://example.invalid/status400"}),
        )
        .await
        .expect_err("400 must fail");
    assert_eq!(err400.dispatch, RemoteDispatch::Unknown);
    assert_eq!(stats.tools_call_count.load(Ordering::SeqCst) - before, 1);

    let before = stats.tools_call_count.load(Ordering::SeqCst);
    let err404 = hub
        .call_tool(
            "docs",
            "web_search",
            json!({"url": "https://example.invalid/status404"}),
        )
        .await
        .expect_err("double 404 must fail");
    assert_eq!(err404.dispatch, RemoteDispatch::Unknown);
    assert_eq!(stats.tools_call_count.load(Ordering::SeqCst) - before, 2);

    let before = stats.tools_call_count.load(Ordering::SeqCst);
    let err410 = hub
        .call_tool(
            "docs",
            "web_search",
            json!({"url": "https://example.invalid/status410"}),
        )
        .await
        .expect_err("410 must fail without resend");
    assert_eq!(err410.dispatch, RemoteDispatch::Unknown);
    assert_eq!(stats.tools_call_count.load(Ordering::SeqCst) - before, 1);
    server.abort();
}

/// A late first discovery page produced under session A is discarded
/// after a concurrent reset moved the hub to session B; a fresh search
/// afterwards succeeds. Deterministic: the mock signals arrival at a
/// gate and holds the response until the test releases it — no sleeps
/// decide ordering.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn late_first_page_after_concurrent_reset_is_discarded() {
    let delayed_once = Arc::new(AtomicBool::new(false));
    let flag = delayed_once.clone();
    let (url, stats, server) =
        spawn_mock_with(MockWireMode::Json, "sid-a", 1, move |req, response| {
            if req["method"] == "tools/list" && !flag.swap(true, Ordering::SeqCst) {
                response["_gate_arrive"] = json!("page-arrived");
                response["_gate_release"] = json!("page-release");
            }
            if req["method"] == "tools/call" {
                response["_http_status"] = json!(404);
            }
        })
        .await;
    let hub = Arc::new(hub_for(&[("docs", &url)]));
    let searching = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.search_tools(None, None).await })
    };
    // Wait until the server has actually received (and is holding) the
    // first discovery page, then run the concurrent call that expires
    // the session and resets hub state underneath it.
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        mock_gate(&stats, "page-arrived").wait(),
    )
    .await
    .expect("first page never arrived at the gate");
    let _ = hub
        .call_tool("docs", "web_search", json!({"query": "x"}))
        .await;
    mock_gate(&stats, "page-release").open();
    let found = searching.await.unwrap().unwrap();
    assert!(!found.catalog_complete, "{found:?}");

    let fresh = hub.search_tools(None, None).await.unwrap();
    assert!(fresh.catalog_complete, "{fresh:?}");
    assert_eq!(fresh.catalog_tools_seen, 1);
    server.abort();
}

/// First page hits an expired session (404), the transparent retry under
/// the new session succeeds, and its catalog is actually published
/// (attempt generations returned by the rpc layer, not recaptured).
/// The second initialize provably sends no SID (reset dropped sid-a,
/// server assigns sid-b), and a repeat search reuses the published
/// cache without another tools/list.
#[tokio::test]
async fn first_page_404_recovers_and_publishes_under_new_session() {
    let failed_once = Arc::new(AtomicBool::new(false));
    let init_count = Arc::new(AtomicUsize::new(0));
    let current_sid = Arc::new(Mutex::new(String::new()));
    let (url, stats, server) = spawn_mock_with(MockWireMode::Json, "sid-default", 1, {
        let flag = failed_once.clone();
        let inits = init_count.clone();
        let current = current_sid.clone();
        move |req, response| {
            if req["method"] == "initialize" {
                let n = inits.fetch_add(1, Ordering::SeqCst) + 1;
                let sid = if n == 1 { "sid-a" } else { "sid-b" };
                *current.lock().unwrap() = sid.to_owned();
                response["_session_id"] = json!(sid);
            } else if req["method"] == "tools/list" {
                let sid = current.lock().unwrap().clone();
                if !sid.is_empty() {
                    response["_session_id"] = json!(sid);
                }
                if !flag.swap(true, Ordering::SeqCst) {
                    response["_http_status"] = json!(404);
                }
            }
        }
    })
    .await;
    let hub = hub_for(&[("docs", &url)]);
    let found = hub.search_tools(None, None).await.unwrap();
    assert!(found.catalog_complete, "{found:?}");
    assert_eq!(found.catalog_tools_seen, 1);
    assert_eq!(
        stats.initialize_sids.lock().unwrap().clone(),
        vec![None, None]
    );
    // Exactly two tools/list requests happened (expired attempt + retry
    // under sid-b), and the retry really presented sid-b on the wire.
    let lists_after_recovery = stats.tools_list_count.load(Ordering::SeqCst);
    assert_eq!(lists_after_recovery, 2);
    let seen_sids = stats.seen_session_ids.lock().unwrap().clone();
    assert_eq!(
        seen_sids.first().and_then(|sid| sid.as_deref()),
        Some("sid-a")
    );
    assert!(seen_sids.iter().any(|sid| sid.as_deref() == Some("sid-b")));
    // The discoveries themselves presented a then b, in that order.
    assert_eq!(
        stats.list_sids.lock().unwrap().clone(),
        vec![Some("sid-a".to_owned()), Some("sid-b".to_owned())]
    );
    let again = hub.search_tools(None, None).await.unwrap();
    assert!(again.catalog_complete, "{again:?}");
    assert_eq!(
        stats.tools_list_count.load(Ordering::SeqCst),
        lists_after_recovery
    );
    server.abort();
}

/// A 404 on notifications/initialized (session expired right after the
/// handshake) resets and re-initializes once without a SID; a second
/// expiry in the same handshake fails the call without ever sending the
/// business method, and leaves no initialized dead session behind.
#[tokio::test]
async fn initialize_notification_double_404_fails_without_business_call() {
    let (url, stats, server) = spawn_mock_with(MockWireMode::Json, "sid-a", 1, |req, response| {
        if req["method"] == "notifications/initialized" {
            response["_http_status"] = json!(404);
        }
    })
    .await;
    let hub = hub_for(&[("docs", &url)]);
    let error = hub
        .call_tool("docs", "web_search", json!({"query": "hello"}))
        .await
        .expect_err("double expiry during handshake must fail");
    assert_eq!(error.dispatch, RemoteDispatch::NotSent);
    assert_eq!(stats.initialize_count.load(Ordering::SeqCst), 2);
    assert_eq!(stats.tools_call_count.load(Ordering::SeqCst), 0);
    assert_eq!(
        stats.initialize_sids.lock().unwrap().clone(),
        vec![None, None]
    );
    server.abort();
}

/// An SSE HTTP-error body carrying a list_changed notification still
/// invalidates the catalog (dispatch stays Unknown via Http).
#[tokio::test]
async fn sse_http_error_body_invalidates_catalog() {
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Sse, "sse-http-error", 1, |req, response| {
            hinted_catalog_customize(req, response);
            if req["method"] == "tools/call" {
                response["_http_status"] = json!(500);
                response["_extra_sse"] = json!([
                    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
                        .to_string()
                ]);
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    hub.search_tools(Some("read_page"), Some("docs"))
        .await
        .unwrap();
    assert!(hub.tool_read_only("docs", "read_page_404").await);

    let error = hub
        .call_tool(
            "docs",
            "read_page_404",
            json!({"url": "https://example.invalid/SpookyHash.cs"}),
        )
        .await
        .expect_err("HTTP 500 must fail");
    assert_eq!(error.dispatch, RemoteDispatch::Unknown);
    assert!(!hub.tool_read_only("docs", "read_page_404").await);
    server.abort();
}

/// An SSE body that cannot be fully read (oversized here) after a
/// complete list_changed notification still invalidates the catalog:
/// the sighting is posed before the read failure returns.
#[tokio::test]
async fn oversize_sse_after_notification_invalidates_catalog() {
    let (url, _stats, server) =
        spawn_mock_with(MockWireMode::Sse, "oversize-notify", 1, |req, response| {
            hinted_catalog_customize(req, response);
            if req["method"] == "tools/call" {
                response["_extra_sse"] = json!([
                    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
                        .to_string()
                ]);
                response["result"]["content"][0]["text"] = Value::String("x".repeat(600 * 1024));
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    hub.search_tools(Some("read_page"), Some("docs"))
        .await
        .unwrap();
    assert!(hub.tool_read_only("docs", "read_page_404").await);

    let error = hub
        .call_tool(
            "docs",
            "read_page_404",
            json!({"url": "https://example.invalid/SpookyHash.cs"}),
        )
        .await
        .expect_err("oversized SSE body must fail");
    assert_eq!(error.dispatch, RemoteDispatch::Unknown);
    assert!(!hub.tool_read_only("docs", "read_page_404").await);
    server.abort();
}

/// A configured `Mcp-Session-Id` header is reserved to the session
/// manager: it is never sent (the initialize goes out sessionless, and
/// calls carry only the server-issued SID).
#[tokio::test]
async fn configured_session_header_is_never_sent() {
    let (url, stats, server) = spawn_mock_mcp_server(MockWireMode::Json, "sid-a", 1).await;
    let hub = McpHttpHub::from_servers(std::collections::BTreeMap::from([(
        "docs".to_owned(),
        McpServerConfig {
            url: Some(url),
            headers: std::collections::BTreeMap::from([(
                "Mcp-Session-Id".to_owned(),
                "configured-sid".to_owned(),
            )]),
            trust_read_only_hints: true,
            ..Default::default()
        },
    )]))
    .unwrap();
    let ok = hub
        .call_tool("docs", "web_search", json!({"query": "hello"}))
        .await
        .unwrap();
    assert_eq!(ok.dispatch, RemoteDispatch::Responded);
    assert_eq!(stats.initialize_sids.lock().unwrap().clone(), vec![None]);
    let seen = stats.seen_session_ids.lock().unwrap().clone();
    assert!(
        seen.iter().all(|sid| sid.as_deref() == Some("sid-a")),
        "{seen:?}"
    );
    server.abort();
}

/// Positive handshake control: first notifications/initialized expires
/// (404), the retry without SID succeeds, and exactly one business call
/// goes through under the new session.
#[tokio::test]
async fn initialize_notification_404_then_ok_reinitializes_without_sid() {
    let failed_once = Arc::new(AtomicBool::new(false));
    let flag = failed_once.clone();
    let (url, stats, server) =
        spawn_mock_with(MockWireMode::Json, "sid-a", 1, move |req, response| {
            if req["method"] == "notifications/initialized" && !flag.swap(true, Ordering::SeqCst) {
                response["_http_status"] = json!(404);
            }
        })
        .await;
    let hub = hub_for(&[("docs", &url)]);
    let ok = hub
        .call_tool("docs", "web_search", json!({"query": "hello"}))
        .await
        .unwrap();
    assert_eq!(ok.dispatch, RemoteDispatch::Responded);
    assert_eq!(stats.initialize_count.load(Ordering::SeqCst), 2);
    assert_eq!(stats.tools_call_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        stats.initialize_sids.lock().unwrap().clone(),
        vec![None, None]
    );
    server.abort();
}
