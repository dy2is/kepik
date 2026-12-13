//! Streamable HTTP MCP client, `<KEPIK_HOME>/mcp.json` loader, and anti-bloat
//! lazy tool discovery (`mcp_search` + `mcp_call`).
//!
//! Instead of dumping 20–100 verbose MCP tool JSON schemas into every LLM
//! request, Kepik exposes only two compact meta-tools (`mcp_search` and
//! `mcp_call`) when one or more valid Streamable HTTP servers are configured
//! in `<KEPIK_HOME>/mcp.json`, and zero MCP tools when `mcp.json` is absent or
//! empty.

use super::redact::serve_untrusted_text;
use super::registry::{tool_result_schema, ToolDescriptor, ToolEffect};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";
const MAX_URL_BYTES: usize = 2048;
const MAX_SERVER_NAME_BYTES: usize = 128;
const MAX_SESSION_ID_BYTES: usize = 512;
const MAX_HTTP_RESPONSE_BYTES: usize = 512 * 1024;
pub const MAX_TOOL_OUTPUT_BYTES: usize = 32 * 1024;
pub const MAX_SEARCH_RESULTS: usize = 10;
const MAX_DESCRIPTION_CHARS: usize = 160;
const MAX_COMPACT_SCHEMA_BYTES: usize = 2048;
const MAX_LIST_PAGES: usize = 8;
const MAX_CACHED_TOOLS_PER_SERVER: usize = 500;
const DEFAULT_CALL_TIMEOUT_SECS: u64 = 30;
const LONG_CALL_TIMEOUT_SECS: u64 = 60;
const CONNECT_TIMEOUT_SECS: u64 = 10;

/// Top-level `<KEPIK_HOME>/mcp.json` schema.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpConfigFile {
    #[serde(rename = "mcpServers", default)]
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
}

/// Single server entry inside `mcpServers`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpServerConfig {
    #[serde(rename = "type", default)]
    pub server_type: Option<String>,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(alias = "serverUrl", default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub disabled: bool,
    /// Present on stdio entries; always ignored/quarantined by the HTTP loader.
    #[serde(default)]
    pub command: Option<String>,
}

impl McpServerConfig {
    /// Returns `true` when this entry explicitly configures a Streamable HTTP
    /// MCP server (or specifies a URL without a stdio `command`) and is not
    /// disabled.
    pub fn is_streamable_http(&self) -> bool {
        if self.disabled || self.command.is_some() {
            return false;
        }
        let type_ok = self.server_type.as_deref().map(|t| {
            matches!(
                t.trim().to_ascii_lowercase().as_str(),
                "streamable-http" | "streamable_http" | "http"
            )
        });
        let transport_ok = self.transport.as_deref().map(|t| {
            matches!(
                t.trim().to_ascii_lowercase().as_str(),
                "http" | "streamable-http" | "streamable_http"
            )
        });
        match (type_ok, transport_ok) {
            (Some(true), _) | (_, Some(true)) => self.url.is_some(),
            (Some(false), _) | (_, Some(false)) => false,
            (None, None) => self.url.is_some(),
        }
    }

    /// Validate and return the normalized URL if this is a valid Streamable
    /// HTTP server configuration.
    pub fn validated_url(&self) -> Result<String, String> {
        if !self.is_streamable_http() {
            return Err("server is not a Streamable HTTP MCP entry".to_owned());
        }
        let raw = self
            .url
            .as_deref()
            .ok_or_else(|| "missing 'url' for Streamable HTTP MCP server".to_owned())?;
        validate_http_url(raw)
    }
}

/// Validate that `raw` is a clean `http://` or `https://` URL without control
/// characters or whitespace.
pub fn validate_http_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("MCP server URL must not be empty".to_owned());
    }
    if url.len() > MAX_URL_BYTES {
        return Err(format!("MCP server URL exceeds {MAX_URL_BYTES} byte limit"));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("MCP server URL must not contain control characters or whitespace".to_owned());
    }
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(|| "MCP server URL must start with http:// or https://".to_owned())?;
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host_port.is_empty() {
        return Err("MCP server URL is missing a host".to_owned());
    }
    Ok(url.to_owned())
}

fn validate_server_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_SERVER_NAME_BYTES {
        return Err("MCP server name must be 1..=128 bytes".to_owned());
    }
    if name.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("MCP server name must not contain control characters or whitespace".to_owned());
    }
    Ok(())
}

