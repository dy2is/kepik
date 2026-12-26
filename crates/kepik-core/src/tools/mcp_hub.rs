//! Unified MCP hub: Streamable HTTP and sandboxed stdio servers behind one
//! `mcp_search` / `mcp_call` surface.
//!
//! [`McpHub::from_kepik_home`] parses both transports from `<KEPIK_HOME>/mcp.json`.
//! HTTP sessions and stdio children are still lazy: loading the hub starts
//! nothing. A stdio server is spawned on the first search or call that selects
//! it, then its child is kept (and killed on drop) by [`StdioMcpHub`].
//!
//! When only HTTP servers exist, every operation delegates directly to
//! [`McpHttpHub`], so existing behavior and output are byte-compatible.

use super::mcp_http::{
    match_rank, mcp_descriptors, McpCallError, McpCallOutput, McpConfigFile, McpHttpHub,
    McpSearchOutput, McpToolInfo, ReadOnlySnapshot, RemoteDispatch, ValidatedStdioServer,
    MAX_OTHER_NAMES_BYTES, MAX_OTHER_NAMES_PER_SERVER, MAX_SEARCH_RESULTS,
};
use super::mcp_stdio_hub::StdioMcpHub;
use super::sandbox::SandboxConfig;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// The unified hub. At least one transport is configured when it exists.
pub struct McpHub {
    http: Option<Arc<McpHttpHub>>,
    stdio: Option<Arc<StdioMcpHub>>,
}

impl std::fmt::Debug for McpHub {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpHub")
            .field("servers", &self.server_names())
            .finish()
    }
}

impl McpHub {
    /// Load `<kepik_home>/mcp.json` and build a hub for every valid entry.
    ///
    /// `sandbox` gates the stdio transport: `None` keeps the historical
    /// HTTP-only behavior and never launches a configured command. With a
    /// sandbox, stdio entries are validated and held for lazy spawn. A corrupt
    /// or unknown entry is skipped, never fatal.
    pub fn from_kepik_home(
        kepik_home: &Path,
        sandbox: Option<&SandboxConfig>,
    ) -> Option<Arc<Self>> {
        Self::reload_from_kepik_home(None, kepik_home, sandbox)
    }

    /// Load `<kepik_home>/mcp.json` and surgically preserve unchanged HTTP
    /// server entries (live sessions/catalogs) and unchanged stdio server
    /// entries (live children/catalogs) from `previous`.
    pub fn reload_from_kepik_home(
        previous: Option<&Arc<Self>>,
        kepik_home: &Path,
        sandbox: Option<&SandboxConfig>,
    ) -> Option<Arc<Self>> {
        let config = McpConfigFile::load_from_kepik_home(kepik_home)?;
        let valid_http = config.valid_http_servers();
        let http = if valid_http.is_empty() {
            None
        } else {
            McpHttpHub::from_validated_servers_preserving(
                valid_http,
                previous.and_then(|prev| prev.http.as_deref()),
            )
            .ok()
            .map(Arc::new)
        };
        let stdio = sandbox.and_then(|sandbox| {
            let valid = config.valid_stdio_servers();
            (!valid.is_empty()).then(|| {
                Arc::new(StdioMcpHub::from_validated_preserving(
                    valid,
                    sandbox,
                    previous.and_then(|prev| prev.stdio.as_deref()),
                ))
            })
        });
        if http.is_none() && stdio.is_none() {
            return None;
        }
        Some(Arc::new(Self { http, stdio }))
    }

    /// Wrap an existing HTTP hub (used by hosts and tests that already built
    /// one) without changing its behavior.
    pub fn from_http(hub: McpHttpHub) -> Arc<Self> {
        Arc::new(Self {
            http: Some(Arc::new(hub)),
            stdio: None,
        })
    }

    pub fn from_http_arc(hub: Arc<McpHttpHub>) -> Arc<Self> {
        Arc::new(Self {
            http: Some(hub),
            stdio: None,
        })
    }

