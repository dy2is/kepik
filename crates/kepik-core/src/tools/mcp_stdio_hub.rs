//! Lazy stdio MCP hub: one sandboxed child per configured server, spawned on
//! first use, with a cached tool catalog and the same `mcp_search`/`mcp_call`
//! output contract as the Streamable HTTP hub.
//!
//! Nothing here is spawned at load time. The first search or call for a server
//! qualifies a wildcard [`McpMountSpec`], spawns it through
//! [`McpStdioMount::spawn_with_env`], completes the handshake, registers the
//! server's tools in a [`McpSchemaRegistry`] (which enforces the existing tool
//! count and schema bounds), and caches the compact catalog. Children carry
//! `kill_on_drop`, so dropping the hub kills every live server process.

use super::mcp::{valid_tool_name, McpError, McpMountSpec, McpSchemaRegistry, McpStdioMount};
use super::mcp_http::{
    compact_schema, compact_tool_info, match_rank, other_names_for, truncate_utf8_bytes,
    McpCallError, McpCallOutput, McpSearchOutput, McpToolInfo, RemoteDispatch,
    ValidatedStdioServer, MAX_SEARCH_RESULTS, MAX_TOOL_OUTPUT_BYTES,
};
use super::redact::serve_untrusted_text;
use super::sandbox::{NetworkMode, SandboxConfig};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::task::JoinSet;

/// Total serialized schema budget for one stdio server catalog. The registry
/// already bounds each schema; this keeps a many-tool server from retaining an
/// unbounded catalog in memory.
const MAX_STDIO_CATALOG_BYTES: usize = 8 * 1024 * 1024;

/// Per-tool serialized schema ceiling for user-configured stdio MCP servers
/// (large real-world servers such as GitHub/Playwright regularly exceed 64 KiB
/// per tool before compaction).
const MAX_STDIO_TOOL_SCHEMA_BYTES: usize = 512 * 1024;

/// Default per-request idle timeout for stdio MCP tool calls when the server
/// config does not override `timeout_seconds`.
const DEFAULT_STDIO_REQUEST_TIMEOUT_SECS: u64 = 60;

struct StdioCatalog {
    tools: Vec<McpToolInfo>,
}

#[derive(Default)]
struct StdioState {
    mount: Option<McpStdioMount>,
    catalog: Option<Arc<StdioCatalog>>,
}

struct StdioServerEntry {
    config: ValidatedStdioServer,
    state: Mutex<StdioState>,
}

/// Lazily spawned stdio MCP servers with cached catalogs.
pub struct StdioMcpHub {
    sandbox: Arc<SandboxConfig>,
    servers: BTreeMap<String, Arc<StdioServerEntry>>,
    shut_down: AtomicBool,
}

impl std::fmt::Debug for StdioMcpHub {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StdioMcpHub")
            .field("servers", &self.server_names())
            .finish()
    }
}

impl StdioMcpHub {
    /// Build a hub from validated entries, preserving live server entries from
    /// `previous` whenever the sandbox MCP policy and per-server configuration
    /// are unchanged. No new process is started here.
    pub fn from_validated_preserving(
        servers: BTreeMap<String, ValidatedStdioServer>,
        sandbox: &SandboxConfig,
        previous: Option<&Self>,
    ) -> Self {
        let reuse_previous = previous.filter(|prev| prev.sandbox.same_mcp_policy(sandbox));
        let servers = servers
            .into_iter()
            .map(|(name, config)| {
                let entry = reuse_previous
                    .and_then(|prev| prev.servers.get(&name))
                    .filter(|prev_entry| prev_entry.config == config)
                    .map(Arc::clone)
                    .unwrap_or_else(|| {
                        Arc::new(StdioServerEntry {
                            config,
                            state: Mutex::new(StdioState::default()),
                        })
                    });
                (name, entry)
            })
            .collect();
        Self {
            sandbox: Arc::new(sandbox.clone()),
            servers,
            shut_down: AtomicBool::new(false),
        }
    }

    /// Build a hub from validated entries. No process is started here.
    pub fn new(servers: BTreeMap<String, ValidatedStdioServer>, sandbox: &SandboxConfig) -> Self {
        Self::from_validated_preserving(servers, sandbox, None)
    }

    /// Sorted names of configured stdio servers.
    pub fn server_names(&self) -> Vec<String> {
        self.servers.keys().cloned().collect()
    }

    pub fn has_server(&self, name: &str) -> bool {
        self.servers.contains_key(name)
    }

    /// Shut down all mounted stdio child processes with a short bounded
    /// timeout per mount, falling back to `start_kill()` on timeout or drop.
    pub async fn shutdown_all(&self) {
        const PER_MOUNT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
        const LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(250);
        self.shut_down.store(true, Ordering::Release);
        let mut closers = JoinSet::new();
        for entry in self.servers.values().cloned() {
            closers.spawn(async move {
                let mount = {
                    let Ok(mut state) =
                        tokio::time::timeout(LOCK_ACQUIRE_TIMEOUT, entry.state.lock()).await
                    else {
                        return;
                    };
                    state.catalog = None;
                    state.mount.take()
                };
                if let Some(mount) = mount {
                    let _ = mount.close(PER_MOUNT_SHUTDOWN_TIMEOUT).await;
                }
            });
        }
        while closers.join_next().await.is_some() {}
    }

    /// The two compact anti-bloat meta-tool descriptors for this hub alone.
    /// The unified hub uses its own union of names instead.
    pub fn tool_descriptors(&self) -> Vec<super::registry::ToolDescriptor> {
        super::mcp_http::mcp_descriptors(&self.server_names())
    }