impl McpConfigFile {
    /// Load `<kepik_home>/mcp.json` if present and parseable. Never panics or
    /// fails startup when the file is missing or malformed.
    pub fn load_from_kepik_home(kepik_home: &Path) -> Option<Self> {
        let path = kepik_home.join("mcp.json");
        let bytes = std::fs::read(&path).ok()?;
        serde_json::from_slice::<Self>(&bytes).ok()
    }

    /// Return only the valid, enabled Streamable HTTP servers from this config.
    pub fn valid_http_servers(&self) -> BTreeMap<String, ValidatedServer> {
        let mut out = BTreeMap::new();
        for (name, cfg) in &self.mcp_servers {
            if validate_server_name(name).is_err() {
                continue;
            }
            let Ok(url) = cfg.validated_url() else {
                continue;
            };
            let mut headers = Vec::new();
            let mut headers_ok = true;
            for (k, v) in &cfg.headers {
                if k.chars().any(char::is_control) || v.chars().any(char::is_control) {
                    headers_ok = false;
                    break;
                }
                match (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(v),
                ) {
                    (Ok(hk), Ok(hv)) => headers.push((hk, hv)),
                    _ => {
                        headers_ok = false;
                        break;
                    }
                }
            }
            if !headers_ok {
                continue;
            }
            out.insert(
                name.clone(),
                ValidatedServer {
                    name: name.clone(),
                    url,
                    headers,
                },
            );
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct ValidatedServer {
    pub name: String,
    pub url: String,
    pub headers: Vec<(HeaderName, HeaderValue)>,
}

/// Cached metadata for a single tool exposed by a remote MCP server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpToolInfo {
    pub server: String,
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

/// Result of an `mcp_search` invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpSearchOutput {
    pub configured_servers: Vec<String>,
    pub total_matched: usize,
    pub truncated: bool,
    pub tools: Vec<McpToolInfo>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub server_errors: BTreeMap<String, String>,
}

/// Result of an `mcp_call` invocation after bounding and untrusted-data framing.
#[derive(Debug, Clone)]
pub struct McpCallOutput {
    pub text: String,
    pub is_error: bool,
    pub truncated: bool,
    pub redacted: Option<String>,
    pub prompt_injection: bool,
}

#[derive(Default)]
struct ServerState {
    session_id: Option<String>,
    initialized: bool,
    tools: Option<Vec<McpToolInfo>>,
}

struct ServerEntry {
    config: ValidatedServer,
    state: Mutex<ServerState>,
    next_id: AtomicU64,
}

impl ServerEntry {
    fn new(config: ValidatedServer) -> Self {
        Self {
            config,
            state: Mutex::new(ServerState::default()),
            next_id: AtomicU64::new(1),
        }
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }
}

/// Manages lazy Streamable HTTP MCP sessions and cached tool catalogs.
pub struct McpHttpHub {
    client: reqwest::Client,
    servers: BTreeMap<String, Arc<ServerEntry>>,
}

impl std::fmt::Debug for McpHttpHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpHttpHub")
            .field("servers", &self.server_names())
            .finish()
    }
}

impl McpHttpHub {
    /// Load `<kepik_home>/mcp.json` and construct a hub if and only if at least
    /// one valid Streamable HTTP server is configured. Returns `None` when
    /// `mcp.json` is absent, empty, or contains no valid Streamable HTTP
    /// servers.
    pub fn from_kepik_home(kepik_home: &Path) -> Option<Arc<Self>> {
        let config = McpConfigFile::load_from_kepik_home(kepik_home)?;
        let valid = config.valid_http_servers();
        if valid.is_empty() {
            return None;
        }
        Self::from_validated_servers(valid).ok().map(Arc::new)
    }

    /// Construct a hub directly from an in-memory server map (useful in tests).
    pub fn from_servers(servers: BTreeMap<String, McpServerConfig>) -> Result<Self, String> {
        let cfg = McpConfigFile {
            mcp_servers: servers,
        };
        let valid = cfg.valid_http_servers();
        if valid.is_empty() {
            return Err("no valid Streamable HTTP MCP servers configured".to_owned());
        }
        Self::from_validated_servers(valid)
    }