    pub fn from_stdio(
        servers: BTreeMap<String, ValidatedStdioServer>,
        sandbox: &SandboxConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            http: None,
            stdio: Some(Arc::new(StdioMcpHub::new(servers, sandbox))),
        })
    }

    /// Construct from already-built transports. Empty transports are omitted.
    pub fn from_parts(
        http: Option<Arc<McpHttpHub>>,
        stdio: Option<Arc<StdioMcpHub>>,
    ) -> Option<Arc<Self>> {
        if http.is_none() && stdio.is_none() {
            return None;
        }
        Some(Arc::new(Self { http, stdio }))
    }

    /// Sorted union of configured server names across both transports.
    pub fn server_names(&self) -> Vec<String> {
        let mut names = self.http_server_names();
        names.extend(self.stdio_server_names());
        names.sort();
        names.dedup();
        names
    }

    pub fn http_server_names(&self) -> Vec<String> {
        self.http
            .as_ref()
            .map(|hub| hub.server_names())
            .unwrap_or_default()
    }

    pub fn stdio_server_names(&self) -> Vec<String> {
        self.stdio
            .as_ref()
            .map(|hub| hub.server_names())
            .unwrap_or_default()
    }

    pub fn has_server(&self, name: &str) -> bool {
        let name = name.trim();
        self.http.as_ref().is_some_and(|hub| hub.has_server(name))
            || self.stdio.as_ref().is_some_and(|hub| hub.has_server(name))
    }

    /// Shut down any mounted stdio MCP child processes cleanly.
    pub async fn shutdown(&self) {
        if let Some(stdio) = &self.stdio {
            stdio.shutdown_all().await;
        }
    }

    /// The two compact anti-bloat meta-tool descriptors (`mcp_search`,
    /// `mcp_call`) for the union of configured names.
    pub fn tool_descriptors(&self) -> Vec<super::registry::ToolDescriptor> {
        mcp_descriptors(&self.server_names())
    }

    /// Search both transports. A server filter is routed to the owning
    /// transport; an unfiltered search merges both result sets and applies the
    /// shared result cap.
    pub async fn search(
        &self,
        query: Option<&str>,
        server_filter: Option<&str>,
    ) -> Result<McpSearchOutput, String> {
        let filter = server_filter.map(str::trim).filter(|s| !s.is_empty());
        if let Some(filter) = filter {
            if let Some(http) = self.http.as_ref().filter(|hub| hub.has_server(filter)) {
                return http.search_tools(query, Some(filter)).await;
            }
            if let Some(stdio) = self.stdio.as_ref().filter(|hub| hub.has_server(filter)) {
                return stdio.search(query, Some(filter)).await;
            }
            return Err(format!(
                "unknown MCP server '{filter}'; configured servers: {}",
                self.server_names().join(", ")
            ));
        }
        match (&self.http, &self.stdio) {
            (Some(http), None) => http.search_tools(query, None).await,
            (None, Some(stdio)) => stdio.search(query, None).await,
            (Some(http), Some(stdio)) => {
                let (http_output, stdio_output) =
                    tokio::join!(http.search_tools(query, None), stdio.search(query, None));
                Ok(merge_search_outputs(http_output?, stdio_output?, query))
            }
            (None, None) => Err("no MCP servers are configured".to_owned()),
        }
    }

    /// Invoke one tool on the owning transport.
    pub async fn call(
        &self,
        server: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<McpCallOutput, McpCallError> {
        let server = server.trim();
        if let Some(http) = self.http.as_ref().filter(|hub| hub.has_server(server)) {
            return http.call_tool(server, tool, arguments).await;
        }
        if let Some(stdio) = self.stdio.as_ref().filter(|hub| hub.has_server(server)) {
            return stdio.call(server, tool, arguments).await;
        }
        Err(McpCallError {
            message: format!(
                "unknown MCP server '{server}'; configured servers: {}",
                self.server_names().join(", ")
            ),
            dispatch: RemoteDispatch::NotSent,
        })
    }

    /// Capture the HTTP read-only qualification snapshot. Stdio tools are
    /// never qualified for the batch-abort rule: the stdio config has no
    /// annotation-trust opt-in, so its tools stay possible mutations.
    pub async fn read_only_snapshot(&self, server: &str, tool: &str) -> McpReadOnlySnapshot {
        let snapshot = match self.http.as_ref().filter(|hub| hub.has_server(server)) {
            Some(http) => Some(http.read_only_snapshot(server, tool).await),
            None => None,
        };
        McpReadOnlySnapshot { http: snapshot }
    }

    /// Fresh-peek form of [`McpHub::read_only_snapshot`].
    pub async fn tool_read_only(&self, server: &str, tool: &str) -> bool {
        self.read_only_snapshot(server, tool).await.qualified()
    }
}