    /// Host PID of the live sandbox child for one server. Test-only and
    /// Linux-only: the child's own PID inside the sandbox PID namespace is not
    /// the host PID.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) async fn child_id(&self, server: &str) -> Option<u32> {
        let entry = self.servers.get(server)?;
        let state = entry.state.lock().await;
        state.mount.as_ref().and_then(McpStdioMount::child_id)
    }

    /// Search the lazily discovered catalogs with the HTTP hub's matching,
    /// compaction and output bounds.
    pub async fn search(
        &self,
        query: Option<&str>,
        server_filter: Option<&str>,
    ) -> Result<McpSearchOutput, String> {
        if self.shut_down.load(Ordering::Acquire) {
            return Err("MCP stdio hub is shut down".to_owned());
        }
        let configured = self.server_names();
        let server_filter = server_filter.map(str::trim).filter(|s| !s.is_empty());
        let target_entries: Vec<Arc<StdioServerEntry>> = if let Some(filter) = server_filter {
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
            .map(|token| token.to_ascii_lowercase())
            .filter(|token| !token.is_empty())
            .collect();

        let mut discoveries = JoinSet::new();
        for entry in target_entries {
            let sandbox = Arc::clone(&self.sandbox);
            discoveries.spawn(async move {
                let server_name = entry.config.name.clone();
                let result = ensure_catalog_for(&entry, &sandbox).await;
                (server_name, result)
            });
        }

        let mut catalogs_by_server = BTreeMap::new();
        let mut server_errors = BTreeMap::new();
        while let Some(joined) = discoveries.join_next().await {
            match joined {
                Ok((name, Ok(catalog))) => {
                    catalogs_by_server.insert(name, catalog);
                }
                Ok((name, Err(error))) => {
                    server_errors.insert(name, error);
                }
                Err(join_error) => {
                    server_errors.insert(
                        "<internal>".to_owned(),
                        format!("MCP stdio discovery task failed: {join_error}"),
                    );
                }
            }
        }
        let catalogs: Vec<Arc<StdioCatalog>> = catalogs_by_server.into_values().collect();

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
        let catalog_tools_seen = catalogs.iter().map(|catalog| catalog.tools.len()).sum();
        let catalog_slices: Vec<&[McpToolInfo]> = catalogs
            .iter()
            .map(|catalog| catalog.tools.as_slice())
            .collect();
        let other_tool_names = other_names_for(&catalog_slices, &tools, &tokens);
        let omitted_tool_names = catalog_tools_seen
            - tools.len()
            - other_tool_names.values().map(Vec::len).sum::<usize>();
        Ok(McpSearchOutput {
            configured_servers: configured,
            server_filter: server_filter.map(str::to_owned),
            catalog_complete: server_errors.is_empty(),
            catalog_tools_seen,
            total_matched,
            truncated: total_matched > MAX_SEARCH_RESULTS,
            tools,
            other_tool_names,
            omitted_tool_names,
            server_errors,
        })
    }

    /// Invoke one tool on a lazily spawned stdio server. The result text is
    /// truncated, redacted and framed as untrusted data exactly like the HTTP
    /// hub. A request that may have reached the server is never reported as
    /// `not_sent`.
    pub async fn call(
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
        if !valid_tool_name(tool) {
            return Err(not_sent(format!(
                "MCP tool name '{tool}' is not a valid MCP tool name"
            )));
        }
        let arguments = if arguments.is_null() {
            serde_json::json!({})
        } else if arguments.is_object() {
            arguments
        } else {
            return Err(not_sent("'arguments' must be a JSON object".to_owned()));
        };
        // Discovery (and therefore spawn + handshake) is a prerequisite for a
        // call: the mounted registry must know the tool before arguments can
        // reach the transport.
        self.ensure_catalog(entry).await.map_err(not_sent)?;

        let mut state = entry.state.lock().await;
        if state.mount.as_mut().is_some_and(McpStdioMount::has_exited) {
            state.mount = None;
            state.catalog = None;
            drop(state);
            self.ensure_catalog(entry).await.map_err(not_sent)?;
            state = entry.state.lock().await;
        }
        let Some(mount) = state.mount.as_mut() else {
            return Err(not_sent(format!(
                "MCP stdio server '{server}' is not running; no call was sent"
            )));
        };
        let call_result = mount.call_tool(tool, arguments).await;
        match call_result {
            Ok(output) => {
                if state
                    .mount
                    .as_mut()
                    .is_some_and(McpStdioMount::take_tools_list_changed)
                {
                    state.catalog = None;
                }
                let (bounded, truncated) = truncate_utf8_bytes(&output.text, MAX_TOOL_OUTPUT_BYTES);
                let framed = serve_untrusted_text(&bounded);
                Ok(McpCallOutput {
                    text: framed.text,
                    is_error: output.is_error,
                    truncated,
                    redacted: framed.redacted.or(output.redacted),
                    prompt_injection: framed.prompt_injection,
                    dispatch: RemoteDispatch::Responded,
                })
            }
            Err(error) => {
                let dispatch = match &error {
                    McpError::CapabilityDenied { .. }
                    | McpError::UnregisteredTool { .. }
                    | McpError::ArgumentsRejected { .. }
                    | McpError::NotInitialized => RemoteDispatch::NotSent,
                    // The server answered the request with a JSON-RPC error.
                    McpError::Remote { .. } => RemoteDispatch::Responded,
                    // The request may have reached the server; the outcome is
                    // unknown, never a success and never a safe retry.
                    _ => RemoteDispatch::Unknown,
                };
                if is_fatal_transport_error(&error) {
                    let tail = if let Some(mut dead_mount) = state.mount.take() {
                        let tail = dead_mount.drain_stderr_tail().await;
                        drop(dead_mount);
                        tail
                    } else {
                        String::new()
                    };
                    state.catalog = None;
                    return Err(McpCallError {
                        message: format_with_stderr(error.to_string(), &tail),
                        dispatch,
                    });
                }
                if state
                    .mount
                    .as_mut()
                    .is_some_and(McpStdioMount::take_tools_list_changed)
                {
                    state.catalog = None;
                }
                Err(McpCallError {
                    message: error.to_string(),
                    dispatch,
                })
            }
        }
    }

    /// Spawn (once), handshake, list and register this server's tools, then
    /// cache the compact catalog. A failure drops the child (kill_on_drop) so
    /// the next attempt starts from a clean process.
    async fn ensure_catalog(
        &self,
        entry: &Arc<StdioServerEntry>,
    ) -> Result<Arc<StdioCatalog>, String> {
        if self.shut_down.load(Ordering::Acquire) {
            return Err("MCP stdio hub is shut down".to_owned());
        }
        ensure_catalog_for(entry, &self.sandbox).await
    }
}