    fn from_validated_servers(valid: BTreeMap<String, ValidatedServer>) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()
            .map_err(|err| format!("failed to build MCP HTTP client: {err}"))?;
        let servers = valid
            .into_iter()
            .map(|(name, cfg)| (name, Arc::new(ServerEntry::new(cfg))))
            .collect();
        Ok(Self { client, servers })
    }

    /// Sorted names of configured Streamable HTTP servers.
    pub fn server_names(&self) -> Vec<String> {
        self.servers.keys().cloned().collect()
    }

    /// The two compact anti-bloat meta-tool descriptors (`mcp_search`,
    /// `mcp_call`).
    pub fn tool_descriptors(&self) -> Vec<ToolDescriptor> {
        mcp_descriptors(&self.server_names())
    }

    /// Lazily discover tools across configured servers (cached per server) and
    /// return at most [`MAX_SEARCH_RESULTS`] matching tools with compact
    /// schemas.
    pub async fn search_tools(
        &self,
        query: Option<&str>,
        server_filter: Option<&str>,
    ) -> Result<McpSearchOutput, String> {
        let configured = self.server_names();
        let target_entries: Vec<Arc<ServerEntry>> =
            if let Some(filter) = server_filter.map(str::trim).filter(|s| !s.is_empty()) {
                match self.servers.get(filter) {
                    Some(entry) => vec![entry.clone()],
                    None => {
                        return Err(format!(
                            "unknown MCP server '{filter}'; configured servers: {}",
                            configured.join(", ")
                        ));
                    }
                }
            } else {
                self.servers.values().cloned().collect()
            };

        let tokens: Vec<String> = query
            .unwrap_or_default()
            .split_whitespace()
            .map(|tok| tok.to_ascii_lowercase())
            .filter(|tok| !tok.is_empty())
            .collect();

        let mut matched = Vec::new();
        let mut server_errors = BTreeMap::new();

        for entry in target_entries {
            match self.list_tools_cached(&entry).await {
                Ok(tools) => {
                    for tool in tools {
                        if matches_query(&tool, &tokens) {
                            matched.push(compact_tool_info(&tool));
                        }
                    }
                }
                Err(err) => {
                    server_errors.insert(entry.config.name.clone(), err);
                }
            }
        }

        let total_matched = matched.len();
        let truncated = total_matched > MAX_SEARCH_RESULTS;
        matched.truncate(MAX_SEARCH_RESULTS);

        Ok(McpSearchOutput {
            configured_servers: configured,
            total_matched,
            truncated,
            tools: matched,
            server_errors,
        })
    }

    /// Invoke a tool on a named configured Streamable HTTP MCP server,
    /// applying bounded output caps and untrusted-data redaction/framing.
    pub async fn call_tool(
        &self,
        server: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<McpCallOutput, String> {
        let server = server.trim();
        let tool = tool.trim();
        if server.is_empty() {
            return Err("missing non-empty 'server' argument".to_owned());
        }
        if tool.is_empty() {
            return Err("missing non-empty 'tool' argument".to_owned());
        }
        let Some(entry) = self.servers.get(server) else {
            return Err(format!(
                "unknown MCP server '{server}'; configured servers: {}",
                self.server_names().join(", ")
            ));
        };
        let args = if arguments.is_null() {
            json!({})
        } else if arguments.is_object() {
            arguments
        } else {
            return Err("'arguments' must be a JSON object".to_owned());
        };

        let timeout = call_timeout_for_tool(tool);
        let result = self
            .rpc_with_session(
                entry,
                "tools/call",
                json!({
                    "name": tool,
                    "arguments": args,
                }),
                timeout,
            )
            .await?;

        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let raw_text = extract_call_result_text(&result);
        let (bounded, truncated) = truncate_utf8_bytes(&raw_text, MAX_TOOL_OUTPUT_BYTES);
        let framed = serve_untrusted_text(&bounded);

        Ok(McpCallOutput {
            text: framed.text,
            is_error,
            truncated,
            redacted: framed.redacted,
            prompt_injection: framed.prompt_injection,
        })
    }

    async fn list_tools_cached(
        &self,
        entry: &Arc<ServerEntry>,
    ) -> Result<Vec<McpToolInfo>, String> {
        {
            let guard = entry.state.lock().await;
            if let Some(cached) = &guard.tools {
                return Ok(cached.clone());
            }
        }

        let mut all_tools = Vec::new();
        let mut cursor: Option<String> = None;
        let timeout = Duration::from_secs(DEFAULT_CALL_TIMEOUT_SECS);

        for _ in 0..MAX_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self
                .rpc_with_session(entry, "tools/list", params, timeout)
                .await?;
            let tools_arr = result
                .get("tools")
                .and_then(Value::as_array)
                .ok_or_else(|| "MCP tools/list response missing 'tools' array".to_owned())?;
            for item in tools_arr {
                if all_tools.len() >= MAX_CACHED_TOOLS_PER_SERVER {
                    break;
                }
                let Some(name) = item.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let description = item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let input_schema = item
                    .get("inputSchema")
                    .or_else(|| item.get("input_schema"))
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                all_tools.push(McpToolInfo {
                    server: entry.config.name.clone(),
                    name: name.to_owned(),
                    description,
                    input_schema,
                });
            }
            if all_tools.len() >= MAX_CACHED_TOOLS_PER_SERVER {
                break;
            }
            let next = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            match next {
                Some(next_cursor) => cursor = Some(next_cursor),
                None => break,
            }
        }

        let mut guard = entry.state.lock().await;
        guard.tools = Some(all_tools.clone());
        Ok(all_tools)
    }

    async fn ensure_initialized(
        &self,
        entry: &Arc<ServerEntry>,
        timeout: Duration,
    ) -> Result<Option<String>, String> {
        let mut guard = entry.state.lock().await;
        if guard.initialized {
            return Ok(guard.session_id.clone());
        }

        let init_id = entry.alloc_id();
        let init_body = json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "kepik",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        });
        let (resp_val, new_sid) = self
            .send_jsonrpc(
                entry,
                &init_body,
                Some(init_id),
                guard.session_id.as_deref(),
                timeout,
            )
            .await
            .map_err(|err| format!("MCP initialize failed for '{}': {err}", entry.config.name))?;
        let _ = extract_jsonrpc_result(&resp_val)?;
        if let Some(sid) = new_sid {
            guard.session_id = Some(sid);
        }

        // Send notifications/initialized (best-effort; some servers return 202/204/200).
        let notif_body = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        let _ = self
            .send_notification(entry, &notif_body, guard.session_id.as_deref(), timeout)
            .await;

        guard.initialized = true;
        Ok(guard.session_id.clone())
    }

    async fn rpc_with_session(
        &self,
        entry: &Arc<ServerEntry>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        for attempt in 0..2 {
            let sid = self.ensure_initialized(entry, timeout).await?;
            let id = entry.alloc_id();
            let body = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            });
            match self
                .send_jsonrpc(entry, &body, Some(id), sid.as_deref(), timeout)
                .await
            {
                Ok((resp_val, new_sid)) => {
                    if let Some(updated) = new_sid {
                        let mut guard = entry.state.lock().await;
                        guard.session_id = Some(updated);
                    }
                    return extract_jsonrpc_result(&resp_val);
                }
                Err(SendError::StaleSession(msg)) if attempt == 0 && sid.is_some() => {
                    let mut guard = entry.state.lock().await;
                    guard.initialized = false;
                    guard.session_id = None;
                    let _ = msg;
                    continue;
                }
                Err(err) => {
                    return Err(format!(
                        "MCP {method} failed for '{}': {err}",
                        entry.config.name
                    ));
                }
            }
        }
        Err(format!(
            "MCP {method} failed for '{}' after session retry",
            entry.config.name
        ))
    }

    async fn send_notification(
        &self,
        entry: &ServerEntry,
        body: &Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<(), SendError> {
        let req = self.build_request(entry, body, session_id, timeout)?;
        let resp = req
            .send()
            .await
            .map_err(|err| SendError::Transport(format!("HTTP request failed: {err}")))?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(SendError::Http(format!("HTTP {status}")))
        }
    }

    async fn send_jsonrpc(
        &self,
        entry: &ServerEntry,
        body: &Value,
        expected_id: Option<u64>,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<(Value, Option<String>), SendError> {
        let req = self.build_request(entry, body, session_id, timeout)?;
        let mut resp = req
            .send()
            .await
            .map_err(|err| SendError::Transport(format!("HTTP request failed: {err}")))?;
        let status = resp.status();
        let resp_sid = extract_session_id(resp.headers());
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();

        let bytes = read_bounded_body(&mut resp, MAX_HTTP_RESPONSE_BYTES).await?;

        if matches!(status.as_u16(), 400 | 404 | 410) && session_id.is_some() {
            return Err(SendError::StaleSession(format!("HTTP {status}")));
        }
        if !status.is_success() {
            let preview = String::from_utf8_lossy(&bytes);
            let (snippet, _) = truncate_utf8_bytes(preview.trim(), 240);
            return Err(SendError::Http(if snippet.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status}: {snippet}")
            }));
        }

        let trimmed = std::str::from_utf8(&bytes)
            .map_err(|err| SendError::Decode(format!("response is not valid UTF-8: {err}")))?
            .trim();
        let value = if content_type.contains("text/event-stream")
            || trimmed.starts_with("data:")
            || trimmed.starts_with("event:")
        {
            parse_sse_jsonrpc(trimmed, expected_id).map_err(SendError::Decode)?
        } else {
            serde_json::from_str::<Value>(trimmed)
                .map_err(|err| SendError::Decode(format!("invalid JSON-RPC response: {err}")))?
        };
        Ok((value, resp_sid))
    }

    fn build_request(
        &self,
        entry: &ServerEntry,
        body: &Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<reqwest::RequestBuilder, SendError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        for (k, v) in &entry.config.headers {
            headers.insert(k.clone(), v.clone());
        }
        if let Some(sid) = session_id {
            if let Ok(hv) = HeaderValue::from_str(sid) {
                headers.insert(HeaderName::from_static(MCP_SESSION_ID_HEADER), hv);
            }
        }
        Ok(self
            .client
            .post(&entry.config.url)
            .timeout(timeout)
            .headers(headers)
            .json(body))
    }
}

