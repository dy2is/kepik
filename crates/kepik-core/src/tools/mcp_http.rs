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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";
const MAX_URL_BYTES: usize = 2048;
const MAX_SERVER_NAME_BYTES: usize = 128;
const MAX_SESSION_ID_BYTES: usize = 512;
const MAX_HTTP_RESPONSE_BYTES: usize = 512 * 1024;
// Servers choose page sizes. Charge all pages of one discovery against
// one budget, independently of ordinary RPCs and the model-facing schemas.
const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;
const MAX_TOOL_NAME_BYTES: usize = 256;
pub const MAX_TOOL_OUTPUT_BYTES: usize = 32 * 1024;
pub const MAX_SEARCH_RESULTS: usize = 10;
const MAX_DESCRIPTION_CHARS: usize = 160;
const MAX_COMPACT_SCHEMA_BYTES: usize = 2048;
const MAX_LIST_PAGES: usize = 8;
const MAX_CACHED_TOOLS_PER_SERVER: usize = 500;
pub(crate) const MAX_OTHER_NAMES_PER_SERVER: usize = 12;
pub(crate) const MAX_OTHER_NAMES_BYTES: usize = 1024;
pub const MIN_MCP_TIMEOUT_SECS: u64 = 1;
pub const MAX_MCP_CALL_TIMEOUT_SECS: u64 = 900;
pub const MAX_MCP_STARTUP_TIMEOUT_SECS: u64 = 60;
const DEFAULT_CALL_TIMEOUT_SECS: u64 = 60;
const LONG_CALL_TIMEOUT_SECS: u64 = 120;
const DEFAULT_STARTUP_TIMEOUT_SECS: u64 = 30;
const MAX_STREAM_WALL_TIMEOUT_SECS: u64 = 1800;
const CONNECT_TIMEOUT_SECS: u64 = 10;

/// Clamp an optional per-server tool call timeout to the supported bounds.
pub fn clamp_call_timeout(secs: Option<u64>) -> Option<u64> {
    secs.map(|s| s.clamp(MIN_MCP_TIMEOUT_SECS, MAX_MCP_CALL_TIMEOUT_SECS))
}

/// Clamp an optional per-server startup/handshake timeout to the supported bounds.
pub fn clamp_startup_timeout(secs: Option<u64>) -> Option<u64> {
    secs.map(|s| s.clamp(MIN_MCP_TIMEOUT_SECS, MAX_MCP_STARTUP_TIMEOUT_SECS))
}

/// Top-level `<KEPIK_HOME>/mcp.json` schema.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpConfigFile {
    #[serde(rename = "mcpServers", default)]
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
}

/// Single server entry inside `mcpServers`.
#[derive(Clone, Default, Serialize, Deserialize)]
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
    /// Explicit operator opt-in: this server's tool annotations (currently
    /// `readOnlyHint`) may influence the batch-abort rule. MCP annotations
    /// are untrusted by default; only an operator-configured server with
    /// this flag set is trusted for that one decision. Disabled by default.
    #[serde(rename = "trustReadOnlyHints", default)]
    pub trust_read_only_hints: bool,
    /// Executable for a stdio server. The HTTP loader quarantines any entry
    /// that carries one; the stdio loader requires it.
    #[serde(default)]
    pub command: Option<String>,
    /// Arguments passed to `command` as separate argv entries. The stdio
    /// loader shell-quotes each one before the sandbox planner sees it.
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment applied to the stdio child after the sandbox environment
    /// policy. Values may be credentials and are never logged.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Explicit network opt-in for a stdio server. Default `false` keeps the
    /// child isolated; `true` requests `NetworkMode::Full`, which the sandbox
    /// planner still bounds by the operator's configured ceiling.
    #[serde(default)]
    pub network: bool,
    /// Optional per-server tool call timeout in seconds (clamped to `1..=900`).
    #[serde(
        rename = "timeoutSeconds",
        alias = "toolTimeoutSec",
        alias = "timeout",
        default
    )]
    pub timeout_seconds: Option<u64>,
    /// Optional per-server startup/handshake timeout in seconds (clamped to `1..=60`).
    #[serde(rename = "startupTimeoutSeconds", alias = "startupTimeoutSec", default)]
    pub startup_timeout_seconds: Option<u64>,
}

impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpServerConfig")
            .field("server_type", &self.server_type)
            .field("transport", &self.transport)
            .field("url", &self.url)
            .field("header_names", &self.headers.keys().collect::<Vec<_>>())
            .field("disabled", &self.disabled)
            .field("trust_read_only_hints", &self.trust_read_only_hints)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("network", &self.network)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("startup_timeout_seconds", &self.startup_timeout_seconds)
            .finish()
    }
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

    /// Returns `true` when this entry is a stdio MCP server: enabled, with a
    /// non-empty `command`, and either an explicit `stdio` type/transport or
    /// no URL. A `url` without an explicit `stdio` type is an HTTP entry (or
    /// ambiguous, when it also carries a command) and is never launched.
    pub fn is_stdio(&self) -> bool {
        if self.disabled || self.command.as_deref().is_none_or(str::is_empty) {
            return false;
        }
        let type_kind = self
            .server_type
            .as_deref()
            .map(|t| t.trim().to_ascii_lowercase());
        let transport_kind = self
            .transport
            .as_deref()
            .map(|t| t.trim().to_ascii_lowercase());
        let explicit_stdio =
            type_kind.as_deref() == Some("stdio") || transport_kind.as_deref() == Some("stdio");
        let explicit_other = type_kind.as_deref().is_some_and(|kind| kind != "stdio")
            || transport_kind
                .as_deref()
                .is_some_and(|kind| kind != "stdio");
        if explicit_other {
            return false;
        }
        explicit_stdio || self.url.is_none()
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

const MAX_STDIO_ARGS: usize = 64;
const MAX_STDIO_ARG_BYTES: usize = 4096;
const MAX_STDIO_ARGS_TOTAL_BYTES: usize = 8 * 1024;
const MAX_STDIO_ENV_ENTRIES: usize = 64;
const MAX_STDIO_ENV_KEY_BYTES: usize = 256;
const MAX_STDIO_ENV_VALUE_BYTES: usize = 8 * 1024;
const MAX_STDIO_ENV_TOTAL_BYTES: usize = 32 * 1024;

/// A validated stdio MCP server ready for lazy spawn. `env` values are
/// secrets-capable and are deliberately absent from the `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct ValidatedStdioServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub network: bool,
    pub timeout_seconds: Option<u64>,
    pub startup_timeout_seconds: Option<u64>,
}

impl std::fmt::Debug for ValidatedStdioServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ValidatedStdioServer")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("network", &self.network)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("startup_timeout_seconds", &self.startup_timeout_seconds)
            .finish()
    }
}

/// Validate one stdio entry. Invalid entries are skipped by the loader, never
/// fatal to the rest of `mcp.json`.
fn validate_stdio_server(
    name: &str,
    cfg: &McpServerConfig,
) -> Result<ValidatedStdioServer, String> {
    if !super::mcp::valid_mount_id(name) {
        return Err(
            "stdio server name must be 1..=128 characters of [A-Za-z0-9_-] (cannot contain '.')"
                .to_owned(),
        );
    }
    if !cfg.is_stdio() {
        return Err("server is not a stdio MCP entry".to_owned());
    }
    let command = cfg
        .command
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .ok_or_else(|| "missing 'command' for stdio MCP server".to_owned())?;
    if command.len() > super::mcp::MAX_COMMAND_BYTES || command.contains('\0') {
        return Err("stdio 'command' is invalid".to_owned());
    }
    if cfg.args.len() > MAX_STDIO_ARGS {
        return Err(format!(
            "stdio server declares more than {MAX_STDIO_ARGS} arguments"
        ));
    }
    let mut args_bytes = 0usize;
    for arg in &cfg.args {
        if arg.len() > MAX_STDIO_ARG_BYTES || arg.contains('\0') {
            return Err("stdio 'args' entry is invalid".to_owned());
        }
        args_bytes += arg.len();
    }
    if args_bytes > MAX_STDIO_ARGS_TOTAL_BYTES {
        return Err("stdio 'args' exceed the total size limit".to_owned());
    }
    if cfg.env.len() > MAX_STDIO_ENV_ENTRIES {
        return Err(format!(
            "stdio server declares more than {MAX_STDIO_ENV_ENTRIES} environment entries"
        ));
    }
    let mut env_bytes = 0usize;
    for (key, value) in &cfg.env {
        if key.is_empty()
            || key.len() > MAX_STDIO_ENV_KEY_BYTES
            || key.contains(['\0', '='])
            || value.len() > MAX_STDIO_ENV_VALUE_BYTES
            || value.contains('\0')
        {
            return Err("stdio 'env' entry is invalid".to_owned());
        }
        env_bytes += key.len() + value.len();
    }
    if env_bytes > MAX_STDIO_ENV_TOTAL_BYTES {
        return Err("stdio 'env' exceeds the total size limit".to_owned());
    }
    Ok(ValidatedStdioServer {
        name: name.to_owned(),
        command: command.to_owned(),
        args: cfg.args.clone(),
        env: cfg.env.clone(),
        network: cfg.network,
        timeout_seconds: clamp_call_timeout(cfg.timeout_seconds),
        startup_timeout_seconds: clamp_startup_timeout(cfg.startup_timeout_seconds),
    })
}

impl McpConfigFile {
    /// Load `<kepik_home>/mcp.json` if present and parseable. Never panics or
    /// fails startup when the file is missing or malformed. Entries are
    /// parsed independently: one corrupt entry is skipped, not fatal to the
    /// rest of the file.
    pub fn load_from_kepik_home(kepik_home: &Path) -> Option<Self> {
        let path = kepik_home.join("mcp.json");
        let bytes = std::fs::read(&path).ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        let servers = value.get("mcpServers")?.as_object()?;
        let mut mcp_servers = BTreeMap::new();
        for (name, entry) in servers {
            if let Ok(config) = serde_json::from_value::<McpServerConfig>(entry.clone()) {
                mcp_servers.insert(name.clone(), config);
            }
        }
        Some(Self { mcp_servers })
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
                    trust_read_only_hints: cfg.trust_read_only_hints,
                    timeout_seconds: clamp_call_timeout(cfg.timeout_seconds),
                    startup_timeout_seconds: clamp_startup_timeout(cfg.startup_timeout_seconds),
                },
            );
        }
        out
    }

    /// Return only the valid, enabled stdio servers from this config. Each
    /// entry is validated independently; a corrupt entry is skipped.
    pub fn valid_stdio_servers(&self) -> BTreeMap<String, ValidatedStdioServer> {
        let mut out = BTreeMap::new();
        for (name, cfg) in &self.mcp_servers {
            if validate_server_name(name).is_err() {
                continue;
            }
            if let Ok(server) = validate_stdio_server(name, cfg) {
                out.insert(name.clone(), server);
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedServer {
    pub name: String,
    pub url: String,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub trust_read_only_hints: bool,
    pub timeout_seconds: Option<u64>,
    pub startup_timeout_seconds: Option<u64>,
}

/// Cached metadata for a single tool exposed by a remote MCP server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpToolInfo {
    pub server: String,
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    /// True only when the server explicitly declares
    /// `annotations.readOnlyHint == true`. Absent or false means unqualified:
    /// the tool may mutate remote state.
    #[serde(default)]
    pub read_only_hint: bool,
}

/// Result of an `mcp_search` invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpSearchOutput {
    pub configured_servers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_filter: Option<String>,
    /// Coverage of the selected servers, independent of the schema result cap.
    #[serde(default)]
    pub catalog_complete: bool,
    #[serde(default)]
    pub catalog_tools_seen: usize,
    pub total_matched: usize,
    pub truncated: bool,
    pub tools: Vec<McpToolInfo>,
    /// Other known tools omitted by the query or the schema result cap.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub other_tool_names: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub omitted_tool_names: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub server_errors: BTreeMap<String, String>,
}

/// How far an MCP `tools/call` progressed, from the typed call path (never
/// inferred from error text): certain failure before sending, a remote
/// response obtained, or a possibly-sent request whose outcome is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteDispatch {
    NotSent,
    Responded,
    Unknown,
}

impl RemoteDispatch {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotSent => "not_sent",
            Self::Responded => "responded",
            Self::Unknown => "unknown",
        }
    }
}

/// A failed `mcp_call` with its typed dispatch state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCallError {
    pub message: String,
    pub dispatch: RemoteDispatch,
}

impl std::fmt::Display for McpCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpCallError {}

/// Result of an `mcp_call` invocation after bounding and untrusted-data framing.
#[derive(Debug, Clone)]
pub struct McpCallOutput {
    pub text: String,
    pub is_error: bool,
    pub truncated: bool,
    pub redacted: Option<String>,
    pub prompt_injection: bool,
    pub dispatch: RemoteDispatch,
}

/// The pair of monotonic generations identifying one session+catalog
/// epoch: `session` advances on reset/rotation, `catalog` additionally on
/// catalog invalidation. Attempts capture and return the pair that
/// actually produced their page; publication and paginated sends compare
/// the whole pair, never a mixture captured at different moments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Generations {
    pub session: u64,
    pub catalog: u64,
}