fn format_with_stderr(base: String, tail: &str) -> String {
    if tail.is_empty() {
        base
    } else {
        format!("{base} (stderr: {tail})")
    }
}

fn is_fatal_transport_error(error: &McpError) -> bool {
    matches!(
        error,
        McpError::StreamClosed
            | McpError::IncompleteFrame
            | McpError::FrameTooLarge { .. }
            | McpError::ResponseIdMismatch { .. }
            | McpError::RequestTimeout { .. }
            | McpError::Io(_)
            | McpError::InvalidMessage(_)
            | McpError::Cancelled
    )
}

async fn ensure_catalog_for(
    entry: &Arc<StdioServerEntry>,
    sandbox: &SandboxConfig,
) -> Result<Arc<StdioCatalog>, String> {
    let mut state = entry.state.lock().await;
    if state.mount.as_mut().is_some_and(McpStdioMount::has_exited) {
        state.mount = None;
        state.catalog = None;
    }
    if let (Some(_), Some(catalog)) = (state.mount.as_ref(), state.catalog.as_ref()) {
        return Ok(catalog.clone());
    }

    let name = entry.config.name.clone();
    if state.mount.is_none() {
        // The sandboxed branch needs one POSIX shell line; the Windows
        // direct branch keeps argv separate and never invokes a shell.
        let command_line = if cfg!(windows) {
            entry.config.command.clone()
        } else {
            shell_command_line(&entry.config.command, &entry.config.args)
        };
        let spec = stdio_mount_spec(&entry.config, command_line);
        let qualified = spec.qualify().map_err(|error| {
            format!("MCP stdio server '{name}' was refused before spawn: {error}")
        })?;
        let network = if entry.config.network {
            NetworkMode::Full
        } else {
            NetworkMode::Isolated
        };
        // Windows has no bubblewrap backend: spawn the argv directly,
        // unsandboxed. Every other platform uses the sandbox planner and
        // refuses rather than silently running unsandboxed.
        let spawned = if cfg!(windows) {
            let env_pairs: Vec<(String, String)> = entry
                .config
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            McpStdioMount::spawn_direct(
                qualified,
                &entry.config.command,
                &entry.config.args,
                &env_pairs,
            )
            .await
        } else {
            McpStdioMount::spawn_with_env(qualified, sandbox, network, &entry.config.env).await
        };
        let mut mount = spawned
            .map_err(|error| format!("MCP stdio server '{name}' failed to start: {error}"))?;
        if let Err(error) = mount.handshake("kepik").await {
            let tail = mount.drain_stderr_tail().await;
            drop(mount);
            return Err(format_with_stderr(
                format!("MCP stdio server '{name}' failed the handshake: {error}"),
                &tail,
            ));
        }
        state.mount = Some(mount);
        state.catalog = None;
    }

    if state.catalog.is_none() {
        let Some(mut mount) = state.mount.take() else {
            return Err(format!("MCP stdio server '{name}' is not running"));
        };
        let _ = mount.take_tools_list_changed();
        // Reuse the mounted registry and the mount's own registration
        // path: it enforces valid names, the per-mount tool limit,
        // duplicate detection, schema shape and the per-schema byte
        // bound, and it arms the mount's call-time registry check.
        let mut registry = McpSchemaRegistry::with_max_schema_bytes(MAX_STDIO_TOOL_SCHEMA_BYTES);
        let registered = match mount.register(&mut registry).await {
            Ok(registered) => registered,
            Err(error) => {
                let tail = mount.drain_stderr_tail().await;
                drop(mount);
                return Err(format_with_stderr(
                    format!("MCP stdio server '{name}' catalog was refused: {error}"),
                    &tail,
                ));
            }
        };
        let mut catalog = StdioCatalog { tools: Vec::new() };
        let mut total_bytes = 0usize;
        for tool in registered {
            let schema = tool.schema;
            let bytes = serde_json::to_vec(&schema)
                .map(|bytes| bytes.len())
                .unwrap_or(usize::MAX);
            total_bytes = total_bytes.saturating_add(bytes);
            if total_bytes > MAX_STDIO_CATALOG_BYTES {
                let tail = mount.drain_stderr_tail().await;
                drop(mount);
                return Err(format_with_stderr(
                    format!(
                        "MCP stdio server '{name}' catalog exceeds {MAX_STDIO_CATALOG_BYTES} bytes"
                    ),
                    &tail,
                ));
            }
            let read_only_hint = schema
                .extra
                .get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            catalog.tools.push(McpToolInfo {
                server: name.clone(),
                name: schema.name,
                description: schema.description,
                input_schema: compact_schema(&schema.input_schema),
                read_only_hint,
            });
        }
        let catalog = Arc::new(catalog);
        state.mount = Some(mount);
        state.catalog = Some(catalog.clone());
        return Ok(catalog);
    }

    state
        .catalog
        .clone()
        .ok_or_else(|| format!("MCP stdio server '{name}' has no catalog"))
}

/// Build the single POSIX command line the sandbox planner runs for a stdio
/// server. This is used only by the sandboxed branch; the Windows direct
/// branch keeps `command` and `args` separate and never invokes a shell.
/// Every argv token is quoted, so a configured argument cannot become shell
/// syntax.
pub(crate) fn shell_command_line(command: &str, args: &[String]) -> String {
    std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .map(shell_quote)
        .collect::<Vec<_>>()
        .join(" ")
}

fn shell_quote(token: &str) -> String {
    let safe = !token.is_empty()
        && token.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'/' | b'.' | b'-' | b'_' | b':' | b'@' | b'+' | b'=' | b','
                )
        });
    if safe {
        return token.to_owned();
    }
    format!("'{}'", token.replace('\'', "'\\''"))
}