/// Unified read-only qualification snapshot. Only an HTTP tool with explicit
/// operator trust can qualify; every stdio tool is unqualified.
pub struct McpReadOnlySnapshot {
    http: Option<ReadOnlySnapshot>,
}

impl McpReadOnlySnapshot {
    pub fn qualified(&self) -> bool {
        self.http.as_ref().is_some_and(ReadOnlySnapshot::qualified)
    }

    /// Revalidate after the call. The HTTP snapshot is bound to the catalog
    /// generation it was taken from; stdio never qualifies.
    pub async fn still_qualifies(&self, hub: &McpHub, server: &str) -> bool {
        match (&self.http, hub.http.as_ref()) {
            (Some(snapshot), Some(http)) => snapshot.still_qualifies(http, server).await,
            _ => false,
        }
    }
}

fn merge_search_outputs(
    http: McpSearchOutput,
    stdio: McpSearchOutput,
    query: Option<&str>,
) -> McpSearchOutput {
    let tokens: Vec<String> = query
        .unwrap_or_default()
        .split_whitespace()
        .map(|token| token.to_ascii_lowercase())
        .filter(|token| !token.is_empty())
        .collect();
    let mut ranked: Vec<(u8, McpToolInfo)> = http
        .tools
        .iter()
        .chain(stdio.tools.iter())
        .map(|tool| {
            // Compacted descriptions can drop the token that originally
            // matched; keep those tools after the exact matches instead of
            // silently losing them from the union.
            (match_rank(tool, &tokens).unwrap_or(u8::MAX), tool.clone())
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    let mut ranked_iter = ranked.into_iter().map(|(_, tool)| tool);
    let tools: Vec<McpToolInfo> = ranked_iter.by_ref().take(MAX_SEARCH_RESULTS).collect();
    let displaced: Vec<McpToolInfo> = ranked_iter.collect();

    let total_matched = http.total_matched.saturating_add(stdio.total_matched);
    let catalog_tools_seen = http
        .catalog_tools_seen
        .saturating_add(stdio.catalog_tools_seen);
    let mut configured_servers = http.configured_servers;
    configured_servers.extend(stdio.configured_servers);
    configured_servers.sort();
    configured_servers.dedup();
    let mut other_tool_names = BTreeMap::<String, Vec<String>>::new();
    let mut other_bytes = 2usize; // JSON object braces
    for tool in &displaced {
        try_push_other_name(
            &mut other_tool_names,
            &mut other_bytes,
            &tools,
            &tool.server,
            &tool.name,
        );
    }
    for (server, names) in http.other_tool_names {
        for name in names {
            try_push_other_name(
                &mut other_tool_names,
                &mut other_bytes,
                &tools,
                &server,
                &name,
            );
        }
    }
    for (server, names) in stdio.other_tool_names {
        for name in names {
            try_push_other_name(
                &mut other_tool_names,
                &mut other_bytes,
                &tools,
                &server,
                &name,
            );
        }
    }
    let mut server_errors = http.server_errors;
    server_errors.extend(stdio.server_errors);
    let other_count = other_tool_names.values().map(Vec::len).sum::<usize>();
    let omitted_tool_names = catalog_tools_seen
        .saturating_sub(tools.len())
        .saturating_sub(other_count);

    McpSearchOutput {
        configured_servers,
        server_filter: None,
        catalog_complete: http.catalog_complete && stdio.catalog_complete,
        catalog_tools_seen,
        total_matched,
        truncated: http.truncated || stdio.truncated || total_matched > MAX_SEARCH_RESULTS,
        tools,
        other_tool_names,
        omitted_tool_names,
        server_errors,
    }
}

fn try_push_other_name(
    hints: &mut BTreeMap<String, Vec<String>>,
    bytes: &mut usize,
    returned: &[McpToolInfo],
    server: &str,
    name: &str,
) {
    let existing = hints.get(server);
    if existing.is_some_and(|values| values.len() >= MAX_OTHER_NAMES_PER_SERVER) {
        return;
    }
    if name.len() > 256
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
        || returned
            .iter()
            .any(|tool| tool.server == server && tool.name == name)
        || existing.is_some_and(|values| values.iter().any(|existing_name| existing_name == name))
    {
        return;
    }
    let key_bytes = if existing.is_none() {
        2 * server.len() + 6
    } else {
        0
    };
    let cost = key_bytes + name.len() + 3;
    if *bytes + cost <= MAX_OTHER_NAMES_BYTES {
        *bytes += cost;
        hints
            .entry(server.to_owned())
            .or_default()
            .push(name.to_owned());
    }
}

/// Accept either a unified hub or a legacy HTTP-only hub at the host boundary,
/// so existing call sites (and tests) keep compiling unchanged.
pub trait IntoMcpHub {
    fn into_mcp_hub(self) -> Option<Arc<McpHub>>;
}

impl IntoMcpHub for Arc<McpHub> {
    fn into_mcp_hub(self) -> Option<Arc<McpHub>> {
        Some(self)
    }
}

impl IntoMcpHub for Option<Arc<McpHub>> {
    fn into_mcp_hub(self) -> Option<Arc<McpHub>> {
        self
    }
}

impl IntoMcpHub for Arc<McpHttpHub> {
    fn into_mcp_hub(self) -> Option<Arc<McpHub>> {
        Some(McpHub::from_http_arc(self))
    }
}

impl IntoMcpHub for Option<Arc<McpHttpHub>> {
    fn into_mcp_hub(self) -> Option<Arc<McpHub>> {
        self.map(McpHub::from_http_arc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::mcp_stdio_hub::test_support;
    use serde_json::json;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Minimal Streamable HTTP MCP server: initialize, tools/list, tools/call.
    async fn spawn_http_mock() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock HTTP server");
        let address = listener.local_addr().expect("mock address");
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buffer = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    while let Ok(read) = stream.read(&mut buffer).await {
                        if read == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buffer[..read]);
                        if header_end.is_none() {
                            if let Some(position) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(position + 4);
                                let head = String::from_utf8_lossy(&raw[..position]);
                                for line in head.lines().skip(1) {
                                    if let Some((key, value)) = line.split_once(':') {
                                        if key.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = value.trim().parse().unwrap_or(0);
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
                    let Some(end) = header_end else { return };
                    let body = &raw[end..raw.len().min(end + content_len)];
                    let request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
                    if method == "notifications/initialized" {
                        let response = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(response.as_bytes()).await;
                        return;
                    }
                    let id = request.get("id").cloned();
                    let payload = match method {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": {"tools": {}},
                                "serverInfo": {"name": "mock-http", "version": "1.0"}
                            }
                        }),
                        "tools/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "web_search",
                                    "description": "Search the web",
                                    "inputSchema": {
                                        "type": "object",
                                        "properties": {"query": {"type": "string"}},
                                        "required": ["query"]
                                    }
                                }]
                            }
                        }),
                        "tools/call" => {
                            let query = request
                                .pointer("/params/arguments/query")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{"type": "text", "text": format!("results:{query}")}],
                                    "isError": false
                                }
                            })
                        }
                        _ => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32601, "message": "method not found"}
                        }),
                    };
                    let body = serde_json::to_string(&payload).unwrap();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        (format!("http://{address}/mcp"), handle)
    }

    #[test]
    fn stdio_entries_are_not_loaded_without_a_sandbox() {
        let home = tempdir().unwrap();
        std::fs::write(
            home.path().join("mcp.json"),
            json!({"mcpServers": {"local": {"type": "stdio", "command": "uvx"}}}).to_string(),
        )
        .unwrap();
        assert!(McpHub::from_kepik_home(home.path(), None).is_none());
    }

    #[tokio::test]
    async fn unified_hub_exposes_both_transports_through_one_surface() {
        let Some(mock) = test_support::mock() else {
            return;
        };
        test_support::write_config(&mock, false);
        let (url, http_server) = spawn_http_mock().await;
        let path = mock.home.path().join("mcp.json");
        let mut config: Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).expect("config json");
        config["mcpServers"]["docs"] = json!({"type": "streamable-http", "url": url});
        std::fs::write(&path, serde_json::to_string(&config).unwrap()).unwrap();

        let hub = McpHub::from_kepik_home(mock.home.path(), Some(&mock.sandbox)).expect("hub");
        assert_eq!(hub.server_names(), vec!["docs", "local"]);
        assert_eq!(hub.http_server_names(), vec!["docs"]);
        assert_eq!(hub.stdio_server_names(), vec!["local"]);
        assert!(hub.has_server("docs"));
        assert!(hub.has_server("local"));
        assert!(!hub.has_server("missing"));

        let descriptors = hub.tool_descriptors();
        assert_eq!(descriptors.len(), 2);
        assert_eq!(descriptors[0].name, "mcp_search");
        assert!(descriptors[0].description.contains("docs"));
        assert!(descriptors[0].description.contains("local"));

        // One mcp_search reaches both transports.
        let http_found = hub
            .search(Some("web_search"), None)
            .await
            .expect("http search");
        assert!(http_found
            .tools
            .iter()
            .any(|tool| tool.server == "docs" && tool.name == "web_search"));
        let stdio_found = hub.search(Some("echo"), None).await.expect("stdio search");
        assert!(stdio_found
            .tools
            .iter()
            .any(|tool| tool.server == "local" && tool.name == "echo"));

        // A server filter is routed to exactly one transport.
        let only_docs = hub.search(None, Some("docs")).await.expect("filter");
        assert_eq!(only_docs.configured_servers, vec!["docs"]);
        assert!(only_docs.tools.iter().all(|tool| tool.server == "docs"));
        let unknown = hub.search(None, Some("missing")).await.unwrap_err();
        assert!(unknown.contains("unknown MCP server"), "{unknown}");

        // One mcp_call reaches either transport.
        let http_call = hub
            .call("docs", "web_search", json!({"query": "kepik"}))
            .await
            .expect("http call");
        assert!(
            http_call.text.contains("results:kepik"),
            "{}",
            http_call.text
        );
        let stdio_call = hub
            .call("local", "echo", json!({"message": "hi"}))
            .await
            .expect("stdio call");
        assert!(stdio_call.text.contains("hi"), "{}", stdio_call.text);

        drop(hub);
        http_server.abort();
    }

    #[tokio::test]
    async fn runtime_host_serves_one_mcp_search_and_call_pair_for_both_transports() {
        use crate::provider::ToolCall;
        use crate::tools::model::ToolStatus;
        use crate::tools::runtime::ToolHost;
        use crate::Journal;
        use std::sync::Mutex;

        let Some(mock) = test_support::mock() else {
            return;
        };
        test_support::write_config(&mock, false);
        let (url, http_server) = spawn_http_mock().await;
        let path = mock.home.path().join("mcp.json");
        let mut config: Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).expect("config json");
        config["mcpServers"]["docs"] = json!({"type": "streamable-http", "url": url});
        std::fs::write(&path, serde_json::to_string(&config).unwrap()).unwrap();

        let hub = McpHub::from_kepik_home(mock.home.path(), Some(&mock.sandbox)).expect("hub");
        let journal = Arc::new(Mutex::new(
            Journal::new(mock.home.path(), "mcp-unified").expect("journal"),
        ));
        let workspace = tempdir().unwrap();
        let host =
            crate::tools::runtime::RuntimeToolHost::new(journal, workspace.path(), "mcp-unified")
                .expect("host")
                .with_read_only_tools()
                .with_mcp_hub(hub);
        let names: Vec<String> = host
            .extra_descriptors()
            .into_iter()
            .map(|descriptor| descriptor.name)
            .collect();
        assert_eq!(names, vec!["mcp_search", "mcp_call"]);

        let search = host
            .execute(&ToolCall {
                id: "search-both".into(),
                name: "mcp_search".into(),
                arguments: json!({"query": "echo"}),
                error: None,
                args_repaired: false,
                provider_id: None,
                provider_index: 0,
            })
            .await;
        assert_eq!(search.status, ToolStatus::Succeeded, "{}", search.text);
        assert!(search.text.contains("local"), "{}", search.text);
        assert!(search.text.contains("echo"), "{}", search.text);

        let call = host
            .execute(&ToolCall {
                id: "call-stdio".into(),
                name: "mcp_call".into(),
                arguments: json!({"server": "local", "tool": "echo", "arguments": {"message": "hi"}}),
                error: None,
                args_repaired: false,
                provider_id: None,
                provider_index: 0,
            })
            .await;
        assert_eq!(call.status, ToolStatus::Succeeded, "{}", call.text);
        assert!(call.text.contains("hi"), "{}", call.text);
        assert_eq!(call.meta["server"], json!("local"));
        assert_eq!(call.meta["remote_dispatch"], json!("responded"));

        http_server.abort();
    }

    async fn spawn_counting_http_mock(
        tool_name: &'static str,
        list_delay: std::time::Duration,
    ) -> (
        String,
        Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind counting mock HTTP server");
        let address = listener.local_addr().expect("counting mock address");
        let list_count = Arc::new(AtomicUsize::new(0));
        let counter = list_count.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buffer = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    while let Ok(read) = stream.read(&mut buffer).await {
                        if read == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buffer[..read]);
                        if header_end.is_none() {
                            if let Some(position) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(position + 4);
                                let head = String::from_utf8_lossy(&raw[..position]);
                                for line in head.lines().skip(1) {
                                    if let Some((key, value)) = line.split_once(':') {
                                        if key.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = value.trim().parse().unwrap_or(0);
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
                    let Some(end) = header_end else { return };
                    let body = &raw[end..raw.len().min(end + content_len)];
                    let request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
                    if method == "notifications/initialized" {
                        let response = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(response.as_bytes()).await;
                        return;
                    }
                    let id = request.get("id").cloned();
                    let payload = match method {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": {"tools": {}},
                                "serverInfo": {"name": "counting-mock", "version": "1.0"}
                            }
                        }),
                        "tools/list" => {
                            counter.fetch_add(1, Ordering::SeqCst);
                            if !list_delay.is_zero() {
                                tokio::time::sleep(list_delay).await;
                            }
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "tools": [{
                                        "name": tool_name,
                                        "description": "Counting mock tool",
                                        "inputSchema": {"type": "object", "properties": {}}
                                    }]
                                }
                            })
                        }
                        _ => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32601, "message": "method not found"}
                        }),
                    };
                    let body = serde_json::to_string(&payload).unwrap();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        (format!("http://{address}/mcp"), list_count, handle)
    }

    #[test]
    fn merge_search_outputs_moves_displaced_tools_into_other_tool_names() {
        let make_tools = |server: &str, count: usize| -> Vec<McpToolInfo> {
            (0..count)
                .map(|idx| McpToolInfo {
                    server: server.to_owned(),
                    name: format!("{server}_tool_{idx}"),
                    description: "test tool".to_owned(),
                    input_schema: json!({"type": "object", "properties": {}}),
                    read_only_hint: false,
                })
                .collect()
        };

        let http = McpSearchOutput {
            configured_servers: vec!["docs".into()],
            server_filter: None,
            catalog_complete: true,
            catalog_tools_seen: 7,
            total_matched: 7,
            truncated: false,
            tools: make_tools("docs", 7),
            other_tool_names: BTreeMap::new(),
            omitted_tool_names: 0,
            server_errors: BTreeMap::new(),
        };
        let stdio = McpSearchOutput {
            configured_servers: vec!["local".into()],
            server_filter: None,
            catalog_complete: true,
            catalog_tools_seen: 7,
            total_matched: 7,
            truncated: false,
            tools: make_tools("local", 7),
            other_tool_names: BTreeMap::new(),
            omitted_tool_names: 0,
            server_errors: BTreeMap::new(),
        };

        let merged = merge_search_outputs(http, stdio, None);
        assert_eq!(merged.tools.len(), MAX_SEARCH_RESULTS);
        assert!(merged.truncated);
        assert_eq!(merged.total_matched, 14);
        assert_eq!(merged.catalog_tools_seen, 14);
        let displaced_names = merged
            .other_tool_names
            .get("local")
            .expect("displaced stdio tools should appear in other_tool_names");
        assert_eq!(
            displaced_names,
            &vec![
                "local_tool_3".to_owned(),
                "local_tool_4".to_owned(),
                "local_tool_5".to_owned(),
                "local_tool_6".to_owned(),
            ]
        );
        assert_eq!(merged.omitted_tool_names, 0);
        for (server, names) in &merged.other_tool_names {
            for name in names {
                assert!(!merged
                    .tools
                    .iter()
                    .any(|tool| tool.server == *server && tool.name == *name));
            }
        }

        // Verify per-server cap (12) and byte budget (1024) are respected when
        // combining displaced tools with existing other_tool_names.
        let large_http = McpSearchOutput {
            configured_servers: vec!["docs".into()],
            server_filter: None,
            catalog_complete: true,
            catalog_tools_seen: 30,
            total_matched: 30,
            truncated: true,
            tools: make_tools("docs", MAX_SEARCH_RESULTS),
            other_tool_names: BTreeMap::from([(
                "docs".to_owned(),
                (0..MAX_OTHER_NAMES_PER_SERVER)
                    .map(|idx| format!("docs_extra_{}_{idx}", "x".repeat(40)))
                    .collect(),
            )]),
            omitted_tool_names: 8,
            server_errors: BTreeMap::new(),
        };
        let large_stdio = McpSearchOutput {
            configured_servers: vec!["local".into()],
            server_filter: None,
            catalog_complete: true,
            catalog_tools_seen: 30,
            total_matched: 30,
            truncated: true,
            tools: make_tools("local", MAX_SEARCH_RESULTS),
            other_tool_names: BTreeMap::from([(
                "local".to_owned(),
                (0..MAX_OTHER_NAMES_PER_SERVER)
                    .map(|idx| format!("local_extra_{}_{idx}", "y".repeat(40)))
                    .collect(),
            )]),
            omitted_tool_names: 8,
            server_errors: BTreeMap::new(),
        };
        let bounded = merge_search_outputs(large_http, large_stdio, None);
        assert_eq!(bounded.tools.len(), MAX_SEARCH_RESULTS);
        assert!(bounded
            .other_tool_names
            .values()
            .all(|names| names.len() <= MAX_OTHER_NAMES_PER_SERVER));
        assert!(
            serde_json::to_vec(&bounded.other_tool_names).unwrap().len() <= MAX_OTHER_NAMES_BYTES
        );
        let other_count: usize = bounded.other_tool_names.values().map(Vec::len).sum();
        assert_eq!(
            bounded.tools.len() + other_count + bounded.omitted_tool_names,
            bounded.catalog_tools_seen
        );
    }

    #[tokio::test]
    async fn reload_from_kepik_home_preserves_unchanged_http_server_state() {
        use std::sync::atomic::Ordering;

        let home = tempdir().unwrap();
        let (alpha_url, alpha_lists, alpha_server) =
            spawn_counting_http_mock("alpha_tool", std::time::Duration::ZERO).await;
        let (beta_url, beta_lists, beta_server) =
            spawn_counting_http_mock("beta_tool", std::time::Duration::ZERO).await;

        std::fs::write(
            home.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "alpha": {"type": "streamable-http", "url": alpha_url}
                }
            })
            .to_string(),
        )
        .unwrap();

        let hub1 = McpHub::reload_from_kepik_home(None, home.path(), None).expect("hub1");
        let first = hub1.search(None, None).await.expect("first search");
        assert_eq!(first.tools.len(), 1);
        assert_eq!(alpha_lists.load(Ordering::SeqCst), 1);

        // Add beta while leaving alpha untouched: alpha must stay warm.
        std::fs::write(
            home.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "alpha": {"type": "streamable-http", "url": alpha_url},
                    "beta": {"type": "streamable-http", "url": beta_url}
                }
            })
            .to_string(),
        )
        .unwrap();

        let hub2 = McpHub::reload_from_kepik_home(Some(&hub1), home.path(), None).expect("hub2");
        let second = hub2.search(None, None).await.expect("second search");
        assert_eq!(second.tools.len(), 2);
        assert_eq!(
            alpha_lists.load(Ordering::SeqCst),
            1,
            "unchanged alpha should keep its cached catalog"
        );
        assert_eq!(beta_lists.load(Ordering::SeqCst), 1);

        // Modify alpha's timeout while leaving beta untouched: alpha rebuilds, beta stays warm.
        std::fs::write(
            home.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "alpha": {"type": "streamable-http", "url": alpha_url, "timeoutSeconds": 120},
                    "beta": {"type": "streamable-http", "url": beta_url}
                }
            })
            .to_string(),
        )
        .unwrap();

        let hub3 = McpHub::reload_from_kepik_home(Some(&hub2), home.path(), None).expect("hub3");
        let third = hub3.search(None, None).await.expect("third search");
        assert_eq!(third.tools.len(), 2);
        assert_eq!(
            alpha_lists.load(Ordering::SeqCst),
            2,
            "modified alpha should be rediscovered"
        );
        assert_eq!(
            beta_lists.load(Ordering::SeqCst),
            1,
            "unchanged beta should keep its cached catalog"
        );

        alpha_server.abort();
        beta_server.abort();
    }

    #[tokio::test]
    async fn unfiltered_search_runs_http_and_stdio_concurrently() {
        let Some(mock) = test_support::mock() else {
            return;
        };
        let slow_script = mock._workspace.path().join("slow_mcp.py");
        std::fs::write(
            &slow_script,
            r#"
import json, sys, time

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    if method == "initialize":
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "slow-stdio", "version": "1.0"}}}
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        time.sleep(0.5)
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"tools": [{"name": "slow_stdio_tool", "description": "Slow stdio tool", "inputSchema": {"type": "object", "properties": {}}}]}}
    else:
        if request_id is None:
            continue
        reply = {"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": "method not found"}}
    print(json.dumps(reply), flush=True)