/// Passive snapshot of a read-only qualification decision, bound to the
/// exact catalog generation (`Arc<ToolCatalog>`) it was taken from. A
/// session reset or rediscovery during the call replaces or clears that
/// catalog, and [`ReadOnlySnapshot::still_qualifies`] then refuses.
#[derive(Clone)]
pub struct ReadOnlySnapshot {
    catalog: Option<Arc<ToolCatalog>>,
    qualified: bool,
}

impl ReadOnlySnapshot {
    /// Whether the snapshot qualified the tool at capture time.
    pub fn qualified(&self) -> bool {
        self.qualified
    }

    /// Whether the snapshot still qualifies after a call: the server must
    /// still be configured with hint trust, and the cached catalog must be
    /// the very generation the snapshot was taken from.
    pub async fn still_qualifies(&self, hub: &McpHttpHub, server: &str) -> bool {
        if !self.qualified {
            return false;
        }
        let Some(entry) = hub.servers.get(server.trim()) else {
            return false;
        };
        if !entry.config.trust_read_only_hints {
            return false;
        }
        let current = peek_catalog(entry);
        match (current, self.catalog.as_ref()) {
            (Some(current), Some(snapshot)) => Arc::ptr_eq(&current, snapshot),
            _ => false,
        }
    }
}

/// Remember partial catalog coverage across searches, including a final page
/// that still had a cursor. A zero-match query is conclusive only on a complete catalog.
#[derive(Default)]
struct ToolCatalog {
    tools: Vec<McpToolInfo>,
    incomplete: bool,
}

impl ToolCatalog {
    fn append_page(
        &mut self,
        server: &str,
        result: &Value,
        last_page: bool,
    ) -> Result<Option<String>, String> {
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| "MCP tools/list response missing 'tools' array".to_owned())?;
        for item in tools {
            if self.tools.len() >= MAX_CACHED_TOOLS_PER_SERVER {
                self.incomplete = true;
                break;
            }
            let Some(name) = item.get("name").and_then(Value::as_str).filter(|s| {
                !s.is_empty()
                    && s.trim() == *s
                    && s.len() <= MAX_TOOL_NAME_BYTES
                    && !s.chars().any(char::is_control)
            }) else {
                self.incomplete = true;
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
                .map(compact_schema)
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            let read_only_hint = item
                .get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            self.tools.push(McpToolInfo {
                server: server.to_owned(),
                name: name.to_owned(),
                description,
                input_schema,
                read_only_hint,
            });
        }
        let next = match result.get("nextCursor") {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::String(cursor)) if cursor.is_empty() => return Ok(None),
            Some(Value::String(cursor)) => cursor,
            _ => {
                self.incomplete = true;
                return Ok(None);
            }
        };
        if last_page || self.tools.len() >= MAX_CACHED_TOOLS_PER_SERVER {
            self.incomplete = true;
            return Ok(None);
        }
        Ok(Some(next.clone()))
    }
}

/// Show exact alternative names only. Never invent a shortened tool name,
/// repeat a schema already returned or echo arbitrary remote prose as a hint.
/// Candidates are ranked by token overlap with the query (split on
/// non-alphanumerics) so a zero-match miss still surfaces the closest real
/// names first instead of arbitrary catalog order.
fn other_names(
    catalogs: &[Arc<ToolCatalog>],
    returned: &[McpToolInfo],
    tokens: &[String],
) -> BTreeMap<String, Vec<String>> {
    let tools: Vec<&[McpToolInfo]> = catalogs
        .iter()
        .map(|catalog| catalog.tools.as_slice())
        .collect();
    other_names_for(&tools, returned, tokens)
}