#[derive(Debug)]
enum SendError {
    Transport(String),
    StaleSession(String),
    Http(String),
    Decode(String),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(s) | Self::StaleSession(s) | Self::Http(s) | Self::Decode(s) => {
                f.write_str(s)
            }
        }
    }
}

async fn read_bounded_body(
    resp: &mut reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, SendError> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| SendError::Transport(format!("failed reading response body: {err}")))?
    {
        if buf.len().saturating_add(chunk.len()) > limit {
            return Err(SendError::Decode(format!(
                "MCP HTTP response exceeded {limit} byte limit"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn extract_session_id(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(MCP_SESSION_ID_HEADER)?.to_str().ok()?.trim();
    if raw.is_empty() || raw.len() > MAX_SESSION_ID_BYTES || raw.chars().any(char::is_control) {
        return None;
    }
    Some(raw.to_owned())
}

/// Parse a `text/event-stream` response body for the JSON-RPC response matching
/// `expected_id` (or the final JSON-RPC result/error event).
pub fn parse_sse_jsonrpc(body: &str, expected_id: Option<u64>) -> Result<Value, String> {
    let mut data_lines: Vec<&str> = Vec::new();
    let mut fallback: Option<Value> = None;

    let flush_event = |lines: &mut Vec<&str>, fallback: &mut Option<Value>| -> Option<Value> {
        if lines.is_empty() {
            return None;
        }
        let payload = lines.join("\n");
        lines.clear();
        let trimmed = payload.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return None;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return None;
        };
        if let Some(exp) = expected_id {
            if val.get("id").and_then(Value::as_u64) == Some(exp) {
                return Some(val);
            }
        }
        if val.get("result").is_some() || val.get("error").is_some() {
            *fallback = Some(val);
        }
        None
    };

    for raw_line in body.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            if let Some(matched) = flush_event(&mut data_lines, &mut fallback) {
                return Ok(matched);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let data = rest.strip_prefix(' ').unwrap_or(rest);
            data_lines.push(data);
        }
    }
    if let Some(matched) = flush_event(&mut data_lines, &mut fallback) {
        return Ok(matched);
    }
    fallback.ok_or_else(|| "SSE stream contained no JSON-RPC response".to_owned())
}

fn extract_jsonrpc_result(resp: &Value) -> Result<Value, String> {
    if let Some(err) = resp.get("error") {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown MCP error");
        return Err(format!("MCP error ({code}): {message}"));
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}

fn call_timeout_for_tool(tool: &str) -> Duration {
    let lower = tool.to_ascii_lowercase();
    if lower.contains("research") || lower.contains("deep_search") {
        Duration::from_secs(LONG_CALL_TIMEOUT_SECS)
    } else {
        Duration::from_secs(DEFAULT_CALL_TIMEOUT_SECS)
    }
}

fn matches_query(tool: &McpToolInfo, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {}",
        tool.server.to_ascii_lowercase(),
        tool.name.to_ascii_lowercase(),
        tool.description.to_ascii_lowercase()
    );
    tokens.iter().all(|tok| haystack.contains(tok.as_str()))
}

fn compact_tool_info(tool: &McpToolInfo) -> McpToolInfo {
    let one_line: String = tool
        .description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let description = truncate_chars(&one_line, MAX_DESCRIPTION_CHARS);
    let input_schema = compact_schema(&tool.input_schema);
    McpToolInfo {
        server: tool.server.clone(),
        name: tool.name.clone(),
        description,
        input_schema,
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn compact_schema(schema: &Value) -> Value {
    if serde_json::to_string(schema)
        .map(|s| s.len() <= MAX_COMPACT_SCHEMA_BYTES)
        .unwrap_or(false)
    {
        return schema.clone();
    }
    let mut compact_props = serde_json::Map::new();
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for (k, v) in props {
            let mut prop = serde_json::Map::new();
            if let Some(t) = v.get("type") {
                prop.insert("type".to_owned(), t.clone());
            }
            if let Some(d) = v.get("description").and_then(Value::as_str) {
                prop.insert(
                    "description".to_owned(),
                    Value::String(truncate_chars(d, 80)),
                );
            }
            if let Some(e) = v.get("enum") {
                prop.insert("enum".to_owned(), e.clone());
            }
            compact_props.insert(k.clone(), Value::Object(prop));
        }
    }
    let mut out = serde_json::Map::new();
    out.insert(
        "type".to_owned(),
        schema
            .get("type")
            .cloned()
            .unwrap_or_else(|| Value::String("object".to_owned())),
    );
    if let Some(req) = schema.get("required") {
        out.insert("required".to_owned(), req.clone());
    }
    out.insert("properties".to_owned(), Value::Object(compact_props));
    Value::Object(out)
}

fn extract_call_result_text(result: &Value) -> String {
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for item in content {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "text" => {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        parts.push(text.to_owned());
                    }
                }
                "resource" => {
                    if let Some(text) = item
                        .get("resource")
                        .and_then(|r| r.get("text"))
                        .and_then(Value::as_str)
                    {
                        parts.push(text.to_owned());
                    } else if let Ok(s) = serde_json::to_string(item) {
                        parts.push(s);
                    }
                }
                _ => {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        parts.push(text.to_owned());
                    } else if let Ok(s) = serde_json::to_string(item) {
                        parts.push(s);
                    }
                }
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if let Some(structured) = result.get("structuredContent") {
        if let Ok(s) = serde_json::to_string_pretty(structured) {
            return s;
        }
    }
    serde_json::to_string_pretty(result).unwrap_or_default()
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_owned();
    out.push_str(&format!("\n[truncated: output exceeded {max_bytes} bytes]"));
    (out, true)
}

/// Build the two compact meta-tool descriptors (`mcp_search`, `mcp_call`) for
/// the given configured server names. Returns an empty `Vec` if `server_names`
/// is empty.
pub fn mcp_descriptors(server_names: &[String]) -> Vec<ToolDescriptor> {
    if server_names.is_empty() {
        return Vec::new();
    }
    let servers_hint = server_names.join(", ");
    vec![
        ToolDescriptor {
            name: "mcp_search".to_owned(),
            description: format!(
                "Search available MCP tools on configured servers ({servers_hint}). Call this before mcp_call to inspect a tool's schema."
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "maxLength": 256,
                        "description": "Optional keywords to filter tools by name or description. Omit or leave empty to list tools."
                    },
                    "server": {
                        "type": "string",
                        "maxLength": 128,
                        "description": "Optional MCP server name to search."
                    }
                },
                "additionalProperties": false
            }),
            output_schema: tool_result_schema(),
            effect: ToolEffect::ReadOnly,
            available: true,
            approval_required: false,
            reason: None,
        },
        ToolDescriptor {
            name: "mcp_call".to_owned(),
            description: "Invoke a tool on a configured MCP server. Call mcp_search first to discover server names, tool names, and input schemas.".to_owned(),
            input_schema: json!({
                "type": "object",
                "required": ["server", "tool"],
                "properties": {
                    "server": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Configured MCP server name."
                    },
                    "tool": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 256,
                        "description": "MCP tool name from mcp_search."
                    },
                    "arguments": {
                        "type": "object",
                        "description": "JSON object of arguments matching the tool's inputSchema."
                    }
                },
                "additionalProperties": false
            }),
            output_schema: tool_result_schema(),
            effect: ToolEffect::Network,
            available: true,
            approval_required: false,
            reason: None,
        },
    ]
}