"#,
        )
        .unwrap();

        let (http_url, _http_lists, http_server) =
            spawn_counting_http_mock("slow_http_tool", std::time::Duration::from_millis(500)).await;
        std::fs::write(
            mock.home.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "docs": {"type": "streamable-http", "url": http_url},
                    "local": {
                        "type": "stdio",
                        "command": "/usr/bin/python3",
                        "args": [slow_script.to_string_lossy()]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let hub = McpHub::from_kepik_home(mock.home.path(), Some(&mock.sandbox)).expect("hub");
        let started = tokio::time::Instant::now();
        let output = hub.search(None, None).await.expect("concurrent search");
        let elapsed = started.elapsed();

        assert!(output
            .tools
            .iter()
            .any(|tool| tool.server == "docs" && tool.name == "slow_http_tool"));
        assert!(output
            .tools
            .iter()
            .any(|tool| tool.server == "local" && tool.name == "slow_stdio_tool"));
        assert!(
            elapsed < std::time::Duration::from_millis(950),
            "expected concurrent HTTP + stdio search (~500ms), took {elapsed:?}"
        );

        drop(hub);
        http_server.abort();
    }

    #[tokio::test]
    async fn shutdown_closes_stdio_children_within_bounded_time() {
        let Some(mock) = test_support::mock() else {
            return;
        };
        test_support::write_config(&mock, false);
        let hub = McpHub::from_kepik_home(mock.home.path(), Some(&mock.sandbox)).expect("hub");
        let output = hub.search(None, None).await.expect("search starts child");
        assert!(output.catalog_complete, "{:?}", output.server_errors);
        assert!(mock.pidfile.exists());

        let started = std::time::Instant::now();
        hub.shutdown().await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "McpHub::shutdown took too long: {:?}",
            started.elapsed()
        );

        let second = std::time::Instant::now();
        hub.shutdown().await;
        assert!(second.elapsed() < std::time::Duration::from_millis(250));
        assert!(hub.search(None, None).await.is_err());
    }
}