pub(crate) fn other_names_for(
    catalogs: &[&[McpToolInfo]],
    returned: &[McpToolInfo],
    tokens: &[String],
) -> BTreeMap<String, Vec<String>> {
    let parts: Vec<String> = tokens
        .iter()
        .flat_map(|token| {
            token
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|part| !part.is_empty())
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>()
        })
        .collect();
    let mut hints = BTreeMap::<String, Vec<String>>::new();
    let mut bytes = 2; // JSON object braces
    for tools in catalogs {
        let mut ranked: Vec<(usize, usize, &McpToolInfo)> = tools
            .iter()
            .enumerate()
            .map(|(index, tool)| {
                let haystack = format!("{} {} {}", tool.server, tool.name, tool.description)
                    .to_ascii_lowercase();
                let score = parts
                    .iter()
                    .filter(|part| haystack.contains(part.as_str()))
                    .count();
                (score, index, tool)
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        for (_, _, tool) in ranked {
            let names = hints.get(&tool.server);
            if names.is_some_and(|values| values.len() == MAX_OTHER_NAMES_PER_SERVER) {
                break;
            }
            let name = &tool.name;
            if name.len() > 256
                || !name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
                || returned
                    .iter()
                    .any(|t| t.server == tool.server && t.name == *name)
                || names.is_some_and(|values| values.contains(name))
            {
                continue;
            }
            // Validated server names have no control characters: escaping
            // quotes and backslashes can at most double their byte length.
            let key_bytes = if names.is_none() {
                2 * tool.server.len() + 6
            } else {
                0
            };
            let cost = key_bytes + name.len() + 3; // quotes and comma
            if bytes + cost <= MAX_OTHER_NAMES_BYTES {
                bytes += cost;
                hints
                    .entry(tool.server.clone())
                    .or_default()
                    .push(name.clone());
            }
        }
    }
    hints
}

#[derive(Default)]
struct ServerState {
    session_id: Option<String>,
    initialized: bool,
    tools: Option<Arc<ToolCatalog>>,
    /// Session identity generation, bumped only on reset/rotation.
    /// Catalog invalidation does not touch it, so a catalog-only change
    /// can never make a legitimate rotation from a still-live session
    /// look stale (and vice versa).
    session_generation: u64,
    /// Catalog generation, bumped on invalidation, rotation, and reset.
    /// Discovery captures both and refuses to publish into either newer
    /// generation.
    catalog_generation: u64,
}

impl ServerState {
    /// Forget everything tied to the current session, keeping both
    /// generations monotonic so late publishers can tell they are stale.
    fn reset(&mut self) {
        let session_generation = self.session_generation + 1;
        let catalog_generation = self.catalog_generation + 1;
        *self = Self::default();
        self.session_generation = session_generation;
        self.catalog_generation = catalog_generation;
    }

    /// Adopt a session id from a regular (non-initialize) response. An
    /// absent header (`None`) preserves the existing session — servers may
    /// legitimately send the SID only during initialize. An explicitly new
    /// id is a rotation: catalog invalidated, both generations bumped.
    /// (The initialize handshake assigns a first SID directly, before any
    /// catalog exists; replacements go through this path.)
    fn apply_session_id(&mut self, new_sid: Option<String>) {
        let Some(new) = new_sid else {
            return;
        };
        if self.session_id.as_deref() == Some(new.as_str()) {
            return;
        }
        self.session_id = Some(new);
        self.initialized = false;
        self.tools = None;
        self.session_generation += 1;
        self.catalog_generation += 1;
    }

    /// Apply a response's session id only when the state has not moved
    /// since the attempt departed (same session id and generation). A
    /// late response from session A must never reinstall A over B.
    fn apply_response_session_id(
        &mut self,
        captured_sid: Option<&str>,
        captured_session_generation: u64,
        new_sid: Option<String>,
    ) {
        if self.session_generation != captured_session_generation
            || self.session_id.as_deref() != captured_sid
        {
            return;
        }
        self.apply_session_id(new_sid);
    }

    /// Invalidate the cached catalog (e.g. the server announced
    /// `notifications/tools/list_changed`): the next qualification peek
    /// finds nothing until rediscovery repopulates under the new catalog
    /// generation. Session identity is untouched.
    fn invalidate_catalog(&mut self) {
        self.tools = None;
        self.catalog_generation += 1;
    }
}

/// Publish a freshly discovered catalog only if both generations
/// captured before discovery are still current. A reset, rotation, or
/// catalog invalidation during the fetch discards the late catalog
/// instead of installing session-A state under session B.
fn publish_catalog(
    state: &mut ServerState,
    captured: Generations,
    catalog: Arc<ToolCatalog>,
) -> Result<Arc<ToolCatalog>, String> {
    if state.session_generation != captured.session || state.catalog_generation != captured.catalog
    {
        return Err("catalog discarded: session generation changed during discovery".into());
    }
    state.tools = Some(catalog.clone());
    Ok(catalog)
}

/// Passive catalog peek for qualification decisions: never waits on the
/// state lock (which initialization may hold across network calls) and
/// never triggers discovery. Contention reads as absent — conservative.
fn peek_catalog(entry: &ServerEntry) -> Option<Arc<ToolCatalog>> {
    // A sighted-but-unapplied list_changed blocks qualification outright:
    // the flag is set lock-free by the transport the moment the
    // notification is decoded, and cleared only after invalidation.
    if entry.list_changed_pending.load(Ordering::Acquire) {
        return None;
    }
    entry
        .state
        .try_lock()
        .ok()
        .and_then(|guard| guard.tools.clone())
}

/// Apply a transport-reported `tools/list_changed` sighting: invalidate
/// the cached catalog under the state lock. Called by rpc callers after
/// the send returns (success or failure) — never from the transport,
/// which may be running under a caller-held lock.
/// Consume a sighted list_changed under an already-held state lock
/// (handshake and discovery entry/publish paths). Synchronous: no await
/// between swap and invalidation, so nothing can be lost in between.
fn consume_pending_list_changed(state: &mut ServerState, entry: &ServerEntry) {
    if entry.list_changed_pending.swap(false, Ordering::AcqRel) {
        state.invalidate_catalog();
    }
}

async fn apply_pending_list_changed(entry: &ServerEntry) {
    // Cancellation-safe: the flag is only cleared after the lock is held
    // and invalidation applied, so a dropped future leaves it set (peeks
    // stay blocked, fail-closed) for the next caller to apply.
    if !entry.list_changed_pending.load(Ordering::Acquire) {
        return;
    }
    let mut guard = entry.state.lock().await;
    consume_pending_list_changed(&mut guard, entry);
}

/// Discovery publication under lock: consume any sighted-but-unapplied
/// invalidation first (bumping the catalog generation past the fetched
/// pair if one landed mid-discovery), then publish if still current.
fn publish_discovered(
    state: &mut ServerState,
    entry: &ServerEntry,
    captured: Generations,
    catalog: Arc<ToolCatalog>,
) -> Result<Arc<ToolCatalog>, String> {
    consume_pending_list_changed(state, entry);
    publish_catalog(state, captured, catalog)
}

struct ServerEntry {
    config: ValidatedServer,
    state: Mutex<ServerState>,
    // Only discovery waits here. Calls still use the short-lived state lock.
    discovery: Mutex<()>,
    next_id: AtomicU64,
    // Set by the transport (lock-free) when a stream carried
    // notifications/tools/list_changed; the rpc caller applies the
    // invalidation under the state lock after the send returns, on both
    // success and failure paths. The transport itself never locks state.
    list_changed_pending: AtomicBool,
}

impl ServerEntry {
    fn new(config: ValidatedServer) -> Self {
        Self {
            config,
            state: Mutex::new(ServerState::default()),
            discovery: Mutex::new(()),
            next_id: AtomicU64::new(1),
            list_changed_pending: AtomicBool::new(false),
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

    pub(crate) fn from_validated_servers(
        valid: BTreeMap<String, ValidatedServer>,
    ) -> Result<Self, String> {
        Self::from_validated_servers_preserving(valid, None)
    }

    /// Construct a hub from validated servers, reusing unchanged server entries
    /// (preserving live `mcp-session-id`, cached tool catalog, and generation
    /// counters) and the shared HTTP client from `previous` whenever a server's
    /// validated configuration is identical.
    pub fn from_validated_servers_preserving(
        servers: BTreeMap<String, ValidatedServer>,
        previous: Option<&Self>,
    ) -> Result<Self, String> {
        let client = match previous {
            Some(prev) => prev.client.clone(),
            None => reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
                .build()
                .map_err(|err| format!("failed to build MCP HTTP client: {err}"))?,
        };
        let servers = servers
            .into_iter()
            .map(|(name, cfg)| {
                let entry = previous
                    .and_then(|prev| prev.servers.get(&name))
                    .filter(|prev_entry| prev_entry.config == cfg)
                    .map(Arc::clone)
                    .unwrap_or_else(|| Arc::new(ServerEntry::new(cfg)));
                (name, entry)
            })
            .collect();
        Ok(Self { client, servers })
    }

    /// Sorted names of configured Streamable HTTP servers.
    pub fn server_names(&self) -> Vec<String> {
        self.servers.keys().cloned().collect()
    }

    /// Whether this hub owns the named server.
    pub fn has_server(&self, name: &str) -> bool {
        self.servers.contains_key(name.trim())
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
        let server_filter = server_filter.map(str::trim).filter(|s| !s.is_empty());
        let target_entries: Vec<Arc<ServerEntry>> = if let Some(filter) = server_filter {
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

        let mut catalogs = Vec::new();
        let mut server_errors = BTreeMap::new();
        let discoveries =
            futures_util::future::join_all(target_entries.iter().map(|entry| async move {
                (
                    entry.config.name.clone(),
                    self.list_tools_cached(entry).await,
                )
            }))
            .await;
        for (name, outcome) in discoveries {
            match outcome {
                Ok(catalog) => catalogs.push(catalog),
                Err(err) => {
                    server_errors.insert(name, err);
                }
            }
        }

        let mut matches: Vec<_> = catalogs
            .iter()
            .flat_map(|catalog| &catalog.tools)
            .filter_map(|tool| match_rank(tool, &tokens).map(|rank| (rank, tool)))
            .collect();
        matches.sort_by_key(|(rank, _)| *rank);
        let total_matched = matches.len();
        let tools: Vec<_> = matches
            .into_iter()
            .take(MAX_SEARCH_RESULTS)
            .map(|(_, tool)| compact_tool_info(tool))
            .collect();
        let catalog_tools_seen = catalogs
            .iter()
            .map(|catalog| catalog.tools.len())
            .sum::<usize>();
        let catalog_complete =
            server_errors.is_empty() && catalogs.iter().all(|catalog| !catalog.incomplete);
        let other_tool_names = other_names(&catalogs, &tools, &tokens);
        let omitted_tool_names = catalog_tools_seen
            - tools.len()
            - other_tool_names.values().map(Vec::len).sum::<usize>();
        Ok(McpSearchOutput {
            configured_servers: configured,
            server_filter: server_filter.map(str::to_owned),
            catalog_complete,
            catalog_tools_seen,
            total_matched,
            truncated: total_matched > MAX_SEARCH_RESULTS,
            tools,
            other_tool_names,
            omitted_tool_names,
            server_errors,
        })
    }

    /// Capture a passive read-only qualification snapshot for the batch
    /// abort rule. No discovery lock and no network: it only peeks the
    /// already-cached catalog and requires all of — the server is one this
    /// hub was configured with by the operator *and* that server entry sets
    /// `trustReadOnlyHints` (MCP annotations are untrusted by default; the
    /// operator's explicit opt-in is the trust decision), the catalog is
    /// cached and complete, exactly one entry carries the tool name, and
    /// that entry's `readOnlyHint` is explicitly true. Absent, incomplete
    /// or ambiguous catalogs never qualify: callers must treat an
    /// unqualified remote tool as a possible mutation whose failure
    /// invalidates dependent local work. Revalidate the snapshot after the
    /// call with [`ReadOnlySnapshot::still_qualifies`].
    pub async fn read_only_snapshot(&self, server: &str, tool: &str) -> ReadOnlySnapshot {
        let Some(entry) = self.servers.get(server.trim()) else {
            return ReadOnlySnapshot {
                catalog: None,
                qualified: false,
            };
        };
        let catalog = peek_catalog(entry);
        let qualified = entry.config.trust_read_only_hints
            && catalog.as_ref().is_some_and(|catalog| {
                !catalog.incomplete && {
                    let mut matches = catalog.tools.iter().filter(|info| info.name == tool.trim());
                    matches.next().is_some_and(|info| info.read_only_hint)
                        && matches.next().is_none()
                }
            });
        ReadOnlySnapshot { catalog, qualified }
    }

    /// Fresh-peek form of [`McpHttpHub::read_only_snapshot`]: whether the
    /// named remote tool qualifies right now.
    pub async fn tool_read_only(&self, server: &str, tool: &str) -> bool {
        self.read_only_snapshot(server, tool).await.qualified()
    }

    /// Invoke a tool on a named configured Streamable HTTP MCP server,
    /// applying bounded output caps and untrusted-data redaction/framing.
    pub async fn call_tool(
        &self,
        server: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<McpCallOutput, McpCallError> {
        let not_sent = |message: String| McpCallError {
            message,
            dispatch: RemoteDispatch::NotSent,
        };
        let server = server.trim();
        let tool = tool.trim();
        if server.is_empty() {
            return Err(not_sent("missing non-empty 'server' argument".to_owned()));
        }
        if tool.is_empty() {
            return Err(not_sent("missing non-empty 'tool' argument".to_owned()));
        }
        let Some(entry) = self.servers.get(server) else {
            return Err(not_sent(format!(
                "unknown MCP server '{server}'; configured servers: {}",
                self.server_names().join(", ")
            )));
        };
        let args = if arguments.is_null() {
            json!({})
        } else if arguments.is_object() {
            arguments
        } else {
            return Err(not_sent("'arguments' must be a JSON object".to_owned()));
        };

        let timeout = call_timeout_for_tool(&entry.config, tool);
        let (result, _, _) = self
            .rpc_with_session(
                entry,
                "tools/call",
                json!({
                    "name": tool,
                    "arguments": args,
                }),
                timeout,
                MAX_HTTP_RESPONSE_BYTES,
                None,
            )
            .await
            .map_err(|err| McpCallError {
                dispatch: dispatch_for_send_error(&err),
                message: err.to_string(),
            })?;

        // The MCP result itself must be structurally a call result: an
        // object with a `content` array of typed blocks and, when present,
        // a boolean isError (and object structuredContent). Anything else
        // is an invalid remote response — Unknown, never success.
        if !valid_call_result(&result) {
            return Err(McpCallError {
                message: "invalid MCP tools/call result".to_owned(),
                dispatch: RemoteDispatch::Unknown,
            });
        }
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
            dispatch: RemoteDispatch::Responded,
        })
    }

    async fn list_tools_cached(
        &self,
        entry: &Arc<ServerEntry>,
    ) -> Result<Arc<ToolCatalog>, String> {
        let _discovery = entry.discovery.lock().await;
        let captured_generations = {
            let mut guard = entry.state.lock().await;
            // A sighted-but-unapplied list_changed invalidates here too:
            // never hand back a catalog the server already superseded.
            consume_pending_list_changed(&mut guard, entry);
            if let Some(cached) = &guard.tools {
                return Ok(cached.clone());
            }
            Generations {
                session: guard.session_generation,
                catalog: guard.catalog_generation,
            }
        };

        let mut catalog = ToolCatalog::default();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut remaining = MAX_CATALOG_BYTES;
        let timeout = Duration::from_secs(
            entry
                .config
                .startup_timeout_seconds
                .unwrap_or(DEFAULT_CALL_TIMEOUT_SECS),
        );
        // Generations of the attempt that actually produced each page,
        // returned by the rpc layer. Every page must agree on the whole
        // pair — a page fetched under a superseded pair is never adopted
        // by re-reading current state after the fact.
        let mut page_generations: Option<Generations> = None;

        for page in 0..MAX_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let (result, bytes, attempt_generations) = self
                .rpc_with_session(
                    entry,
                    "tools/list",
                    params,
                    timeout,
                    remaining,
                    page_generations,
                )
                .await
                .map_err(|err| err.to_string())?;
            match page_generations {
                Some(previous) if previous != attempt_generations => {
                    return Err(
                        "catalog discarded: session generation changed during discovery".into(),
                    );
                }
                _ => page_generations = Some(attempt_generations),
            }
            remaining -= bytes;
            cursor =
                catalog.append_page(&entry.config.name, &result, page + 1 == MAX_LIST_PAGES)?;
            let Some(next) = &cursor else { break };
            if remaining == 0 || !seen.insert(next.clone()) {
                catalog.incomplete = true;
                break;
            }
        }

        let catalog = Arc::new(catalog);
        let mut guard = entry.state.lock().await;
        // A list_changed sighted during discovery (e.g. by a concurrent
        // call whose applier was cancelled) must defeat publication:
        // publish_discovered consumes it first, bumping the catalog
        // generation past the pair this discovery was fetched under.
        publish_discovered(
            &mut guard,
            entry,
            page_generations.unwrap_or(captured_generations),
            catalog,
        )
    }

    /// Returns the session identity atomically: the (session_id,
    /// generation) pair captured under the same lock hold that performed
    /// the handshake, so callers send, apply responses, and reset against
    /// exactly the identity they departed with — no second acquisition.
    async fn ensure_initialized(
        &self,
        entry: &Arc<ServerEntry>,
        timeout: Duration,
    ) -> Result<(Option<String>, Generations), String> {
        let mut guard = entry.state.lock().await;
        consume_pending_list_changed(&mut guard, entry);
        if guard.initialized {
            return Ok((
                guard.session_id.clone(),
                Generations {
                    session: guard.session_generation,
                    catalog: guard.catalog_generation,
                },
            ));
        }

        // An expired SID presented during the handshake resets state and
        // retries once without a SID (MCP session management), all under
        // this same lock hold; the transport never locks state itself.
        for attempt in 0..2 {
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
            let send_result = self
                .send_jsonrpc(
                    entry,
                    &init_body,
                    Some(init_id),
                    guard.session_id.as_deref(),
                    timeout,
                    MAX_HTTP_RESPONSE_BYTES,
                )
                .await;
            consume_pending_list_changed(&mut guard, entry);
            let (resp_val, new_sid, _) = match send_result {
                Ok(tuple) => tuple,
                Err(SendError::StaleSession(_)) if guard.session_id.is_some() && attempt == 0 => {
                    guard.reset();
                    continue;
                }
                Err(err) => {
                    return Err(format!(
                        "MCP initialize failed for '{}': {err}",
                        entry.config.name
                    ));
                }
            };
            extract_jsonrpc_result(resp_val)?;
            if let Some(sid) = new_sid {
                if guard.session_id.is_none() {
                    // Initial attribution during the handshake: no catalog
                    // can be captured yet, and bumping generations here
                    // would stale every in-flight discovery capture.
                    guard.session_id = Some(sid);
                } else {
                    guard.apply_session_id(Some(sid));
                }
            }

            // Send notifications/initialized. Other failures stay
            // best-effort, but a 404 with the just-assigned SID is the
            // documented expiry signal: reset and re-initialize without
            // a SID inside the same retry budget instead of declaring
            // the dead session initialized.
            let notif_body = json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            });
            match self
                .send_notification(entry, &notif_body, guard.session_id.as_deref(), timeout)
                .await
            {
                Ok(()) => {}
                Err(SendError::StaleSession(_)) => {
                    // Every expiry resets; only the first attempt retries.
                    // A second expiry fails the handshake here — the dead
                    // session is never declared initialized, and no
                    // business method is sent under it.
                    let had_sid = guard.session_id.is_some();
                    guard.reset();
                    if attempt == 0 && had_sid {
                        continue;
                    }
                    return Err(format!(
                        "MCP initialize failed for '{}': session expired during initialization",
                        entry.config.name
                    ));
                }
                Err(_) => {}
            }

            guard.initialized = true;
            return Ok((
                guard.session_id.clone(),
                Generations {
                    session: guard.session_generation,
                    catalog: guard.catalog_generation,
                },
            ));
        }
        Err(format!(
            "MCP initialize failed for '{}' after session retry",
            entry.config.name
        ))
    }

    async fn rpc_with_session(
        &self,
        entry: &Arc<ServerEntry>,
        method: &str,
        params: Value,
        timeout: Duration,
        response_limit: usize,
        expected_generation: Option<Generations>,
    ) -> Result<(Value, usize, Generations), SendError> {
        // Once any attempt has been sent, a later initialization failure
        // must not downgrade the outcome to not_sent: the first send may
        // already have engaged the server.
        let mut sent = false;
        let init_timeout = startup_timeout_for_server(&entry.config);
        for attempt in 0..2 {
            // The (sid, generation) pair comes atomically from the
            // handshake lock hold and is used for sends, response
            // application, resets, and the returned attempt generation.
            let (sid, captured_generations) = self
                .ensure_initialized(entry, init_timeout)
                .await
                .map_err(|err| {
                    if sent {
                        SendError::Transport(err)
                    } else {
                        SendError::NotSent(err)
                    }
                })?;
            let captured_sid = sid.clone();
            // Paginated discovery: never send a page (or its cursor) under
            // a generation other than the one that produced the previous
            // page. The publication check below remains as backstop.
            if let Some(expected) = expected_generation {
                if captured_generations != expected {
                    return Err(SendError::StaleSession(
                        "catalog generation changed during discovery".into(),
                    ));
                }
            }
            sent = true;
            let id = entry.alloc_id();
            let body = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            });
            let send_outcome = self
                .send_jsonrpc(
                    entry,
                    &body,
                    Some(id),
                    sid.as_deref(),
                    timeout,
                    response_limit,
                )
                .await;
            match send_outcome {
                Ok((resp_val, new_sid, bytes)) => {
                    // One transition under one lock: verify the departure
                    // identity, apply any SID rotation, then apply a
                    // sighted list_changed invalidation — rotation is
                    // never rejected merely because the same response also
                    // announced a catalog change.
                    {
                        let mut guard = entry.state.lock().await;
                        guard.apply_response_session_id(
                            captured_sid.as_deref(),
                            captured_generations.session,
                            new_sid,
                        );
                        consume_pending_list_changed(&mut guard, entry);
                    }
                    return Ok((
                        extract_jsonrpc_result(resp_val).map_err(SendError::Responded)?,
                        bytes,
                        captured_generations,
                    ));
                }
                Err(SendError::StaleSession(stale_msg)) => {
                    apply_pending_list_changed(entry).await;
                    // Invalidate the expired session on every attempt;
                    // only the first may retry (resending under a fresh
                    // session is safe only when nothing was executed yet
                    // under a live one — an expired session never ran it).
                    {
                        let mut guard = entry.state.lock().await;
                        if guard.session_id == captured_sid {
                            guard.reset();
                        }
                    }
                    // A cursor belongs to the session that issued it. The
                    // request was sent, so this is a stale outcome, never
                    // not_sent. (Reset above is keyed on the session id —
                    // the identity the server just declared expired —
                    // while generation guards catalog publication.)
                    if method == "tools/list" && params.get("cursor").is_some() {
                        return Err(SendError::StaleSession(
                            "MCP session expired during discovery. Refresh the catalog.".into(),
                        ));
                    }
                    if attempt == 0 && captured_sid.is_some() {
                        continue;
                    }
                    let message = format!(
                        "MCP {method} failed for '{}': {stale_msg}",
                        entry.config.name
                    );
                    return Err(SendError::StaleSession(message));
                }
                Err(err) => {
                    apply_pending_list_changed(entry).await;
                    let message = format!("MCP {method} failed for '{}': {err}", entry.config.name);
                    return Err(err.with_message(message));
                }
            }
        }
        Err(if sent {
            SendError::StaleSession(format!(
                "MCP {method} failed for '{}' after session retry",
                entry.config.name
            ))
        } else {
            SendError::NotSent(format!(
                "MCP {method} failed for '{}' after session retry",
                entry.config.name
            ))
        })
    }

    async fn send_notification(
        &self,
        entry: &ServerEntry,
        body: &Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<(), SendError> {
        let req = self.build_request(entry, body, session_id)?;
        let resp = tokio::time::timeout(timeout, req.send())
            .await
            .map_err(|_| SendError::Transport(format!("HTTP request timed out after {timeout:?}")))?
            .map_err(|err| {
                SendError::Transport(format!("HTTP request failed: {}", err.without_url()))
            })?;
        let status = resp.status();
        if status.as_u16() == 404 && session_id.is_some() {
            return Err(SendError::StaleSession(format!("HTTP {status}")));
        }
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
        idle_timeout: Duration,
        response_limit: usize,
    ) -> Result<(Value, Option<String>, usize), SendError> {
        let req = self.build_request(entry, body, session_id)?;
        let mut resp = tokio::time::timeout(idle_timeout, req.send())
            .await
            .map_err(|_| {
                SendError::Transport(format!("HTTP request timed out after {idle_timeout:?}"))
            })?
            .map_err(|err| {
                SendError::Transport(format!("HTTP request failed: {}", err.without_url()))
            })?;
        let status = resp.status();
        let resp_sid = extract_session_id(resp.headers());
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();

        // Only 404 with a session id is the documented expiry signal;
        // 400/410 are plain HTTP failures and must not trigger a resend.
        if status.as_u16() == 404 && session_id.is_some() {
            return Err(SendError::StaleSession(format!("HTTP {status}")));
        }
        let limit = if status.is_success() {
            response_limit
        } else {
            MAX_HTTP_RESPONSE_BYTES.min(response_limit)
        };
        // An SSE-identified body that cannot be fully read or decoded may
        // have carried a list_changed we never saw decoded: pose the
        // pending flag (lock-free) so peeks stay blocked and the caller
        // invalidates conservatively on return.
        let sse_hint = content_type.contains("text/event-stream");
        let bytes = match read_bounded_body(&mut resp, limit, idle_timeout).await {
            Ok(bytes) => bytes,
            Err(err) => {
                if sse_hint {
                    entry.list_changed_pending.store(true, Ordering::Release);
                }
                return Err(err);
            }
        };
        if !status.is_success() {
            // A fully-read SSE error body may still have carried a
            // notification: invalidate conservatively (dispatch stays
            // Unknown via the Http classification below).
            if sse_hint {
                entry.list_changed_pending.store(true, Ordering::Release);
            }
            let preview = String::from_utf8_lossy(&bytes);
            let (snippet, _) = truncate_utf8_bytes(preview.trim(), 240);
            return Err(SendError::Http(if snippet.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status}: {snippet}")
            }));
        }

        // Preserve the raw body for SSE: trimming would destroy the
        // blank-line event terminator the strict decoder requires.
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(err) => {
                if sse_hint {
                    entry.list_changed_pending.store(true, Ordering::Release);
                }
                return Err(SendError::Decode(format!(
                    "response is not valid UTF-8: {err}"
                )));
            }
        };
        let trimmed = text.trim();
        let sse_probe = text.trim_start_matches(|c: char| {
            c == '\u{feff}' || c == ' ' || c == '\t' || c == '\n' || c == '\r'
        });
        let is_sse = content_type.contains("text/event-stream")
            || sse_probe.starts_with("data:")
            || sse_probe.starts_with("event:");
        // The transport never mutates ServerState (callers may hold its
        // lock across this call): it only reports whether the stream
        // carried a tools/list_changed notification.
        let value = if is_sse {
            let decoded = decode_sse_response(text, expected_id);
            if decoded.list_changed {
                // Lock-free handoff: the flag blocks qualification peeks
                // from this moment, and the rpc caller applies the
                // invalidation after this send returns, even if the
                // envelope validation below then fails.
                entry.list_changed_pending.store(true, Ordering::Release);
            }
            let Some(value) = decoded.value else {
                return Err(SendError::Decode(
                    "SSE stream contained no matching JSON-RPC response".into(),
                ));
            };
            value
        } else {
            serde_json::from_str::<Value>(trimmed)
                .map_err(|err| SendError::Decode(format!("invalid JSON-RPC response: {err}")))?
        };
        validate_response_envelope(&value, expected_id)?;
        Ok((value, resp_sid, bytes.len()))
    }

    fn build_request(
        &self,
        entry: &ServerEntry,
        body: &Value,
        session_id: Option<&str>,
    ) -> Result<reqwest::RequestBuilder, SendError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        for (k, v) in &entry.config.headers {
            // The session header is owned by the session manager alone:
            // a configured copy must never survive a reset (or leak into
            // a sessionless initialize), whatever its casing.
            if k.as_str().eq_ignore_ascii_case(MCP_SESSION_ID_HEADER) {
                continue;
            }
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
            .headers(headers)
            .json(body))
    }
}