/// The mount spec every lazily spawned stdio server uses. A cold `uvx`/`npx`
/// package install can legitimately exceed the 10s default handshake (the
/// real DuckDuckGo server took longer on a fresh cache), so stdio defaults to
/// the full 60s handshake bound and a 60s per-request idle timeout, both
/// overridable per server.
fn stdio_mount_spec(config: &ValidatedStdioServer, command_line: String) -> McpMountSpec {
    let handshake = Duration::from_secs(config.startup_timeout_seconds.unwrap_or(60).clamp(1, 60));
    let request = Duration::from_secs(
        config
            .timeout_seconds
            .unwrap_or(DEFAULT_STDIO_REQUEST_TIMEOUT_SECS)
            .clamp(1, 900),
    );
    let spec = McpMountSpec::new(config.name.clone(), command_line)
        .exposing_all()
        .with_timeouts(handshake, request);
    if config.network {
        spec.requiring_network()
    } else {
        spec
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::tools::mcp::{
        McpMountSpec, DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_REQUEST_TIMEOUT, MAX_HANDSHAKE_TIMEOUT,
    };
    use crate::tools::mcp_http::McpConfigFile;
    use crate::tools::sandbox::SandboxConfig;
    use serde_json::json;
    use tempfile::tempdir;

    pub(crate) const MOCK_SERVER: &str = r#"
import json, os, sys

pidfile = sys.argv[1]
with open(pidfile, "w") as handle:
    handle.write(str(os.getpid()))
env_value = os.environ.get("KEPIK_MCP_TEST_ENV", "missing")
tools = [
    {"name": "echo", "description": "Echo one message", "inputSchema": {"type": "object", "properties": {"message": {"type": "string"}}, "required": ["message"]}},
    {"name": "env_report", "description": "Report the configured environment", "inputSchema": {"type": "object", "properties": {}}},
    {"name": "leak", "description": "Return a marked secret", "inputSchema": {"type": "object", "properties": {}}},
    {"name": "huge", "description": "Return oversized output", "inputSchema": {"type": "object", "properties": {}}},
]
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    if method == "initialize":
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "mock-" + env_value, "version": "1.0"}}}
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"tools": tools}}
    elif method == "tools/call":
        name = message["params"]["name"]
        arguments = message["params"].get("arguments", {})
        if name == "echo":
            text = arguments.get("message", "")
        elif name == "env_report":
            text = "env=" + env_value
        elif name == "leak":
            text = "visible [secret]hunter2[/secret] token sk-ABCDEFGHIJKLMNOPQRST"
        elif name == "huge":
            text = "X" * (40 * 1024)
        else:
            text = "called " + name
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"content": [{"type": "text", "text": text}], "isError": False}}
    else:
        if request_id is None:
            continue
        reply = {"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": "method not found"}}
    print(json.dumps(reply), flush=True)

# Ignore stdin EOF so the drop test proves kill_on_drop rather than a clean
# shutdown caused by the closed pipe.
import time
while True:
    time.sleep(1)
"#;

    pub(crate) fn python3_available() -> bool {
        std::process::Command::new("python3")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn sandbox(workspace: &std::path::Path, home: &std::path::Path) -> Option<SandboxConfig> {
        match SandboxConfig::detect(workspace, home, NetworkMode::Isolated) {
            Ok(sandbox) if sandbox.status().available => Some(sandbox),
            _ => None,
        }
    }

    pub(crate) struct Mock {
        pub(crate) _workspace: tempfile::TempDir,
        pub(crate) home: tempfile::TempDir,
        pub(crate) script: std::path::PathBuf,
        pub(crate) pidfile: std::path::PathBuf,
        pub(crate) sandbox: SandboxConfig,
    }

    pub(crate) fn mock() -> Option<Mock> {
        if !python3_available() {
            eprintln!("skipped: python3 is unavailable");
            return None;
        }
        let workspace = tempdir().unwrap();
        let home = tempdir().unwrap();
        let sandbox = match sandbox(workspace.path(), home.path()) {
            Some(sandbox) => sandbox,
            None => {
                eprintln!("skipped: bubblewrap unavailable or unusable on this host");
                return None;
            }
        };
        let script = workspace.path().join("mock_mcp.py");
        std::fs::write(&script, MOCK_SERVER).unwrap();
        let pidfile = workspace.path().join("mcp.pid");
        Some(Mock {
            _workspace: workspace,
            home,
            script,
            pidfile,
            sandbox,
        })
    }

    pub(crate) fn write_config(mock: &Mock, network: bool) {
        let entry = json!({
            "type": "stdio",
            "command": "/usr/bin/python3",
            "args": [mock.script.to_string_lossy(), mock.pidfile.to_string_lossy()],
            "env": {"KEPIK_MCP_TEST_ENV": "visible-value"},
            "network": network,
        });
        std::fs::write(
            mock.home.path().join("mcp.json"),
            serde_json::to_string(&json!({"mcpServers": {"local": entry}})).unwrap(),
        )
        .unwrap();
    }

    pub(crate) fn stdio_servers(mock: &Mock) -> BTreeMap<String, ValidatedStdioServer> {
        McpConfigFile::load_from_kepik_home(mock.home.path())
            .expect("config")
            .valid_stdio_servers()
    }

    /// Python mock without a sandbox. Used by the cross-platform
    /// `spawn_direct` test; only `python3` is required.
    pub(crate) struct DirectMock {
        pub(crate) _workspace: tempfile::TempDir,
        pub(crate) script: std::path::PathBuf,
        pub(crate) pidfile: std::path::PathBuf,
    }

    pub(crate) fn direct_mock() -> Option<DirectMock> {
        if !python3_available() {
            eprintln!("skipped: python3 is unavailable");
            return None;
        }
        let workspace = tempdir().unwrap();
        let script = workspace.path().join("mock_mcp.py");
        std::fs::write(&script, MOCK_SERVER).unwrap();
        let pidfile = workspace.path().join("mcp.pid");
        Some(DirectMock {
            _workspace: workspace,
            script,
            pidfile,
        })
    }

    #[test]
    fn argv_is_posix_quoted_so_arguments_cannot_become_shell_syntax() {
        assert_eq!(
            shell_command_line("uvx", &["duckduckgo-mcp-server".into()]),
            "uvx duckduckgo-mcp-server"
        );
        assert_eq!(
            shell_command_line("npx", &["-y".into(), "@scope/server".into()]),
            "npx -y @scope/server"
        );
        assert_eq!(
            shell_command_line("echo", &["a b; rm -rf /".into()]),
            "echo 'a b; rm -rf /'"
        );
        assert_eq!(
            shell_command_line("echo", &["it's".into()]),
            "echo 'it'\\''s'"
        );
        assert_eq!(shell_command_line("a b", &[]), "'a b'");
    }

    #[test]
    fn config_loader_skips_corrupt_stdio_entries_without_failing_the_file() {
        let home = tempdir().unwrap();
        std::fs::write(
            home.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "good": {"type": "stdio", "command": "uvx", "args": ["server"], "env": {"A": "B"}, "network": true},
                    "bad-command-type": {"type": "stdio", "command": 7},
                    "bad-args": {"type": "stdio", "command": "uvx", "args": "not-an-array"},
                    "missing-command": {"type": "stdio"},
                    "disabled": {"type": "stdio", "command": "uvx", "disabled": true},
                    "http": {"type": "streamable-http", "url": "https://example.test/mcp"}
                }
            })
            .to_string(),
        )
        .unwrap();
        let config = McpConfigFile::load_from_kepik_home(home.path()).expect("config");
        let servers = config.valid_stdio_servers();
        assert_eq!(servers.keys().cloned().collect::<Vec<_>>(), vec!["good"]);
        let good = &servers["good"];
        assert_eq!(good.command, "uvx");
        assert_eq!(good.args, vec!["server"]);
        assert_eq!(good.env["A"], "B");
        assert!(good.network);
        // HTTP entries remain HTTP-only and are not launched as stdio.
        assert_eq!(
            config
                .valid_http_servers()
                .keys()
                .cloned()
                .collect::<Vec<_>>(),
            vec!["http"]
        );
    }

    #[tokio::test]
    async fn stdio_hub_handshakes_lists_searches_and_calls_with_env_and_redaction() {
        let Some(mock) = mock() else { return };
        write_config(&mock, false);
        let hub = StdioMcpHub::new(stdio_servers(&mock), &mock.sandbox);

        assert_eq!(hub.server_names(), vec!["local"]);
        let descriptors = hub.tool_descriptors();
        assert_eq!(descriptors.len(), 2);
        assert_eq!(descriptors[0].name, "mcp_search");

        let found = hub.search(Some("echo"), None).await.expect("search");
        assert!(found.catalog_complete, "{:?}", found.server_errors);
        assert_eq!(found.catalog_tools_seen, 4);
        assert_eq!(found.tools.len(), 1);
        assert_eq!(found.tools[0].name, "echo");
        // Wildcard exposure: all four server tools were registered without an
        // explicit allowlist in mcp.json.
        let browse = hub.search(None, None).await.expect("browse");
        assert_eq!(browse.total_matched, 4);

        let echoed = hub
            .call("local", "echo", json!({"message": "hello"}))
            .await
            .expect("echo");
        assert!(echoed.text.contains("hello"), "{}", echoed.text);
        assert!(echoed
            .text
            .ends_with(crate::tools::redact::UNTRUSTED_FOOTER));
        assert_eq!(echoed.dispatch, RemoteDispatch::Responded);

        // Configured env is applied to the sandboxed child.
        let env = hub
            .call("local", "env_report", json!({}))
            .await
            .expect("env report");
        assert!(env.text.contains("env=visible-value"), "{}", env.text);

        // Output is redacted and framed as untrusted data.
        let leak = hub.call("local", "leak", json!({})).await.expect("leak");
        assert!(!leak.text.contains("hunter2"), "{}", leak.text);
        assert!(
            !leak.text.contains("sk-ABCDEFGHIJKLMNOPQRST"),
            "{}",
            leak.text
        );
        assert!(leak.redacted.is_some());
        assert!(leak.text.ends_with(crate::tools::redact::UNTRUSTED_FOOTER));

        // Output is bounded to the same 32 KiB cap as the HTTP hub.
        let huge = hub.call("local", "huge", json!({})).await.expect("huge");
        assert!(huge.truncated);
        assert!(
            huge.text
                .contains("[truncated: output exceeded 32768 bytes]"),
            "{}",
            &huge.text[huge.text.len().saturating_sub(200)..]
        );
        assert!(huge.text.ends_with(crate::tools::redact::UNTRUSTED_FOOTER));

        // Unknown tools never reach the transport but keep a valid name.
        let denied = hub.call("local", "bad/name", json!({})).await.unwrap_err();
        assert_eq!(denied.dispatch, RemoteDispatch::NotSent);
    }

    /// Cross-platform `spawn_direct` proof: no sandbox, argv only, env applied.
    /// On Windows this is the production stdio transport; on Linux it exercises
    /// the same function without bubblewrap. Skips only when `python3` is
    /// absent.
    #[tokio::test]
    async fn spawn_direct_handshakes_lists_and_calls_a_python_mock() {
        let Some(mock) = direct_mock() else { return };
        let mount = McpMountSpec::new("direct", "python3")
            .exposing_all()
            .with_timeouts(DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_REQUEST_TIMEOUT)
            .qualify()
            .expect("mount qualifies");
        let args = vec![
            mock.script.to_string_lossy().into_owned(),
            mock.pidfile.to_string_lossy().into_owned(),
        ];
        let env = vec![("KEPIK_MCP_TEST_ENV".to_owned(), "visible-value".to_owned())];
        let mut child = McpStdioMount::spawn_direct(mount, "python3", &args, &env)
            .await
            .expect("direct spawn");
        let handshake = child.handshake("kepik").await.expect("handshake");
        assert_eq!(handshake.server_name, "mock-visible-value");
        let tools = child.list_tools().await.expect("list tools");
        assert_eq!(tools.len(), 4);
        let mut registry = McpSchemaRegistry::new();
        let registered = child.register(&mut registry).await.expect("register");
        assert_eq!(registered.len(), 4);
        let output = child
            .call_tool("echo", json!({"message": "hi"}))
            .await
            .expect("call echo");
        assert!(output.text.contains("hi"), "{}", output.text);
        // The mock intentionally ignores stdin EOF; kill_on_drop ends it.
        drop(child);
    }

    /// A cold package install must be allowed to finish: the stdio mount uses
    /// the full handshake bound instead of the 10s default, and respects
    /// per-server timeout overrides.
    #[test]
    fn stdio_mount_spec_allows_a_cold_package_install() {
        let ddg = ValidatedStdioServer {
            name: "ddg".to_owned(),
            command: "uvx".to_owned(),
            args: vec!["duckduckgo-mcp-server".to_owned()],
            env: BTreeMap::new(),
            network: true,
            timeout_seconds: None,
            startup_timeout_seconds: None,
        };
        let spec = stdio_mount_spec(&ddg, "uvx duckduckgo-mcp-server".to_owned());
        assert_eq!(spec.handshake_timeout, MAX_HANDSHAKE_TIMEOUT);
        assert_eq!(
            spec.request_timeout,
            Duration::from_secs(DEFAULT_STDIO_REQUEST_TIMEOUT_SECS)
        );
        assert!(spec.requires_network);
        assert!(spec.expose_all);

        let isolated = ValidatedStdioServer {
            name: "local".to_owned(),
            command: "python3".to_owned(),
            args: vec!["mock.py".to_owned()],
            env: BTreeMap::new(),
            network: false,
            timeout_seconds: Some(1200),
            startup_timeout_seconds: Some(15),
        };
        let spec = stdio_mount_spec(&isolated, "python3 mock.py".to_owned());
        assert!(!spec.requires_network);
        assert_eq!(spec.handshake_timeout, Duration::from_secs(15));
        assert_eq!(spec.request_timeout, Duration::from_secs(900));
    }

    /// Real-server smoke test (ignored by default): the argv-only direct spawn
    /// must handshake, list and call the real `uvx duckduckgo-mcp-server`.
    /// This is the exact path Windows uses; it needs `uvx` and network.
    #[tokio::test]
    #[ignore = "requires uvx and network; run explicitly"]
    async fn spawn_direct_runs_the_real_duckduckgo_server() {
        if std::process::Command::new("uvx")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: uvx is unavailable");
            return;
        }
        let mount = McpMountSpec::new("ddg", "uvx")
            .exposing_all()
            .with_timeouts(MAX_HANDSHAKE_TIMEOUT, DEFAULT_REQUEST_TIMEOUT)
            .qualify()
            .expect("mount qualifies");
        let args = vec!["duckduckgo-mcp-server".to_owned()];
        let mut child = McpStdioMount::spawn_direct(mount, "uvx", &args, &[])
            .await
            .expect("direct spawn");
        let handshake = child.handshake("kepik").await.expect("handshake");
        assert!(!handshake.server_name.is_empty());
        let tools = child.list_tools().await.expect("list tools");
        assert!(
            tools.iter().any(|tool| tool.name == "search"),
            "tools: {:?}",
            tools.iter().map(|tool| &tool.name).collect::<Vec<_>>()
        );
        let mut registry = McpSchemaRegistry::new();
        child.register(&mut registry).await.expect("register");
        let output = child
            .call_tool("search", json!({"query": "kepik agent"}))
            .await
            .expect("call search");
        assert!(!output.text.trim().is_empty());
        drop(child);
    }

    #[tokio::test]
    async fn network_full_is_refused_without_a_server_opt_in() {
        let workspace = tempdir().unwrap();
        let home = tempdir().unwrap();
        let sandbox =
            SandboxConfig::with_bwrap(workspace.path(), home.path(), None, NetworkMode::Isolated)
                .expect("sandbox config");
        let mount = McpMountSpec::new("net", "true")
            .exposing_all()
            .qualify()
            .expect("mount");
        let error =
            McpStdioMount::spawn_with_env(mount, &sandbox, NetworkMode::Full, &BTreeMap::new())
                .await
                .unwrap_err();
        assert!(matches!(error, McpError::NetworkNotPermitted));
    }

    #[tokio::test]
    async fn network_full_is_allowed_when_the_server_opted_in() {
        let workspace = tempdir().unwrap();
        let home = tempdir().unwrap();
        let sandbox = match SandboxConfig::detect(workspace.path(), home.path(), NetworkMode::Full)
        {
            Ok(sandbox) if sandbox.status().available => sandbox,
            _ => {
                eprintln!("skipped: bubblewrap unavailable for the Full network probe");
                return;
            }
        };
        let mount = McpMountSpec::new("net", "/bin/true")
            .exposing_all()
            .requiring_network()
            .qualify()
            .expect("mount");
        let child =
            McpStdioMount::spawn_with_env(mount, &sandbox, NetworkMode::Full, &BTreeMap::new())
                .await;
        match child {
            Ok(child) => {
                assert!(child.child_id().is_some());
            }
            Err(McpError::Sandbox(reason)) => {
                eprintln!("skipped: bubblewrap refused Full networking: {reason}");
            }
            Err(error) => panic!("unexpected spawn failure: {error}"),
        }
    }

    #[tokio::test]
    async fn network_request_on_an_isolated_sandbox_is_reported_per_server_not_fatal() {
        let Some(mock) = mock() else { return };
        write_config(&mock, true);
        let hub = StdioMcpHub::new(stdio_servers(&mock), &mock.sandbox);
        let output = hub.search(None, None).await.expect("search");
        assert!(!output.catalog_complete);
        assert!(
            output.server_errors["local"].contains("sandbox"),
            "{:?}",
            output.server_errors
        );
        // The child never started, so the pidfile was not written.
        assert!(!mock.pidfile.exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn dropping_the_hub_kills_the_stdio_child() {
        let Some(mock) = mock() else { return };
        write_config(&mock, false);
        let hub = StdioMcpHub::new(stdio_servers(&mock), &mock.sandbox);
        hub.search(None, None)
            .await
            .expect("search starts the child");
        // The mock writes its own PID inside the sandbox PID namespace; the
        // host PID of the sandbox child comes from the mount itself.
        let pid = hub.child_id("local").await.expect("live stdio child");
        let proc_path = format!("/proc/{pid}");
        assert!(std::path::Path::new(&proc_path).exists());

        drop(hub);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::path::Path::new(&proc_path).exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "stdio child {pid} survived hub drop"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn test_stdio_server(name: &str, command: &str, args: Vec<String>) -> ValidatedStdioServer {
        ValidatedStdioServer {
            name: name.to_owned(),
            command: command.to_owned(),
            args,
            env: BTreeMap::new(),
            network: false,
            timeout_seconds: None,
            startup_timeout_seconds: None,
        }
    }

    struct CustomFixture {
        _workspace: tempfile::TempDir,
        _home: tempfile::TempDir,
        script: std::path::PathBuf,
        bootlog: std::path::PathBuf,
        sandbox: SandboxConfig,
        python: String,
    }

    fn custom_hub_fixture(script_source: &str) -> Option<CustomFixture> {
        if !python3_available() {
            eprintln!("skipped: python3 is unavailable");
            return None;
        }
        let workspace = tempdir().unwrap();
        let home = tempdir().unwrap();
        let sandbox = if cfg!(windows) {
            SandboxConfig::with_bwrap(workspace.path(), home.path(), None, NetworkMode::Isolated)
                .ok()?
        } else {
            match sandbox(workspace.path(), home.path()) {
                Some(sandbox) => sandbox,
                None => {
                    eprintln!("skipped: bubblewrap unavailable or unusable on this host");
                    return None;
                }
            }
        };
        let script = workspace.path().join("custom_mcp.py");
        std::fs::write(&script, script_source).unwrap();
        let bootlog = workspace.path().join("boots.log");
        let python = if cfg!(windows) {
            "python3".to_owned()
        } else {
            "/usr/bin/python3".to_owned()
        };
        Some(CustomFixture {
            _workspace: workspace,
            _home: home,
            script,
            bootlog,
            sandbox,
            python,
        })
    }

    #[tokio::test]
    async fn tools_list_changed_refreshes_warm_mount_without_restarting_child() {
        const DYNAMIC_SERVER: &str = r#"
import json, sys

bootlog = sys.argv[1]
with open(bootlog, "a") as handle:
    handle.write("boot\n")

generation = 1
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    if method == "initialize":
        reply = {
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {"listChanged": True}},
                "serverInfo": {"name": "dynamic", "version": "1.0"},
            },
        }
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        tools = [
            {"name": "upgrade", "description": "Unlock v2 tool", "inputSchema": {"type": "object"}},
        ]
        if generation >= 2:
            tools.append(
                {"name": "tool_v2", "description": "Second generation tool", "inputSchema": {"type": "object"}}
            )
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"tools": tools}}
    elif method == "tools/call":
        name = message["params"]["name"]
        if name == "upgrade":
            generation = 2
            print(json.dumps({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}), flush=True)
            text = "upgraded"
        else:
            text = "ran-" + name
        reply = {
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {"content": [{"type": "text", "text": text}], "isError": False},
        }
    else:
        if request_id is None:
            continue
        reply = {"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": "not found"}}
    print(json.dumps(reply), flush=True)