#[derive(Debug)]
enum SendError {
    /// Certain failure before the request method was sent (validation or
    /// initialization). A stale-session rejection is not this: the request
    /// was sent, so it classifies as Unknown.
    NotSent(String),
    /// A response was obtained (including a JSON-RPC error object).
    Responded(String),
    Transport(String),
    StaleSession(String),
    Http(String),
    Decode(String),
}

/// Structural validation of a JSON-RPC response envelope before any
/// dispatch classification: a JSON-RPC 2.0 object, correlated by id when
/// one is expected, carrying exactly one of `result`/`error`, where an
/// error is an object with integer `code` and string `message`. Anything
/// else (missing members, both present, a server request interleaved with
/// the same numeric id) is a decode failure — `Unknown`, never `Responded`.
fn validate_response_envelope(value: &Value, expected_id: Option<u64>) -> Result<(), SendError> {
    let invalid = || SendError::Decode("invalid JSON-RPC response envelope".into());
    let Some(obj) = value.as_object() else {
        return Err(invalid());
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(invalid());
    }
    if expected_id.is_some() && obj.get("id").and_then(Value::as_u64) != expected_id {
        return Err(SendError::Decode("MCP response ID mismatch".into()));
    }
    let has_result = obj.contains_key("result");
    let has_error = obj.contains_key("error");
    if has_result == has_error {
        return Err(invalid());
    }
    if has_error {
        let Some(error) = obj.get("error").and_then(Value::as_object) else {
            return Err(invalid());
        };
        if error.get("code").and_then(Value::as_i64).is_none()
            || error.get("message").and_then(Value::as_str).is_none()
        {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Structural MCP CallToolResult validation: an object with a `content`
/// array whose blocks carry the fields their `type` requires, an optional
/// boolean `isError`, and optional object `structuredContent`.
fn valid_call_result(result: &Value) -> bool {
    let Some(obj) = result.as_object() else {
        return false;
    };
    if obj.get("isError").is_some_and(|value| !value.is_boolean()) {
        return false;
    }
    if obj
        .get("structuredContent")
        .is_some_and(|value| !value.is_object())
    {
        return false;
    }
    let Some(content) = obj.get("content").and_then(Value::as_array) else {
        return false;
    };
    content.iter().all(|block| {
        let Some(block) = block.as_object() else {
            return false;
        };
        match block.get("type").and_then(Value::as_str) {
            Some("text") => block.get("text").is_some_and(Value::is_string),
            Some("image" | "audio") => {
                block.get("data").is_some_and(Value::is_string)
                    && block.get("mimeType").is_some_and(Value::is_string)
            }
            Some("resource") => block.get("resource").is_some_and(|resource| {
                resource.get("uri").is_some_and(Value::is_string)
                    && (resource.get("text").is_some_and(Value::is_string)
                        || resource.get("blob").is_some_and(Value::is_string))
            }),
            Some("resource_link") => {
                block.get("uri").is_some_and(Value::is_string)
                    && block.get("name").is_some_and(Value::is_string)
            }
            _ => false,
        }
    })
}

/// Classify a failed send for the dispatch state. `Responded` is reserved
/// for correlated, valid responses (a JSON-RPC error object whose id was
/// verified by the transport); undecodable or uncorrelated bodies are
/// `Unknown`, as is a stale-session rejection (the request was sent).
fn dispatch_for_send_error(err: &SendError) -> RemoteDispatch {
    match err {
        SendError::NotSent(_) => RemoteDispatch::NotSent,
        SendError::Responded(_) => RemoteDispatch::Responded,
        SendError::Decode(_)
        | SendError::StaleSession(_)
        | SendError::Transport(_)
        | SendError::Http(_) => RemoteDispatch::Unknown,
    }
}

impl SendError {
    fn with_message(self, message: String) -> Self {
        match self {
            Self::NotSent(_) => Self::NotSent(message),
            Self::Responded(_) => Self::Responded(message),
            Self::Transport(_) => Self::Transport(message),
            Self::StaleSession(_) => Self::StaleSession(message),
            Self::Http(_) => Self::Http(message),
            Self::Decode(_) => Self::Decode(message),
        }
    }
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSent(s)
            | Self::Responded(s)
            | Self::Transport(s)
            | Self::StaleSession(s)
            | Self::Http(s)
            | Self::Decode(s) => f.write_str(s),
        }
    }
}

async fn read_bounded_body(
    resp: &mut reqwest::Response,
    limit: usize,
    idle_timeout: Duration,
) -> Result<Vec<u8>, SendError> {
    if resp.content_length().is_some_and(|len| len > limit as u64) {
        return Err(SendError::Decode(format!(
            "MCP HTTP response exceeded {limit} byte limit"
        )));
    }
    let hard_cap = idle_timeout
        .saturating_mul(4)
        .min(Duration::from_secs(MAX_STREAM_WALL_TIMEOUT_SECS));
    let hard_deadline = tokio::time::Instant::now() + hard_cap;
    let mut buf = Vec::new();
    loop {
        let remaining = hard_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(SendError::Transport(format!(
                "MCP HTTP stream exceeded maximum wall-clock timeout ({hard_cap:?})"
            )));
        }
        let wait = idle_timeout.min(remaining);
        let chunk = tokio::time::timeout(wait, resp.chunk())
            .await
            .map_err(|_| {
                if wait < idle_timeout {
                    SendError::Transport(format!(
                        "MCP HTTP stream exceeded maximum wall-clock timeout ({hard_cap:?})"
                    ))
                } else {
                    SendError::Transport(format!(
                        "MCP HTTP response stream timed out after {idle_timeout:?} of inactivity"
                    ))
                }
            })?
            .map_err(|err| {
                SendError::Transport(format!(
                    "failed reading response body: {}",
                    err.without_url()
                ))
            })?;
        let Some(chunk) = chunk else {
            break;
        };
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

/// Outcome of decoding one SSE response stream: the correlated response
/// value plus whether the stream carried a `notifications/tools/list_changed`
/// notification anywhere (before or after the response event).
#[derive(Debug, Clone, PartialEq)]
pub struct SseOutcome {
    pub value: Value,
    pub list_changed: bool,
}

/// Lossless decode result: a matching response may be absent (caller
/// decides the error), but a `tools/list_changed` sighting is never lost,
/// even when the response that followed it was invalid.
#[derive(Debug, Clone, PartialEq)]
pub struct SseDecode {
    pub value: Option<Value>,
    pub list_changed: bool,
}

/// The single SSE event interpretation pass: joins multi-line `data:`
/// fields per event (SSE spec), records `tools/list_changed` notifications,
/// skips server-initiated requests/notifications (even one interleaved
/// with the same numeric id as our request), and selects the first
/// correlated response envelope.
pub fn decode_sse_response(body: &str, expected_id: Option<u64>) -> SseDecode {
    fn process_member(
        val: &Value,
        expected_id: Option<u64>,
        found: &mut Option<Value>,
        fallback: &mut Option<Value>,
        list_changed: &mut bool,
    ) {
        if val.get("method").and_then(Value::as_str) == Some("notifications/tools/list_changed") {
            *list_changed = true;
        }
        // Requests and notifications are never our response, even when a
        // server request reuses the same numeric id: keep scanning.
        if val.get("method").is_some() {
            return;
        }
        if let Some(exp) = expected_id {
            if found.is_none() && val.get("id").and_then(Value::as_u64) == Some(exp) {
                *found = Some(val.clone());
            }
            return;
        }
        // Without an expected id the final result/error event wins.
        if val.get("result").is_some() || val.get("error").is_some() {
            *fallback = Some(val.clone());
        }
    }

    fn process_event(
        payload: &str,
        expected_id: Option<u64>,
        found: &mut Option<Value>,
        fallback: &mut Option<Value>,
        list_changed: &mut bool,
    ) {
        let trimmed = payload.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };
        // JSON-RPC batches arrive as one payload holding many members;
        // notifications may sit before or after our response inside it.
        match val.as_array() {
            Some(members) => {
                for member in members {
                    process_member(member, expected_id, found, fallback, list_changed);
                }
            }
            None => process_member(&val, expected_id, found, fallback, list_changed),
        }
    }

    // Full traversal: the first correlated response is memorized, but the
    // scan continues to the end of the stream so a list_changed
    // notification after it is never missed. SSE framing is honored
    // strictly: a leading BOM is stripped, all three line terminators
    // (CRLF, LF, CR) split lines, and an event is only dispatched on its
    // terminating blank line — trailing unterminated data at EOF is
    // discarded, never promoted to a response.
    let without_bom = body.strip_prefix('\u{feff}').unwrap_or(body);
    let normalized = without_bom.replace("\r\n", "\n").replace('\r', "\n");
    let mut data_lines: Vec<String> = Vec::new();
    let mut found: Option<Value> = None;
    let mut fallback: Option<Value> = None;
    let mut list_changed = false;
    for line in normalized.lines() {
        if line.is_empty() {
            if !data_lines.is_empty() {
                let payload = data_lines.join("\n");
                data_lines.clear();
                process_event(
                    &payload,
                    expected_id,
                    &mut found,
                    &mut fallback,
                    &mut list_changed,
                );
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
        }
    }
    // Leftover data_lines form an unterminated final event: discarded.
    SseDecode {
        value: found.or(fallback),
        list_changed,
    }
}

/// Strict form of [`decode_sse_response`]: a missing correlated response
/// is an error (the `list_changed` sighting is dropped here, so transport
/// callers that must not lose it use the lossless decoder directly).
pub fn parse_sse_response(body: &str, expected_id: Option<u64>) -> Result<SseOutcome, String> {
    let decoded = decode_sse_response(body, expected_id);
    match decoded.value {
        Some(value) => Ok(SseOutcome {
            value,
            list_changed: decoded.list_changed,
        }),
        None => Err(if expected_id.is_some() {
            "SSE stream contained no matching JSON-RPC response".to_owned()
        } else {
            "SSE stream contained no JSON-RPC response".to_owned()
        }),
    }
}

/// Parse a `text/event-stream` response body for the JSON-RPC response matching
/// `expected_id` (or the final JSON-RPC result/error event).
pub fn parse_sse_jsonrpc(body: &str, expected_id: Option<u64>) -> Result<Value, String> {
    parse_sse_response(body, expected_id).map(|outcome| outcome.value)
}

fn extract_jsonrpc_result(mut resp: Value) -> Result<Value, String> {
    if let Some(err) = resp.get("error") {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown MCP error");
        return Err(format!("MCP error ({code}): {message}"));
    }
    resp.get_mut("result")
        .map(Value::take)
        .ok_or_else(|| "Missing MCP result".to_owned())
}

fn call_timeout_for_tool(server: &ValidatedServer, tool: &str) -> Duration {
    if let Some(secs) = server.timeout_seconds {
        return Duration::from_secs(secs);
    }
    let lower = tool.to_ascii_lowercase();
    if lower.contains("research") || lower.contains("deep_search") {
        Duration::from_secs(LONG_CALL_TIMEOUT_SECS)
    } else {
        Duration::from_secs(DEFAULT_CALL_TIMEOUT_SECS)
    }
}

fn startup_timeout_for_server(server: &ValidatedServer) -> Duration {
    Duration::from_secs(
        server
            .startup_timeout_seconds
            .unwrap_or(DEFAULT_STARTUP_TIMEOUT_SECS),
    )
}

/// Keep conjunctive matching. Rank identifiers before prose, preserving
/// server order for equally relevant matches and unfiltered browsing.
pub(crate) fn match_rank(tool: &McpToolInfo, tokens: &[String]) -> Option<u8> {
    if tokens.is_empty() {
        return Some(0);
    }
    if tokens.len() == 1 && tool.name.eq_ignore_ascii_case(&tokens[0]) {
        return Some(0);
    }
    let name = tool.name.to_ascii_lowercase();
    let server = tool.server.to_ascii_lowercase();
    let mut description = None;
    let mut rank = 1;
    for token in tokens {
        if name.contains(token) {
            continue;
        }
        if server.contains(token) {
            rank = rank.max(2);
        } else if description
            .get_or_insert_with(|| tool.description.to_ascii_lowercase())
            .contains(token)
        {
            rank = 3;
        } else {
            return None;
        }
    }
    Some(rank)
}

pub(crate) fn compact_tool_info(tool: &McpToolInfo) -> McpToolInfo {
    let mut one_line = String::new();
    for word in tool.description.split_whitespace() {
        if !one_line.is_empty() {
            one_line.push(' ');
        }
        one_line.extend(word.chars().take(MAX_DESCRIPTION_CHARS + 1));
        if one_line.len() > MAX_DESCRIPTION_CHARS * 4 {
            break;
        }
    }
    let description = truncate_chars(&one_line, MAX_DESCRIPTION_CHARS);
    let input_schema = tool.input_schema.clone();
    McpToolInfo {
        server: tool.server.clone(),
        name: tool.name.clone(),
        description,
        input_schema,
        read_only_hint: tool.read_only_hint,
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

pub(crate) fn compact_schema(schema: &Value) -> Value {
    let fits = |v: &Value| {
        serde_json::to_vec(v).is_ok_and(|bytes| bytes.len() <= MAX_COMPACT_SCHEMA_BYTES)
    };
    if fits(schema) {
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
    out.insert("x-kepik-partial".to_owned(), Value::Bool(true));
    let mut summary = Value::Object(out);
    if fits(&summary) {
        return summary;
    }
    // Even a single enum or property name can exceed the entire budget.
    // Prefer a complete argument list, then the required arguments alone.
    if let Some(properties) = summary["properties"].as_object_mut() {
        for prop in properties.values_mut().filter_map(Value::as_object_mut) {
            prop.retain(|key, _| key == "type");
        }
    }
    if fits(&summary) {
        return summary;
    }
    let mut required = json!({"type":"object","x-kepik-partial":true});
    if let Some(keys) = summary.get_mut("required") {
        required["required"] = keys.take();
        if !fits(&required) {
            required.as_object_mut().unwrap().remove("required");
            required["x-kepik-required-omitted"] = Value::Bool(true);
        }
    }
    required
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

pub(crate) fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (String, bool) {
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
                "Find external MCP tool schemas on {servers_hint}. Reuse known schemas. This cached catalog excludes built-in tools. Repeating the same query will not broaden it."
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "maxLength": 256,
                        "description": "Every whitespace-separated term must occur in the server name, tool name or description (ASCII case-insensitive substring match). Omit to browse. Prefer a known tool name."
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
            description: "Invoke a known MCP tool directly. Reuse its server, name and input schema from this session. Use mcp_search only if details are missing.".to_owned(),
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
                        "description": "Exact MCP tool name."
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

#[cfg(test)]
mod tests {
    use super::*;

    async fn cached_hub(pages: &[(&str, Value)]) -> McpHttpHub {
        cached_hub_with_trust(pages, true).await
    }

    async fn cached_hub_with_trust(pages: &[(&str, Value)], trust: bool) -> McpHttpHub {
        let servers = pages
            .iter()
            .map(|(name, _)| {
                (
                    (*name).to_owned(),
                    McpServerConfig {
                        url: Some("http://127.0.0.1:1".into()),
                        trust_read_only_hints: trust,
                        ..Default::default()
                    },
                )
            })
            .collect();
        let hub = McpHttpHub::from_servers(servers).unwrap();
        for &(name, ref page) in pages {
            let mut catalog = ToolCatalog::default();
            catalog.append_page(name, page, true).unwrap();
            hub.servers[name].state.lock().await.tools = Some(Arc::new(catalog));
        }
        hub
    }

    #[tokio::test]
    async fn exact_name_outranks_earlier_description_hits_before_top_k() {
        let mut entries: Vec<_> = (0..22)
            .map(|i| json!({"name":format!("item_{i}"),"description":"use find_page for details"}))
            .collect();
        entries.extend([
            json!({"name":"find_page_history"}),
            json!({"name":"find_page"}),
        ]);
        let hub = cached_hub(&[("docs", json!({"tools":entries}))]).await;
        let result = hub.search_tools(Some("FIND_PAGE"), None).await.unwrap();
        assert_eq!(result.total_matched, 24);
        assert!(result.catalog_complete && result.truncated);
        assert_eq!(result.tools.len(), MAX_SEARCH_RESULTS);
        assert_eq!(result.tools[0].name, "find_page");
        assert_eq!(result.tools[1].name, "find_page_history");
        assert_eq!(result.tools[2].name, "item_0");
        assert!(hub
            .search_tools(Some("find_page missing"), None)
            .await
            .unwrap()
            .tools
            .is_empty());
    }

    #[tokio::test]
    async fn read_only_hint_is_captured_only_when_explicitly_true() {
        let hub = cached_hub(&[(
            "docs",
            json!({"tools": [
                {"name":"read_page","annotations":{"readOnlyHint":true}},
                {"name":"save_page","annotations":{"readOnlyHint":false}},
                {"name":"fetch_page"}
            ]}),
        )])
        .await;
        assert!(hub.tool_read_only("docs", "read_page").await);
        assert!(!hub.tool_read_only("docs", "save_page").await);
        assert!(!hub.tool_read_only("docs", "fetch_page").await);
        assert!(!hub.tool_read_only("docs", "missing_tool").await);
        assert!(!hub.tool_read_only("missing_server", "read_page").await);
        // Contradictory homonyms are ambiguous and never qualify.
        let dup_hub = cached_hub(&[(
            "docs",
            json!({"tools": [
                {"name":"read_page","annotations":{"readOnlyHint":true}},
                {"name":"read_page","annotations":{"readOnlyHint":false}}
            ]}),
        )])
        .await;
        assert!(!dup_hub.tool_read_only("docs", "read_page").await);
        // An incomplete catalog never qualifies, even with a hinted entry.
        let incomplete = ToolCatalog {
            incomplete: true,
            tools: vec![McpToolInfo {
                server: "docs".to_owned(),
                name: "read_page".to_owned(),
                description: String::new(),
                input_schema: json!({}),
                read_only_hint: true,
            }],
        };
        let cold_hub = cached_hub(&[("docs", json!({"tools": []}))]).await;
        cold_hub.servers["docs"].state.lock().await.tools = Some(Arc::new(incomplete));
        assert!(!cold_hub.tool_read_only("docs", "read_page").await);
        // Without explicit operator trust in annotations, a hint alone
        // never qualifies.
        let untrusted_hub = cached_hub_with_trust(
            &[(
                "docs",
                json!({"tools": [
                    {"name":"read_page","annotations":{"readOnlyHint":true}}
                ]}),
            )],
            false,
        )
        .await;
        assert!(!untrusted_hub.tool_read_only("docs", "read_page").await);
        // A snapshot is bound to its catalog generation: clearing the
        // catalog (session reset) or replacing it (rediscovery) during the
        // call invalidates the qualification.
        let snap_hub = cached_hub(&[(
            "docs",
            json!({"tools": [
                {"name":"read_page","annotations":{"readOnlyHint":true}}
            ]}),
        )])
        .await;
        let snapshot = snap_hub.read_only_snapshot("docs", "read_page").await;
        assert!(snapshot.qualified());
        assert!(snapshot.still_qualifies(&snap_hub, "docs").await);
        snap_hub.servers["docs"].state.lock().await.tools = None;
        assert!(!snapshot.still_qualifies(&snap_hub, "docs").await);
        let mut replacement = ToolCatalog::default();
        replacement
            .append_page(
                "docs",
                &json!({"tools": [
                    {"name":"read_page","annotations":{"readOnlyHint":true}}
                ]}),
                true,
            )
            .unwrap();
        snap_hub.servers["docs"].state.lock().await.tools = Some(Arc::new(replacement));
        assert!(!snapshot.still_qualifies(&snap_hub, "docs").await);
        // Contention reads as unqualified, never as a wait: a qualification
        // peek must not block behind a concurrent initialization.
        let fresh_snapshot = snap_hub.read_only_snapshot("docs", "read_page").await;
        assert!(fresh_snapshot.qualified());
        let _guard = snap_hub.servers["docs"].state.lock().await;
        assert!(!fresh_snapshot.still_qualifies(&snap_hub, "docs").await);
        assert!(!snap_hub
            .read_only_snapshot("docs", "read_page")
            .await
            .qualified());
        drop(_guard);
        // A sighted-but-unapplied invalidation (e.g. the applying future
        // was cancelled) blocks qualification until it is applied under
        // the lock; applying it invalidates the catalog exactly once.
        let pending_entry = snap_hub.servers["docs"].clone();
        pending_entry
            .list_changed_pending
            .store(true, Ordering::Release);
        assert!(!snap_hub.tool_read_only("docs", "read_page").await);
        let gen_before = pending_entry.state.lock().await.catalog_generation;
        apply_pending_list_changed(&pending_entry).await;
        assert!(!pending_entry.list_changed_pending.load(Ordering::Acquire));
        assert_eq!(
            pending_entry.state.lock().await.catalog_generation,
            gen_before + 1
        );
        // A second application is a no-op: exactly one invalidation.
        apply_pending_list_changed(&pending_entry).await;
        assert_eq!(
            pending_entry.state.lock().await.catalog_generation,
            gen_before + 1
        );
        assert!(!snap_hub.tool_read_only("docs", "read_page").await);
        let found = hub
            .search_tools(Some("read_page"), Some("docs"))
            .await
            .unwrap();
        assert_eq!(found.tools.len(), 1);
        assert!(found.tools[0].read_only_hint);
    }

    #[test]
    fn session_generation_gates_catalog_publication_and_rotation() {
        let mut state = ServerState {
            session_id: Some("sid-a".into()),
            initialized: true,
            tools: Some(Arc::new(ToolCatalog::default())),
            session_generation: 7,
            catalog_generation: 3,
        };
        // Same id, and absent id (server sends SID only at initialize):
        // both preserve session, catalog, and generations.
        state.apply_session_id(Some("sid-a".into()));
        state.apply_response_session_id(Some("sid-a"), 7, None);
        assert_eq!(state.session_generation, 7);
        assert_eq!(state.catalog_generation, 3);
        assert!(state.tools.is_some() && state.initialized);
        assert_eq!(state.session_id.as_deref(), Some("sid-a"));
        // First assignment after the handshake (None -> Some via a regular
        // response) is a change of session context: catalog dropped, both
        // generations bumped.
        let mut fresh = ServerState {
            initialized: true,
            tools: Some(Arc::new(ToolCatalog::default())),
            ..Default::default()
        };
        fresh.apply_response_session_id(None, 0, Some("sid-a".into()));
        assert_eq!(fresh.session_id.as_deref(), Some("sid-a"));
        assert_eq!(fresh.session_generation, 1);
        assert_eq!(fresh.catalog_generation, 1);
        assert!(fresh.tools.is_none() && !fresh.initialized);
        // A late response from session A must not reinstall A over B.
        let mut moved = ServerState {
            session_id: Some("sid-b".into()),
            initialized: true,
            tools: Some(Arc::new(ToolCatalog::default())),
            session_generation: 8,
            catalog_generation: 4,
        };
        moved.apply_response_session_id(Some("sid-a"), 7, Some("sid-a".into()));
        assert_eq!(moved.session_id.as_deref(), Some("sid-b"));
        assert_eq!(moved.session_generation, 8);
        assert_eq!(moved.catalog_generation, 4);
        assert!(moved.tools.is_some() && moved.initialized);
        // Catalog invalidation alone does not stale a session rotation:
        // after invalidating, a still-live session's rotation applies.
        moved.invalidate_catalog();
        assert_eq!(moved.session_generation, 8);
        assert_eq!(moved.catalog_generation, 5);
        moved.apply_response_session_id(Some("sid-b"), 8, Some("sid-c".into()));
        assert_eq!(moved.session_id.as_deref(), Some("sid-c"));
        assert_eq!(moved.session_generation, 9);
        // Rotation: catalog invalidated, both generations bumped.
        state.apply_session_id(Some("sid-b".into()));
        assert_eq!(state.session_id.as_deref(), Some("sid-b"));
        assert!(state.tools.is_none() && !state.initialized);
        assert_eq!(state.session_generation, 8);
        assert_eq!(state.catalog_generation, 4);
        // Late publication is refused per-counter independently: stale
        // session only, stale catalog only, both stale — then the
        // current pair succeeds.
        let late = Arc::new(ToolCatalog::default());
        assert!(publish_catalog(
            &mut state,
            Generations {
                session: 7,
                catalog: 4
            },
            late.clone()
        )
        .is_err());
        assert!(publish_catalog(
            &mut state,
            Generations {
                session: 8,
                catalog: 3
            },
            late.clone()
        )
        .is_err());
        assert!(publish_catalog(
            &mut state,
            Generations {
                session: 7,
                catalog: 3
            },
            late
        )
        .is_err());
        assert!(state.tools.is_none());
        let current = Arc::new(ToolCatalog::default());
        assert!(publish_catalog(
            &mut state,
            Generations {
                session: 8,
                catalog: 4
            },
            current.clone()
        )
        .is_ok());
        assert!(Arc::ptr_eq(state.tools.as_ref().unwrap(), &current));
        // Reset stays monotonic on both counters.
        state.reset();
        assert_eq!(state.session_generation, 9);
        assert_eq!(state.catalog_generation, 5);
        assert!(state.tools.is_none() && state.session_id.is_none());
        // Explicit catalog invalidation drops the cache, advances only
        // the catalog generation, and leaves session identity intact.
        assert!(publish_catalog(
            &mut state,
            Generations {
                session: 9,
                catalog: 5
            },
            Arc::new(ToolCatalog::default())
        )
        .is_ok());
        state.invalidate_catalog();
        assert_eq!(state.session_generation, 9);
        assert_eq!(state.catalog_generation, 6);
        assert!(state.tools.is_none());
    }

    #[tokio::test]
    async fn ensure_fast_path_consumes_pending_invalidation() {
        let hub = cached_hub(&[("docs", json!({"tools": [{"name": "read_page"}]}))]).await;
        let entry = hub.servers["docs"].clone();
        {
            let mut guard = entry.state.lock().await;
            guard.session_id = Some("sid-a".into());
            guard.initialized = true;
        }
        let catalog_before = entry.state.lock().await.catalog_generation;
        entry.list_changed_pending.store(true, Ordering::Release);
        let (sid, pair) = hub
            .ensure_initialized(&entry, Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!(sid.as_deref(), Some("sid-a"));
        assert_eq!(pair.catalog, catalog_before + 1);
        assert!(!entry.list_changed_pending.load(Ordering::Acquire));
        assert!(entry.state.lock().await.tools.is_none());
    }

    #[tokio::test]
    async fn publish_discovered_consumes_pending_invalidation_first() {
        let hub = cached_hub(&[("docs", json!({"tools": [{"name": "read_page"}]}))]).await;
        let entry = hub.servers["docs"].clone();
        let (session, catalog) = {
            let guard = entry.state.lock().await;
            (guard.session_generation, guard.catalog_generation)
        };
        entry.list_changed_pending.store(true, Ordering::Release);
        let mut guard = entry.state.lock().await;
        let refused = publish_discovered(
            &mut guard,
            &entry,
            Generations { session, catalog },
            Arc::new(ToolCatalog::default()),
        );
        assert!(refused.is_err());
        assert!(guard.tools.is_none());
        assert_eq!(guard.catalog_generation, catalog + 1);
        assert!(!entry.list_changed_pending.load(Ordering::Acquire));
        // With nothing pending, the current pair publishes normally.
        let current = Generations {
            session: guard.session_generation,
            catalog: guard.catalog_generation,
        };
        assert!(publish_discovered(
            &mut guard,
            &entry,
            current,
            Arc::new(ToolCatalog::default())
        )
        .is_ok());
        assert!(guard.tools.is_some());
    }

    #[test]
    fn dispatch_classification_reserves_responded_for_correlated_responses() {
        assert_eq!(
            dispatch_for_send_error(&SendError::NotSent("x".into())),
            RemoteDispatch::NotSent
        );
        assert_eq!(
            dispatch_for_send_error(&SendError::Responded("x".into())),
            RemoteDispatch::Responded
        );
        // Undecodable or uncorrelated bodies (wrong id, SSE without a
        // matching response, oversized bodies) are unknown, never responded.
        assert_eq!(
            dispatch_for_send_error(&SendError::Decode("x".into())),
            RemoteDispatch::Unknown
        );
        assert_eq!(
            dispatch_for_send_error(&SendError::StaleSession("x".into())),
            RemoteDispatch::Unknown
        );
        assert_eq!(
            dispatch_for_send_error(&SendError::Transport("x".into())),
            RemoteDispatch::Unknown
        );
        assert_eq!(
            dispatch_for_send_error(&SendError::Http("x".into())),
            RemoteDispatch::Unknown
        );
    }

    #[test]
    fn response_envelope_validation_requires_correlated_well_formed_responses() {
        let ok = |value: Value| validate_response_envelope(&value, Some(7)).is_ok();
        assert!(ok(json!({"jsonrpc":"2.0","id":7,"result":{}})));
        assert!(ok(json!({"jsonrpc":"2.0","id":7,"result":null})));
        assert!(ok(
            json!({"jsonrpc":"2.0","id":7,"error":{"code":-32000,"message":"x"}})
        ));
        // Missing result and error members.
        assert!(!ok(json!({"jsonrpc":"2.0","id":7})));
        assert!(!ok(json!({"id":7})));
        // Null error is not an error object.
        assert!(!ok(json!({"jsonrpc":"2.0","id":7,"error":null})));
        // Result and error are mutually exclusive.
        assert!(!ok(
            json!({"jsonrpc":"2.0","id":7,"result":{},"error":{"code":1,"message":"x"}})
        ));
        // Wrong version, wrong id, malformed error object.
        assert!(!ok(json!({"jsonrpc":"1.0","id":7,"result":{}})));
        assert!(!ok(json!({"jsonrpc":"2.0","id":8,"result":{}})));
        assert!(!ok(json!({"jsonrpc":"2.0","id":7,"error":{"code":-32000}})));
        assert!(!ok(
            json!({"jsonrpc":"2.0","id":7,"error":{"code":"x","message":"m"}})
        ));
        // A server request interleaved with the same numeric id.
        assert!(!ok(
            json!({"jsonrpc":"2.0","id":7,"method":"ping","params":{}})
        ));
        // Non-objects.
        assert!(!ok(json!(null)));
        assert!(!ok(json!([{"jsonrpc":"2.0","id":7,"result":{}}])));
    }

    #[test]
    fn call_result_validation_requires_typed_content_blocks() {
        let ok = |value: Value| valid_call_result(&value);
        assert!(ok(json!({"content": [{"type": "text", "text": "hi"}]})));
        assert!(ok(json!({"content": []})));
        assert!(ok(
            json!({"isError": true, "content": [{"type": "text", "text": "x"}]})
        ));
        assert!(!ok(json!({})));
        assert!(!ok(json!({"content": 42})));
        assert!(!ok(json!({"content": [{"type": "text"}]})));
        assert!(!ok(json!({"content": [{"type": "image", "data": "AA=="}]})));
        assert!(ok(
            json!({"content": [{"type": "image", "data": "AA==", "mimeType": "image/png"}]})
        ));
        assert!(!ok(
            json!({"content": [{"type": "resource", "resource": {}}]})
        ));
        assert!(!ok(
            json!({"content": [{"type": "resource", "resource": {"uri": "file:///x"}}]})
        ));
        assert!(ok(
            json!({"content": [{"type": "resource", "resource": {"uri": "file:///x", "text": "hi"}}]})
        ));
        assert!(ok(
            json!({"content": [{"type": "resource", "resource": {"uri": "file:///x", "blob": "AA=="}}]})
        ));
        assert!(!ok(
            json!({"content": [{"type": "resource_link", "uri": "file:///x"}]})
        ));
        assert!(ok(
            json!({"content": [{"type": "resource_link", "uri": "file:///x", "name": "x"}]})
        ));
        assert!(!ok(json!({"content": [{"type": "mystery"}]})));
        assert!(!ok(json!({"isError": "true", "content": []})));
        assert!(!ok(json!({"content": [], "structuredContent": 42})));
        assert!(!ok(json!(null)));
    }

    #[test]
    fn sse_decoder_reports_list_changed_and_skips_interleaved_requests() {
        // Every complete event below ends with a blank line, per SSE framing.
        // Notification before the correlated response.
        let body =
            "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n\
                    data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n";
        let outcome = parse_sse_response(body, Some(7)).unwrap();
        assert!(outcome.list_changed);
        assert_eq!(outcome.value["id"], json!(7));
        // Plain response: no flag.
        let plain = "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n";
        assert!(!parse_sse_response(plain, Some(7)).unwrap().list_changed);
        // Other notifications do not set the flag.
        let other = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n\
                     data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n";
        assert!(!parse_sse_response(other, Some(7)).unwrap().list_changed);
        // Multi-line data: fields join with newline before parsing.
        let multiline = "data: {\"jsonrpc\":\"2.0\",\n\
                         data: \"method\":\"notifications/tools/list_changed\"}\n\n\
                         data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n";
        assert!(parse_sse_response(multiline, Some(7)).unwrap().list_changed);
        // A server request reusing our id is skipped; the real correlated
        // response after it still wins.
        let interleaved =
            "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\",\"params\":{}}\n\n\
                            data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"ok\":true}}\n\n";
        let outcome = parse_sse_response(interleaved, Some(7)).unwrap();
        assert_eq!(outcome.value["result"]["ok"], json!(true));
        // Request only: no matching response.
        let only = "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\",\"params\":{}}\n\n";
        assert!(parse_sse_response(only, Some(7)).is_err());
        // Notification AFTER the correlated response is still sighted:
        // the scan does not stop at the first response.
        let after = "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n\
                     data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n";
        let outcome = parse_sse_response(after, Some(7)).unwrap();
        assert!(outcome.list_changed);
        assert_eq!(outcome.value["id"], json!(7));
        // Batched payload: notification member before the response member.
        let batched = "data: [{\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"},{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}]\n\n";
        let outcome = parse_sse_response(batched, Some(7)).unwrap();
        assert!(outcome.list_changed);
        assert_eq!(outcome.value["id"], json!(7));
        // Batched payload: response member before the notification member.
        let batched_after = "data: [{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}},{\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}]\n\n";
        let outcome = parse_sse_response(batched_after, Some(7)).unwrap();
        assert!(outcome.list_changed);
        assert_eq!(outcome.value["id"], json!(7));
        // BOM prefix and CR-only separators are framing, not content.
        let bom_cr = "\u{feff}data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\r\r\
                      data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\r\r";
        let outcome = parse_sse_response(bom_cr, Some(7)).unwrap();
        assert!(outcome.list_changed);
        assert_eq!(outcome.value["id"], json!(7));
        // Unterminated final event at EOF is discarded, never promoted.
        let unterminated = "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n";
        assert!(parse_sse_response(unterminated, Some(7)).is_err());
        let unterminated_notify = "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n\
                                   data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n";
        let outcome = parse_sse_response(unterminated_notify, Some(7)).unwrap();
        assert!(!outcome.list_changed);
        // Without an expected id, the last result/error event wins.
        let two = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"n\":1}}\n\n\
                   data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"n\":2}}\n\n";
        let outcome = parse_sse_response(two, None).unwrap();
        assert_eq!(outcome.value["result"]["n"], json!(2));
    }

    #[test]
    fn large_schemas_are_bounded_in_cache_and_keep_required_arguments_when_possible() {
        let huge = "洪".repeat(3000);
        let mut catalog = ToolCatalog::default();
        let page = json!({"tools":[
            {"name":"pick", "inputSchema":{"type":"object","required":["id"],"properties":{
                "id":{"type":"string","enum":[huge]}}}},
            {"name":"giant","inputSchema":{"type":"object","required":[huge],"properties":{
                (huge.clone()):{"type":"string"}}}},
            {"name":"x".repeat(257)}
        ]});
        catalog.append_page("demo", &page, true).unwrap();
        assert!(catalog.incomplete);
        assert_eq!(catalog.tools.len(), 2);
        for tool in &catalog.tools {
            assert!(
                serde_json::to_vec(&tool.input_schema).unwrap().len() <= MAX_COMPACT_SCHEMA_BYTES
            );
            assert_eq!(tool.input_schema["x-kepik-partial"], true);
        }
        let pick = &catalog.tools[0].input_schema;
        assert_eq!(pick["required"], json!(["id"]));
        assert_eq!(pick["properties"]["id"]["type"], "string");
        assert_eq!(
            catalog.tools[1].input_schema["x-kepik-required-omitted"],
            true
        );
    }

    #[test]
    fn sse_never_substitutes_a_different_response_id() {
        let data = "data: {\"id\":7,\"result\":{}}\n\n";
        assert!(parse_sse_jsonrpc(data, Some(1)).is_err());
        assert_eq!(parse_sse_jsonrpc(data, Some(7)).unwrap()["id"], 7);
    }

    #[tokio::test]
    async fn filtered_catalog_reuses_schemas_and_shows_only_other_names() {
        let hub = cached_hub(&[
            (
                "docs",
                json!({"tools": [
                    {"name":"find_page","description":"Search sections"},
                    {"name":"get_page","inputSchema":{"description":"never echo this schema"}}
                ]}),
            ),
            ("web", json!({"tools":[{"name":"fetch"}]})),
        ])
        .await;
        let result = hub
            .search_tools(Some("DOCS find SEC"), Some(" docs "))
            .await
            .unwrap();
        assert_eq!(result.total_matched, 1);
        assert!(result.catalog_complete);
        assert_eq!(result.server_filter.as_deref(), Some("docs"));
        assert_eq!(result.catalog_tools_seen, 2);
        assert_eq!(result.tools[0].name, "find_page");
        assert_eq!(json!(result.other_tool_names), json!({"docs":["get_page"]}));
        assert_eq!(result.omitted_tool_names, 0);
        assert!(!serde_json::to_string(&result)
            .unwrap()
            .contains("never echo"));

        let none = hub.search_tools(Some("find missing"), None).await.unwrap();
        assert!(none.catalog_complete);
        assert!(none.tools.is_empty());
        assert_eq!(
            json!(none.other_tool_names),
            json!({"docs":["find_page","get_page"],"web":["fetch"]})
        );
        let all = hub.search_tools(None, None).await.unwrap();
        assert_eq!(all.total_matched, 3);
        assert!(json!(all).get("other_tool_names").is_none());
        for entry in hub.servers.values() {
            assert_eq!(entry.next_id.load(Ordering::Relaxed), 1);
        }
    }

    #[tokio::test]
    async fn catalog_limits_are_distinct_from_search_result_limits() {
        let tools = (0..40)
            .map(|i| json!({"name":format!("tool_{i}")}))
            .collect::<Vec<_>>();
        let hub = cached_hub(&[
            ("complete", json!({"tools":tools})),
            ("partial", json!({"tools":[],"nextCursor":"more"})),
            ("empty", json!({"tools":[]})),
        ])
        .await;
        let many = hub.search_tools(None, Some("complete")).await.unwrap();
        assert!(many.catalog_complete && many.truncated);
        assert_eq!(many.total_matched, 40);
        assert_eq!(many.tools.len(), MAX_SEARCH_RESULTS);
        assert_eq!(
            many.other_tool_names["complete"].len(),
            MAX_OTHER_NAMES_PER_SERVER
        );
        assert_eq!(
            many.omitted_tool_names,
            40 - MAX_SEARCH_RESULTS - MAX_OTHER_NAMES_PER_SERVER
        );
        let empty = hub.search_tools(None, Some("empty")).await.unwrap();
        assert!(empty.catalog_complete && empty.tools.is_empty());
        let partial = hub.search_tools(Some("missing"), None).await.unwrap();
        assert!(!partial.catalog_complete);
        assert!(!partial.truncated);
        assert_eq!(partial.total_matched, 0);
        assert!(partial.server_errors.is_empty());
    }

    #[test]
    fn catalog_marks_only_unread_or_invalid_entries_incomplete() {
        let mut catalog = ToolCatalog::default();
        let mut tools = vec![json!({"name":"example"}); MAX_CACHED_TOOLS_PER_SERVER];
        catalog
            .append_page("s", &json!({"tools":tools}), true)
            .unwrap();
        assert!(!catalog.incomplete);
        tools.push(json!({"name":"unread"}));
        for page in [
            json!({"tools":tools}),
            json!({"tools":[{}]}),
            json!({"tools":[],"nextCursor":42}),
        ] {
            let mut catalog = ToolCatalog::default();
            catalog.append_page("s", &page, false).unwrap();
            assert!(catalog.incomplete);
            assert!(catalog.tools.len() <= MAX_CACHED_TOOLS_PER_SERVER);
        }
    }

    #[tokio::test]
    async fn names_are_bounded_by_json_bytes_and_never_cut_off() {
        let tools = (0..12)
            .map(|i| json!({"name":format!("{}_{i}", "x".repeat(240))}))
            .collect::<Vec<_>>();
        let server = "\\".repeat(128);
        let hub = cached_hub(&[(&server, json!({"tools":tools}))]).await;
        let result = hub.search_tools(Some("missing"), None).await.unwrap();
        let names = &result.other_tool_names[&server];
        assert!(!names.is_empty());
        assert!(result.omitted_tool_names > 0);
        assert_eq!(names.len() + result.omitted_tool_names, tools.len());
        assert!(names
            .iter()
            .all(|n| tools.iter().any(|tool| tool["name"] == n.as_str())));
        assert!(
            serde_json::to_vec(&result.other_tool_names).unwrap().len() <= MAX_OTHER_NAMES_BYTES
        );
    }

    #[test]
    fn valid_stdio_servers_skips_dot_named_entries_while_http_keeps_them() {
        let mut mcp_servers = BTreeMap::new();
        mcp_servers.insert(
            "dot.stdio".to_owned(),
            McpServerConfig {
                server_type: Some("stdio".into()),
                command: Some("uvx".into()),
                ..Default::default()
            },
        );
        mcp_servers.insert(
            "valid_stdio-1".to_owned(),
            McpServerConfig {
                server_type: Some("stdio".into()),
                command: Some("uvx".into()),
                ..Default::default()
            },
        );
        mcp_servers.insert(
            "dot.http".to_owned(),
            McpServerConfig {
                server_type: Some("streamable-http".into()),
                url: Some("https://mcp.example.com/mcp".into()),
                ..Default::default()
            },
        );
        let cfg = McpConfigFile { mcp_servers };
        let stdio = cfg.valid_stdio_servers();
        assert_eq!(
            stdio.keys().cloned().collect::<Vec<_>>(),
            vec!["valid_stdio-1"]
        );
        let http = cfg.valid_http_servers();
        assert_eq!(http.keys().cloned().collect::<Vec<_>>(), vec!["dot.http"]);
    }

    async fn read_mock_http_json(stream: &mut tokio::net::TcpStream) -> Option<Value> {
        use tokio::io::AsyncReadExt;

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
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let head = String::from_utf8_lossy(&raw[..pos]);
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
        let end = header_end?;
        let body = &raw[end..raw.len().min(end + content_len)];
        serde_json::from_slice(body).ok()
    }

    async fn spawn_delayed_mcp_http_mock(
        tool_name: &'static str,
        list_delay: Duration,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind delayed mock HTTP server");
        let addr = listener.local_addr().expect("delayed mock address");
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let Some(request) = read_mock_http_json(&mut stream).await else {
                        return;
                    };
                    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
                    if method == "notifications/initialized" {
                        let resp = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes()).await;
                        return;
                    }
                    let id = request.get("id").cloned();
                    let payload = match method {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": MCP_PROTOCOL_VERSION,
                                "capabilities": {"tools": {}},
                                "serverInfo": {"name": "delayed-mock", "version": "1.0"}
                            }
                        }),
                        "tools/list" => {
                            if !list_delay.is_zero() {
                                tokio::time::sleep(list_delay).await;
                            }
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "tools": [{
                                        "name": tool_name,
                                        "description": "Delayed test tool",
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
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}/mcp"), handle)
    }

    #[test]
    fn timeout_config_parsing_aliases_and_clamping_for_http_and_stdio() {
        let cfg: McpConfigFile = serde_json::from_value(json!({
            "mcpServers": {
                "http_primary": {
                    "type": "streamable-http",
                    "url": "https://mcp.example.com/a",
                    "headers": {"authorization": "Bearer top-secret-hdr"},
                    "timeoutSeconds": 180,
                    "startupTimeoutSeconds": 45
                },
                "http_aliases_clamped": {
                    "type": "streamable-http",
                    "url": "https://mcp.example.com/b",
                    "toolTimeoutSec": 0,
                    "startupTimeoutSec": 999
                },
                "http_timeout_alias": {
                    "type": "streamable-http",
                    "url": "https://mcp.example.com/c",
                    "timeout": 5000
                },
                "http_defaults": {
                    "type": "streamable-http",
                    "url": "https://mcp.example.com/d"
                },
                "stdio_primary": {
                    "type": "stdio",
                    "command": "uvx",
                    "env": {"API_KEY": "top-secret-env"},
                    "timeoutSeconds": 300,
                    "startupTimeoutSeconds": 0
                },
                "stdio_aliases_clamped": {
                    "type": "stdio",
                    "command": "uvx",
                    "toolTimeoutSec": 9999,
                    "startupTimeoutSec": 120
                }
            }
        }))
        .expect("parse mcp.json");

        assert_eq!(clamp_call_timeout(None), None);
        assert_eq!(clamp_call_timeout(Some(0)), Some(MIN_MCP_TIMEOUT_SECS));
        assert_eq!(
            clamp_call_timeout(Some(5000)),
            Some(MAX_MCP_CALL_TIMEOUT_SECS)
        );
        assert_eq!(clamp_startup_timeout(None), None);
        assert_eq!(clamp_startup_timeout(Some(0)), Some(MIN_MCP_TIMEOUT_SECS));
        assert_eq!(
            clamp_startup_timeout(Some(500)),
            Some(MAX_MCP_STARTUP_TIMEOUT_SECS)
        );

        let http = cfg.valid_http_servers();
        assert_eq!(http["http_primary"].timeout_seconds, Some(180));
        assert_eq!(http["http_primary"].startup_timeout_seconds, Some(45));
        assert_eq!(http["http_aliases_clamped"].timeout_seconds, Some(1));
        assert_eq!(
            http["http_aliases_clamped"].startup_timeout_seconds,
            Some(60)
        );
        assert_eq!(http["http_timeout_alias"].timeout_seconds, Some(900));
        assert_eq!(http["http_timeout_alias"].startup_timeout_seconds, None);
        assert_eq!(http["http_defaults"].timeout_seconds, None);
        assert_eq!(http["http_defaults"].startup_timeout_seconds, None);

        let stdio = cfg.valid_stdio_servers();
        assert_eq!(stdio["stdio_primary"].timeout_seconds, Some(300));
        assert_eq!(stdio["stdio_primary"].startup_timeout_seconds, Some(1));
        assert_eq!(stdio["stdio_aliases_clamped"].timeout_seconds, Some(900));
        assert_eq!(
            stdio["stdio_aliases_clamped"].startup_timeout_seconds,
            Some(60)
        );

        // Explicit server timeout wins even for research/deep_search tools;
        // defaults use 60s regular and 120s for research/deep_search.
        assert_eq!(
            call_timeout_for_tool(&http["http_defaults"], "web_search"),
            Duration::from_secs(60)
        );
        assert_eq!(
            call_timeout_for_tool(&http["http_defaults"], "deep_search"),
            Duration::from_secs(120)
        );
        assert_eq!(
            call_timeout_for_tool(&http["http_defaults"], "web_research"),
            Duration::from_secs(120)
        );
        assert_eq!(
            call_timeout_for_tool(&http["http_primary"], "deep_search"),
            Duration::from_secs(180)
        );
        assert_eq!(
            startup_timeout_for_server(&http["http_defaults"]),
            Duration::from_secs(30)
        );
        assert_eq!(
            startup_timeout_for_server(&http["http_primary"]),
            Duration::from_secs(45)
        );

        // Debug output exposes timeouts without leaking secret header/env values.
        let cfg_debug = format!("{:?}", cfg.mcp_servers["http_primary"]);
        assert!(
            cfg_debug.contains("timeout_seconds: Some(180)"),
            "{cfg_debug}"
        );
        assert!(
            cfg_debug.contains("startup_timeout_seconds: Some(45)"),
            "{cfg_debug}"
        );
        assert!(!cfg_debug.contains("top-secret-hdr"), "{cfg_debug}");
        let stdio_debug = format!("{:?}", stdio["stdio_primary"]);
        assert!(
            stdio_debug.contains("timeout_seconds: Some(300)"),
            "{stdio_debug}"
        );
        assert!(
            stdio_debug.contains("startup_timeout_seconds: Some(1)"),
            "{stdio_debug}"
        );
        assert!(!stdio_debug.contains("top-secret-env"), "{stdio_debug}");
    }

    #[tokio::test]
    async fn search_tools_discovers_multiple_servers_concurrently_in_sorted_order() {
        let (alpha_url, alpha_server) =
            spawn_delayed_mcp_http_mock("alpha_tool", Duration::from_millis(300)).await;
        let (beta_url, beta_server) =
            spawn_delayed_mcp_http_mock("beta_tool", Duration::from_millis(300)).await;

        let hub = McpHttpHub::from_servers(BTreeMap::from([
            (
                "beta".to_owned(),
                McpServerConfig {
                    url: Some(beta_url),
                    ..Default::default()
                },
            ),
            (
                "alpha".to_owned(),
                McpServerConfig {
                    url: Some(alpha_url),
                    ..Default::default()
                },
            ),
        ]))
        .expect("hub");

        let started = tokio::time::Instant::now();
        let output = hub.search_tools(None, None).await.expect("search");
        let elapsed = started.elapsed();

        assert!(output.catalog_complete);
        assert!(output.server_errors.is_empty());
        assert_eq!(output.tools.len(), 2);
        assert_eq!(output.tools[0].server, "alpha");
        assert_eq!(output.tools[0].name, "alpha_tool");
        assert_eq!(output.tools[1].server, "beta");
        assert_eq!(output.tools[1].name, "beta_tool");
        assert!(
            elapsed < Duration::from_millis(550),
            "expected concurrent discovery (~300ms), took {elapsed:?}"
        );

        alpha_server.abort();
        beta_server.abort();
    }

    #[tokio::test]
    async fn sse_progress_keepalive_extends_idle_timeout_and_enforces_limits() {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind SSE test server");
        let addr = listener.local_addr().expect("SSE test address");
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let _ = stream.set_nodelay(true);
                    let Some(request) = read_mock_http_json(&mut stream).await else {
                        return;
                    };
                    let id = request.get("id").and_then(Value::as_u64).unwrap_or(0);
                    let mode = request
                        .pointer("/params/mode")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    match mode {
                        "keepalive" => {
                            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(headers.as_bytes()).await;
                            let _ = stream.flush().await;
                            for step in 1..=3 {
                                tokio::time::sleep(Duration::from_millis(120)).await;
                                let event = format!(
                                    "data: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{\"progress\":{step}}}}}\n\n"
                                );
                                if stream.write_all(event.as_bytes()).await.is_err() {
                                    return;
                                }
                                let _ = stream.flush().await;
                            }
                            tokio::time::sleep(Duration::from_millis(120)).await;
                            let final_event = format!(
                                "data: {{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"kept-alive\"}}]}}}}\n\n"
                            );
                            let _ = stream.write_all(final_event.as_bytes()).await;
                            let _ = stream.flush().await;
                        }
                        "stall" => {
                            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(headers.as_bytes()).await;
                            let event = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{\"progress\":1}}\n\n";
                            let _ = stream.write_all(event.as_bytes()).await;
                            let _ = stream.flush().await;
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                        "oversized_stream" => {
                            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(headers.as_bytes()).await;
                            let chunk = format!("data: {}\n\n", "x".repeat(400));
                            let _ = stream.write_all(chunk.as_bytes()).await;
                            let _ = stream.flush().await;
                        }
                        "oversized_content_length" => {
                            let headers = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 99999\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(headers.as_bytes()).await;
                            let _ = stream.flush().await;
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                        _ => {}
                    }
                });
            }
        });

        let hub = McpHttpHub::from_servers(BTreeMap::from([(
            "stream".to_owned(),
            McpServerConfig {
                url: Some(format!("http://{addr}/mcp")),
                ..Default::default()
            },
        )]))
        .expect("hub");
        let entry = hub.servers["stream"].clone();

        // A: Active progress events every 120ms keep a 250ms idle timeout alive
        // across ~480ms total duration (well below the 4x = 1000ms wall cap).
        let (value, _, _) = hub
            .send_jsonrpc(
                &entry,
                &json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"mode": "keepalive"}}),
                Some(7),
                None,
                Duration::from_millis(250),
                MAX_HTTP_RESPONSE_BYTES,
            )
            .await
            .expect("progress keepalive should prevent idle timeout");
        assert_eq!(value["result"]["content"][0]["text"], json!("kept-alive"));

        // B: A stalled SSE stream still hits the per-chunk idle timeout and
        // conservatively flags list_changed_pending.
        entry.list_changed_pending.store(false, Ordering::Release);
        let stall_start = tokio::time::Instant::now();
        let stall_err = hub
            .send_jsonrpc(
                &entry,
                &json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"mode": "stall"}}),
                Some(8),
                None,
                Duration::from_millis(180),
                MAX_HTTP_RESPONSE_BYTES,
            )
            .await
            .expect_err("stalled SSE stream must time out");
        assert!(matches!(stall_err, SendError::Transport(_)), "{stall_err}");
        assert!(stall_err.to_string().contains("timed out"), "{stall_err}");
        assert_eq!(dispatch_for_send_error(&stall_err), RemoteDispatch::Unknown);
        assert!(stall_start.elapsed() < Duration::from_secs(1));
        assert!(entry.list_changed_pending.load(Ordering::Acquire));

        // C: Streaming byte limit is enforced and flags list_changed_pending on SSE.
        entry.list_changed_pending.store(false, Ordering::Release);
        let over_err = hub
            .send_jsonrpc(
                &entry,
                &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"mode": "oversized_stream"}}),
                Some(9),
                None,
                Duration::from_secs(2),
                256,
            )
            .await
            .expect_err("oversized SSE stream must fail");
        assert!(matches!(over_err, SendError::Decode(_)), "{over_err}");
        assert!(over_err.to_string().contains("byte limit"), "{over_err}");
        assert!(entry.list_changed_pending.load(Ordering::Acquire));

        // D: Content-Length pre-check fails immediately without waiting for body bytes.
        let cl_start = tokio::time::Instant::now();
        let cl_err = hub
            .send_jsonrpc(
                &entry,
                &json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"mode": "oversized_content_length"}}),
                Some(10),
                None,
                Duration::from_secs(2),
                256,
            )
            .await
            .expect_err("oversized Content-Length must fail immediately");
        assert!(matches!(cl_err, SendError::Decode(_)), "{cl_err}");
        assert!(cl_err.to_string().contains("byte limit"), "{cl_err}");
        assert!(cl_start.elapsed() < Duration::from_millis(500));

        server.abort();
    }

    #[tokio::test]
    async fn from_validated_servers_preserving_reuses_unchanged_entries_and_replaces_modified() {
        let initial_cfg = McpConfigFile {
            mcp_servers: BTreeMap::from([
                (
                    "alpha".to_owned(),
                    McpServerConfig {
                        url: Some("http://127.0.0.1:10001/mcp".into()),
                        ..Default::default()
                    },
                ),
                (
                    "beta".to_owned(),
                    McpServerConfig {
                        url: Some("http://127.0.0.1:10002/mcp".into()),
                        ..Default::default()
                    },
                ),
            ]),
        };
        let initial =
            McpHttpHub::from_validated_servers(initial_cfg.valid_http_servers()).expect("initial");

        {
            let mut alpha_state = initial.servers["alpha"].state.lock().await;
            alpha_state.session_id = Some("sid-alpha".into());
            alpha_state.initialized = true;
            alpha_state.tools = Some(Arc::new(ToolCatalog::default()));
            alpha_state.session_generation = 3;
            alpha_state.catalog_generation = 5;
        }
        {
            let mut beta_state = initial.servers["beta"].state.lock().await;
            beta_state.session_id = Some("sid-beta".into());
            beta_state.initialized = true;
            beta_state.tools = Some(Arc::new(ToolCatalog::default()));
            beta_state.session_generation = 2;
            beta_state.catalog_generation = 4;
        }

        let updated_cfg = McpConfigFile {
            mcp_servers: BTreeMap::from([
                (
                    "alpha".to_owned(),
                    McpServerConfig {
                        url: Some("http://127.0.0.1:10001/mcp".into()),
                        ..Default::default()
                    },
                ),
                (
                    "beta".to_owned(),
                    McpServerConfig {
                        url: Some("http://127.0.0.1:10002/mcp".into()),
                        timeout_seconds: Some(120),
                        ..Default::default()
                    },
                ),
                (
                    "gamma".to_owned(),
                    McpServerConfig {
                        url: Some("http://127.0.0.1:10003/mcp".into()),
                        ..Default::default()
                    },
                ),
            ]),
        };
        let reloaded = McpHttpHub::from_validated_servers_preserving(
            updated_cfg.valid_http_servers(),
            Some(&initial),
        )
        .expect("reloaded");

        assert!(Arc::ptr_eq(
            &reloaded.servers["alpha"],
            &initial.servers["alpha"]
        ));
        {
            let alpha_state = reloaded.servers["alpha"].state.lock().await;
            assert_eq!(alpha_state.session_id.as_deref(), Some("sid-alpha"));
            assert!(alpha_state.initialized);
            assert!(alpha_state.tools.is_some());
            assert_eq!(alpha_state.session_generation, 3);
            assert_eq!(alpha_state.catalog_generation, 5);
        }

        assert!(!Arc::ptr_eq(
            &reloaded.servers["beta"],
            &initial.servers["beta"]
        ));
        assert_eq!(reloaded.servers["beta"].config.timeout_seconds, Some(120));
        {
            let beta_state = reloaded.servers["beta"].state.lock().await;
            assert!(beta_state.session_id.is_none());
            assert!(!beta_state.initialized);
            assert!(beta_state.tools.is_none());
            assert_eq!(beta_state.session_generation, 0);
        }

        assert!(reloaded.has_server("gamma"));
    }
}