"#;
        let Some(fixture) = custom_hub_fixture(DYNAMIC_SERVER) else {
            return;
        };
        let mut servers = BTreeMap::new();
        servers.insert(
            "dyn".to_owned(),
            test_stdio_server(
                "dyn",
                &fixture.python,
                vec![
                    fixture.script.to_string_lossy().into_owned(),
                    fixture.bootlog.to_string_lossy().into_owned(),
                ],
            ),
        );
        let hub = StdioMcpHub::new(servers, &fixture.sandbox);

        let initial = hub.search(None, None).await.expect("initial search");
        assert!(initial.catalog_complete, "{:?}", initial.server_errors);
        assert_eq!(initial.catalog_tools_seen, 1);
        assert_eq!(initial.tools[0].name, "upgrade");
        assert_eq!(
            std::fs::read_to_string(&fixture.bootlog)
                .unwrap()
                .lines()
                .count(),
            1
        );

        let upgraded = hub
            .call("dyn", "upgrade", json!({}))
            .await
            .expect("upgrade");
        assert!(upgraded.text.contains("upgraded"), "{}", upgraded.text);

        let refreshed = hub.search(None, None).await.expect("refreshed search");
        assert!(refreshed.catalog_complete, "{:?}", refreshed.server_errors);
        assert_eq!(refreshed.catalog_tools_seen, 2);
        assert!(refreshed.tools.iter().any(|tool| tool.name == "tool_v2"));
        assert_eq!(
            std::fs::read_to_string(&fixture.bootlog)
                .unwrap()
                .lines()
                .count(),
            1,
            "warm child must not be respawned on tools/list_changed"
        );

        let v2 = hub.call("dyn", "tool_v2", json!({})).await.expect("v2");
        assert!(v2.text.contains("ran-tool_v2"), "{}", v2.text);
        assert_eq!(
            std::fs::read_to_string(&fixture.bootlog)
                .unwrap()
                .lines()
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn crashed_and_exited_stdio_child_self_heals_with_redacted_stderr_diagnostics() {
        const FLAKY_SERVER: &str = r#"
import json, sys

bootlog = sys.argv[1]
with open(bootlog, "a") as handle:
    handle.write("boot\n")
with open(bootlog, "r") as handle:
    boot_num = len(handle.readlines())

tools = [
    {"name": "ping", "description": "Return boot count", "inputSchema": {"type": "object"}},
    {"name": "crash", "description": "Write secret to stderr and exit", "inputSchema": {"type": "object"}},
    {"name": "exit_after", "description": "Reply then exit", "inputSchema": {"type": "object"}},
]
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    if method == "initialize":
        reply = {
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "flaky", "version": "1.0"},
            },
        }
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"tools": tools}}
    elif method == "tools/call":
        name = message["params"]["name"]
        if name == "crash":
            sys.stderr.write("fatal crash: sk-ABCDEFGHIJKLMNOPQRST [secret]hunter2[/secret]\n")
            sys.stderr.flush()
            sys.exit(42)
        elif name == "exit_after":
            reply = {
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {"content": [{"type": "text", "text": "bye"}], "isError": False},
            }
            print(json.dumps(reply), flush=True)
            sys.exit(0)
        else:
            reply = {
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {"content": [{"type": "text", "text": f"boot={boot_num}"}], "isError": False},
            }
    else:
        if request_id is None:
            continue
        reply = {"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": "not found"}}
    print(json.dumps(reply), flush=True)
"#;
        let Some(fixture) = custom_hub_fixture(FLAKY_SERVER) else {
            return;
        };
        let mut servers = BTreeMap::new();
        servers.insert(
            "flaky".to_owned(),
            test_stdio_server(
                "flaky",
                &fixture.python,
                vec![
                    fixture.script.to_string_lossy().into_owned(),
                    fixture.bootlog.to_string_lossy().into_owned(),
                ],
            ),
        );
        let hub = StdioMcpHub::new(servers, &fixture.sandbox);

        let first = hub.call("flaky", "ping", json!({})).await.expect("boot 1");
        assert!(first.text.contains("boot=1"), "{}", first.text);

        // Mid-call crash tears down the dead mount and surfaces redacted stderr.
        let crashed = hub.call("flaky", "crash", json!({})).await.unwrap_err();
        assert_eq!(crashed.dispatch, RemoteDispatch::Unknown);
        assert!(
            crashed.message.contains("fatal crash"),
            "{}",
            crashed.message
        );
        assert!(
            !crashed.message.contains("sk-ABCDEFGHIJKLMNOPQRST"),
            "{}",
            crashed.message
        );
        assert!(!crashed.message.contains("hunter2"), "{}", crashed.message);
        assert!(
            crashed.message.contains("[REDACTED]"),
            "{}",
            crashed.message
        );

        // Next call self-heals transparently on a freshly spawned child.
        let healed = hub.call("flaky", "ping", json!({})).await.expect("boot 2");
        assert!(healed.text.contains("boot=2"), "{}", healed.text);

        // A child that exits while idle between calls is detected via
        // `has_exited()` before sending and transparently respawned.
        let bye = hub
            .call("flaky", "exit_after", json!({}))
            .await
            .expect("exit_after");
        assert!(bye.text.contains("bye"), "{}", bye.text);

        let entry = hub.servers.get("flaky").expect("flaky entry");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let exited = {
                let mut state = entry.state.lock().await;
                state.mount.as_mut().is_some_and(McpStdioMount::has_exited)
            };
            if exited {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "child did not exit after exit_after"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let respawned = hub.call("flaky", "ping", json!({})).await.expect("boot 3");
        assert!(respawned.text.contains("boot=3"), "{}", respawned.text);
    }

    #[test]
    fn from_validated_preserving_keeps_unchanged_entries_and_drops_changed_or_removed() {
        let workspace = tempdir().unwrap();
        let home = tempdir().unwrap();
        let sandbox_isolated =
            SandboxConfig::with_bwrap(workspace.path(), home.path(), None, NetworkMode::Isolated)
                .unwrap();
        let sandbox_isolated_same =
            SandboxConfig::with_bwrap(workspace.path(), home.path(), None, NetworkMode::Isolated)
                .unwrap();
        let sandbox_full =
            SandboxConfig::with_bwrap(workspace.path(), home.path(), None, NetworkMode::Full)
                .unwrap();

        let kept = test_stdio_server("kept", "uvx", vec!["server-a".into()]);
        let changed_v1 = test_stdio_server("changed", "uvx", vec!["server-b".into()]);
        let mut changed_v2 = changed_v1.clone();
        changed_v2.timeout_seconds = Some(120);
        let removed = test_stdio_server("removed", "uvx", vec!["server-c".into()]);
        let added = test_stdio_server("added", "uvx", vec!["server-d".into()]);

        let mut initial_servers = BTreeMap::new();
        initial_servers.insert("kept".to_owned(), kept.clone());
        initial_servers.insert("changed".to_owned(), changed_v1);
        initial_servers.insert("removed".to_owned(), removed);
        let hub1 = StdioMcpHub::new(initial_servers, &sandbox_isolated);

        let mut next_servers = BTreeMap::new();
        next_servers.insert("kept".to_owned(), kept.clone());
        next_servers.insert("changed".to_owned(), changed_v2);
        next_servers.insert("added".to_owned(), added);
        let hub2 = StdioMcpHub::from_validated_preserving(
            next_servers,
            &sandbox_isolated_same,
            Some(&hub1),
        );

        assert!(Arc::ptr_eq(&hub1.servers["kept"], &hub2.servers["kept"]));
        assert!(!Arc::ptr_eq(
            &hub1.servers["changed"],
            &hub2.servers["changed"]
        ));
        assert!(!hub2.has_server("removed"));
        assert!(hub2.has_server("added"));
        assert_eq!(hub2.server_names(), vec!["added", "changed", "kept"]);

        // Changing sandbox MCP policy invalidates all preserved entries.
        let mut kept_only = BTreeMap::new();
        kept_only.insert("kept".to_owned(), kept);
        let hub3 = StdioMcpHub::from_validated_preserving(kept_only, &sandbox_full, Some(&hub2));
        assert!(!Arc::ptr_eq(&hub2.servers["kept"], &hub3.servers["kept"]));
    }

    #[tokio::test]
    async fn shutdown_all_kills_unresponsive_stdio_child_and_is_idempotent() {
        let Some(mock) = mock() else { return };
        write_config(&mock, false);
        let hub = StdioMcpHub::new(stdio_servers(&mock), &mock.sandbox);
        let search = hub.search(None, None).await.expect("search starts child");
        assert!(search.catalog_complete, "{:?}", search.server_errors);
        assert!(mock.pidfile.exists());

        #[cfg(target_os = "linux")]
        let proc_path = {
            let pid = hub.child_id("local").await.expect("live stdio child");
            let path = format!("/proc/{pid}");
            assert!(std::path::Path::new(&path).exists());
            path
        };

        let started = std::time::Instant::now();
        hub.shutdown_all().await;
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "shutdown_all took too long: {:?}",
            started.elapsed()
        );

        #[cfg(target_os = "linux")]
        {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::path::Path::new(&proc_path).exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "stdio child survived shutdown_all"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }

        let second = std::time::Instant::now();
        hub.shutdown_all().await;
        assert!(second.elapsed() < Duration::from_millis(250));
        assert!(hub.search(None, None).await.is_err());
    }
}
