//! MCP stdio mount boundary: JSON-RPC framing, lifecycle, capability mediation,
//! mounted schema registry, redacted output and cancellation.
//!
//! Nothing in this module registers, advertises or enables an MCP tool. A
//! caller must qualify a mount, spawn it through the shared sandbox planner,
//! complete the handshake, and register only the tools the mount declared.
//!
//! Boundaries this module holds:
//!
//! - A mount is refused unless it declares either a non-empty, well-formed
//!   allowlist or the explicit wildcard mode, a supported protocol version,
//!   and bounded timeouts. Network access is opt-in: the declaration records
//!   the request, and the spawn boundary grants `Full` only when it was
//!   declared. `QualifiedMount` is the only spawn/register input, so an
//!   unqualified mount cannot reach a process.
//! - Framing is one JSON-RPC message per `\n`-terminated line, bounded before
//!   allocation, and resumable: partial frames survive a dropped read future so
//!   cancellation cannot corrupt the stream.
//! - Server-initiated requests are refused with `-32601` and never served;
//!   notifications are skipped under a bound. An unrelated response id fails
//!   closed rather than being matched to the wrong call.
//! - Every tool text output passes the shared serving redactor and is reported
//!   as untrusted data. Non-text content is counted, never decoded.
//! - Cancellation is explicit: the caller supplies a `McpCancellation`, the
//!   mount notifies the server with `notifications/cancelled`, and any late
//!   response for that id is discarded.

#[cfg(not(windows))]
use super::process::configure_sandboxed_command;
use super::redact;
use super::sandbox::{NetworkMode, SandboxConfig};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::process::Stdio;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::watch;
use tokio::time::timeout;

/// Protocol version this client requests when a mount does not pin one.
pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// Protocol versions this client can negotiate. A server answering with
/// anything else is refused rather than tolerated.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];

/// Maximum encoded frame, checked before allocation and before write.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_MOUNT_ID_BYTES: usize = 128;
pub const MAX_COMMAND_BYTES: usize = 8 * 1024;
pub const MAX_TOOL_NAME_BYTES: usize = 128;
pub const MAX_TOOLS_PER_MOUNT: usize = 512;
pub const MAX_SCHEMA_BYTES: usize = 64 * 1024;
pub const MAX_TOOL_OUTPUT_BYTES: usize = 1024 * 1024;
pub const MAX_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Bounded number of notifications, server requests or stale responses that may
/// precede the awaited response before the connection fails closed.
const MAX_SKIPPED_MESSAGES: usize = 64;

/// Upper bound on `tools/list` pages fetched for one catalog refresh.
const MAX_LIST_PAGES: usize = 8;

const JSONRPC_VERSION: &str = "2.0";
const METHOD_INITIALIZE: &str = "initialize";
const METHOD_INITIALIZED: &str = "notifications/initialized";
const METHOD_CANCELLED: &str = "notifications/cancelled";
const METHOD_LIST_TOOLS: &str = "tools/list";
const METHOD_CALL_TOOL: &str = "tools/call";
const CODE_METHOD_NOT_FOUND: i64 = -32601;

/// Provider-visible name of a mounted tool: `mcp.<mount>.<tool>`. Builtin tool
/// names never contain a dot, so a mounted name cannot shadow one.
pub fn provider_tool_name(mount_id: &str, tool: &str) -> String {
    format!("mcp.{mount_id}.{tool}")
}

pub(crate) fn valid_mount_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MOUNT_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// A tool name accepted from a server: ASCII alphanumerics plus `-`, `_`, `.`.
pub fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_TOOL_NAME_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MountRefusal {
    #[error("mount id must be 1..=128 characters of [A-Za-z0-9_-]")]
    InvalidMountId,
    #[error("mount command must be non-empty, at most 8192 bytes, and free of NUL bytes")]
    InvalidCommand,
    #[error("mount declares no exposed tools; an empty capability set cannot be mounted")]
    NoExposedTools,
    #[error("mount declares {count} tools, above the limit of {limit}")]
    TooManyTools { count: usize, limit: usize },
    #[error("mount tool name '{0}' is not a valid MCP tool name")]
    InvalidToolName(String),
    #[error("mount protocol version '{0}' is not supported")]
    UnsupportedProtocolVersion(String),
    #[error("mount handshake timeout must be 1 ms..=60 s")]
    InvalidHandshakeTimeout,
    #[error("mount request timeout must be 1 ms..=300 s")]
    InvalidRequestTimeout,
    #[error("MCP network access was requested without an operator opt-in")]
    NetworkNotPermitted,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegistryError {
    #[error("mount '{0}' is already registered")]
    AlreadyMounted(String),
    #[error("mount '{0}' is not registered")]
    UnknownMount(String),
    #[error("tool name '{0}' is not a valid MCP tool name")]
    InvalidToolName(String),
    #[error("mount '{mount}' would register {count} tools, above the limit of {limit}")]
    TooManyTools {
        mount: String,
        count: usize,
        limit: usize,
    },
    #[error("mount '{mount}' lists tool '{tool}' more than once")]
    DuplicateTool { mount: String, tool: String },
    #[error("mount '{mount}' does not expose tool '{tool}'")]
    CapabilityDenied { mount: String, tool: String },
    #[error("mount '{mount}' has not registered tool '{tool}'")]
    UnregisteredTool { mount: String, tool: String },
    #[error("tool '{tool}' schema is invalid: {reason}")]
    InvalidSchema { tool: String, reason: String },
    #[error("tool '{tool}' schema is {bytes} bytes, above the limit of {limit}")]
    SchemaTooLarge {
        tool: String,
        bytes: usize,
        limit: usize,
    },
}

#[derive(Debug, Error)]
pub enum McpError {
    #[error("MCP mount is not qualified: {0}")]
    MountRefused(#[from] MountRefusal),
    #[error("MCP schema registry refused the mount: {0}")]
    RegistryRefused(#[from] RegistryError),
    #[error("MCP connection is not initialized")]
    NotInitialized,
    #[error("MCP connection is already initialized")]
    AlreadyInitialized,
    #[error("MCP handshake timed out")]
    HandshakeTimeout,
    #[error("MCP request '{method}' timed out")]
    RequestTimeout { method: String },
    #[error("MCP stream closed before a message arrived")]
    StreamClosed,
    #[error("MCP stream ended inside a frame")]
    IncompleteFrame,
    #[error("MCP frame exceeds the maximum size of {limit} bytes")]
    FrameTooLarge { limit: usize },
    #[error("MCP frame is not a valid JSON-RPC message: {0}")]
    InvalidMessage(String),
    #[error("MCP response id {actual} does not match request id {expected}")]
    ResponseIdMismatch { expected: u64, actual: u64 },
    #[error("MCP server returned error {code}: {message}")]
    Remote { code: i64, message: String },
    #[error("MCP request was cancelled")]
    Cancelled,
    #[error("MCP server protocol version '{0}' is not supported")]
    UnsupportedProtocolVersion(String),
    #[error("MCP mount does not expose tool '{tool}'")]
    CapabilityDenied { tool: String },
    #[error("MCP tool arguments for '{tool}' were rejected: {reason}")]
    ArgumentsRejected { tool: String, reason: String },
    #[error("MCP tool '{tool}' has not been registered in the mounted schema registry")]
    UnregisteredTool { tool: String },
    #[error("MCP tool output exceeds the maximum size of {limit} bytes")]
    OutputTooLarge { limit: usize },
    #[error("MCP sandbox refused the mount: {0}")]
    Sandbox(String),
    #[error("MCP mount process did not provide piped stdio")]
    StdioUnavailable,
    #[error("MCP mount did not exit before the close timeout")]
    CloseTimeout,
    #[error("MCP mounts cannot use network access in this lane")]
    NetworkNotPermitted,
    #[error("MCP io failure: {0}")]
    Io(#[from] io::Error),
}

/// A mount request before any boundary check has run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpMountSpec {
    pub id: String,
    pub command: String,
    pub exposes: Vec<String>,
    /// Wildcard capability mode: any valid tool name the server lists is
    /// exposed. Mutually exclusive with an explicit allowlist; the last
    /// builder call wins.
    pub expose_all: bool,
    pub protocol_version: Option<String>,
    pub handshake_timeout: Duration,
    pub request_timeout: Duration,
    pub requires_network: bool,
}

impl McpMountSpec {
    pub fn new(id: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            command: command.into(),
            exposes: Vec::new(),
            expose_all: false,
            protocol_version: None,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            requires_network: false,
        }
    }

    /// Declare the ceiling of tools this mount may expose. The list is a
    /// maximum, never a floor: a server tool outside it is refused.
    pub fn exposing<I, S>(mut self, tools: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.expose_all = false;
        self.exposes = tools.into_iter().map(Into::into).collect();
        self
    }

    /// Expose any valid tool the server lists. This is the user-installed
    /// server mode: the server's own `tools/list` is the catalog, bounded by
    /// [`MAX_TOOLS_PER_MOUNT`] and validated by the mounted schema registry.
    pub fn exposing_all(mut self) -> Self {
        self.expose_all = true;
        self.exposes.clear();
        self
    }

    pub fn with_protocol_version(mut self, version: impl Into<String>) -> Self {
        self.protocol_version = Some(version.into());
        self
    }

    pub fn with_timeouts(mut self, handshake: Duration, request: Duration) -> Self {
        self.handshake_timeout = handshake;
        self.request_timeout = request;
        self
    }

    pub fn requiring_network(mut self) -> Self {
        self.requires_network = true;
        self
    }

    /// The one qualification gate. Everything downstream takes a
    /// `QualifiedMount`, so a refused spec cannot reach a process or a registry.
    pub fn qualify(&self) -> Result<QualifiedMount, MountRefusal> {
        if !valid_mount_id(&self.id) {
            return Err(MountRefusal::InvalidMountId);
        }
        let command = self.command.trim();
        if command.is_empty() || command.len() > MAX_COMMAND_BYTES || command.contains('\0') {
            return Err(MountRefusal::InvalidCommand);
        }
        if !self.expose_all && self.exposes.is_empty() {
            return Err(MountRefusal::NoExposedTools);
        }
        if !self.expose_all && self.exposes.len() > MAX_TOOLS_PER_MOUNT {
            return Err(MountRefusal::TooManyTools {
                count: self.exposes.len(),
                limit: MAX_TOOLS_PER_MOUNT,
            });
        }
        let mut exposes = BTreeSet::new();
        if !self.expose_all {
            for tool in &self.exposes {
                if !valid_tool_name(tool) {
                    return Err(MountRefusal::InvalidToolName(tool.clone()));
                }
                exposes.insert(tool.clone());
            }
        }
        let protocol_version = self
            .protocol_version
            .clone()
            .unwrap_or_else(|| MCP_PROTOCOL_VERSION.to_owned());
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&protocol_version.as_str()) {
            return Err(MountRefusal::UnsupportedProtocolVersion(protocol_version));
        }
        if self.handshake_timeout.is_zero() || self.handshake_timeout > MAX_HANDSHAKE_TIMEOUT {
            return Err(MountRefusal::InvalidHandshakeTimeout);
        }
        if self.request_timeout.is_zero() || self.request_timeout > MAX_REQUEST_TIMEOUT {
            return Err(MountRefusal::InvalidRequestTimeout);
        }
        Ok(QualifiedMount {
            id: self.id.clone(),
            command: command.to_owned(),
            protocol_version,
            exposes,
            exposes_all: self.expose_all,
            requires_network: self.requires_network,
            handshake_timeout: self.handshake_timeout,
            request_timeout: self.request_timeout,
        })
    }
}

/// Proof that the mount declaration passed the qualification gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedMount {
    id: String,
    command: String,
    protocol_version: String,
    exposes: BTreeSet<String>,
    exposes_all: bool,
    requires_network: bool,
    handshake_timeout: Duration,
    request_timeout: Duration,
}

impl QualifiedMount {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    pub fn protocol_version(&self) -> &str {
        &self.protocol_version
    }

    pub fn exposes(&self) -> &BTreeSet<String> {
        &self.exposes
    }

    /// Whether the mount declared the wildcard capability mode.
    pub fn exposes_all(&self) -> bool {
        self.exposes_all
    }

    /// Whether the mount explicitly opted in to network access. The spawn
    /// boundary grants `NetworkMode::Full` only when this is true.
    pub fn requires_network(&self) -> bool {
        self.requires_network
    }

    /// Capability check used before any tool call reaches the transport.
    /// Wildcard mounts accept any valid MCP tool name; explicit mounts keep
    /// the exact allowlist they declared.
    pub fn exposes_tool(&self, tool: &str) -> bool {
        if self.exposes_all {
            valid_tool_name(tool)
        } else {
            self.exposes.contains(tool)
        }
    }

    pub fn handshake_timeout(&self) -> Duration {
        self.handshake_timeout
    }

    pub fn request_timeout(&self) -> Duration {
        self.request_timeout
    }
}

impl TryFrom<McpMountSpec> for QualifiedMount {
    type Error = MountRefusal;

    fn try_from(spec: McpMountSpec) -> Result<Self, Self::Error> {
        spec.qualify()
    }
}

/// A tool description as returned by `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolSchema {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    #[serde(
        default,
        rename = "outputSchema",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_schema: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl McpToolSchema {
    /// An empty object-typed input schema, for callers that build descriptors
    /// without a server round trip.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            input_schema: json!({"type": "object", "properties": {}}),
            output_schema: None,
            extra: Map::new(),
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }
}

/// One tool as it exists inside a mounted registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisteredTool {
    pub mount: String,
    pub provider_name: String,
    pub schema: McpToolSchema,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct RegisteredMount {
    exposes: BTreeSet<String>,
    exposes_all: bool,
    tools: BTreeMap<String, McpToolSchema>,
}

/// The mounted schema registry. It knows only what a mount declared and what
/// that mount's server actually returned; nothing else is reachable.
#[derive(Debug, Clone, Default)]
pub struct McpSchemaRegistry {
    mounts: BTreeMap<String, RegisteredMount>,
}

impl McpSchemaRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.mounts.is_empty()
    }

    pub fn len(&self) -> usize {
        self.mounts.len()
    }

    pub fn mount_ids(&self) -> impl Iterator<Item = &str> {
        self.mounts.keys().map(String::as_str)
    }

    /// Validate every tool against the mount's declared capability set and its
    /// schema rules. Validation is atomic: on any refusal nothing is stored.
    pub fn register_mount(
        &mut self,
        mount: &QualifiedMount,
        tools: Vec<McpToolSchema>,
    ) -> Result<Vec<RegisteredTool>, RegistryError> {
        if self.mounts.contains_key(mount.id()) {
            return Err(RegistryError::AlreadyMounted(mount.id().to_owned()));
        }
        if tools.len() > MAX_TOOLS_PER_MOUNT {
            return Err(RegistryError::TooManyTools {
                mount: mount.id().to_owned(),
                count: tools.len(),
                limit: MAX_TOOLS_PER_MOUNT,
            });
        }
        let mut validated: BTreeMap<String, McpToolSchema> = BTreeMap::new();
        for tool in tools {
            if !valid_tool_name(&tool.name) {
                return Err(RegistryError::InvalidToolName(tool.name));
            }
            if !mount.exposes_tool(&tool.name) {
                return Err(RegistryError::CapabilityDenied {
                    mount: mount.id().to_owned(),
                    tool: tool.name,
                });
            }
            if validated.contains_key(&tool.name) {
                return Err(RegistryError::DuplicateTool {
                    mount: mount.id().to_owned(),
                    tool: tool.name,
                });
            }
            validate_tool_schema(&tool)?;
            validated.insert(tool.name.clone(), tool);
        }
        let registered = validated
            .values()
            .map(|schema| RegisteredTool {
                mount: mount.id().to_owned(),
                provider_name: provider_tool_name(mount.id(), &schema.name),
                schema: schema.clone(),
            })
            .collect::<Vec<_>>();
        self.mounts.insert(
            mount.id().to_owned(),
            RegisteredMount {
                exposes: mount.exposes().clone(),
                exposes_all: mount.exposes_all(),
                tools: validated,
            },
        );
        Ok(registered)
    }

    /// Resolve a mounted tool, refusing unknown mounts and undeclared tools.
    pub fn authorize(&self, mount_id: &str, tool: &str) -> Result<RegisteredTool, RegistryError> {
        let mount = self
            .mounts
            .get(mount_id)
            .ok_or_else(|| RegistryError::UnknownMount(mount_id.to_owned()))?;
        if !(mount.exposes_all || mount.exposes.contains(tool)) {
            return Err(RegistryError::CapabilityDenied {
                mount: mount_id.to_owned(),
                tool: tool.to_owned(),
            });
        }
        let schema = mount
            .tools
            .get(tool)
            .ok_or_else(|| RegistryError::UnregisteredTool {
                mount: mount_id.to_owned(),
                tool: tool.to_owned(),
            })?;
        Ok(RegisteredTool {
            mount: mount_id.to_owned(),
            provider_name: provider_tool_name(mount_id, tool),
            schema: schema.clone(),
        })
    }

    pub fn all_tools(&self) -> Vec<RegisteredTool> {
        self.mounts
            .iter()
            .flat_map(|(mount_id, mount)| {
                mount.tools.values().map(move |schema| RegisteredTool {
                    mount: mount_id.clone(),
                    provider_name: provider_tool_name(mount_id, &schema.name),
                    schema: schema.clone(),
                })
            })
            .collect()
    }
}

fn validate_tool_schema(tool: &McpToolSchema) -> Result<(), RegistryError> {
    validate_object_schema(&tool.name, "inputSchema", &tool.input_schema)?;
    if let Some(output) = &tool.output_schema {
        validate_object_schema(&tool.name, "outputSchema", output)?;
    }
    let bytes = serde_json::to_vec(tool)
        .map_err(|error| RegistryError::InvalidSchema {
            tool: tool.name.clone(),
            reason: format!("schema is not serializable: {error}"),
        })?
        .len();
    if bytes > MAX_SCHEMA_BYTES {
        return Err(RegistryError::SchemaTooLarge {
            tool: tool.name.clone(),
            bytes,
            limit: MAX_SCHEMA_BYTES,
        });
    }
    Ok(())
}

/// Structural JSON Schema check, restricted to the object-typed subset an MCP
/// tool arguments object must satisfy. This is validation, not authority.
fn validate_object_schema(tool: &str, kind: &str, schema: &Value) -> Result<(), RegistryError> {
    let invalid = |reason: &str| RegistryError::InvalidSchema {
        tool: tool.to_owned(),
        reason: format!("{kind} {reason}"),
    };
    let object = schema
        .as_object()
        .ok_or_else(|| invalid("must be a JSON object"))?;
    match object.get("type") {
        Some(Value::String(kind_value)) if kind_value == "object" => {}
        Some(Value::String(other)) => {
            return Err(invalid(&format!(
                "type must be \"object\", found \"{other}\""
            )));
        }
        Some(_) => return Err(invalid("type must be the string \"object\"")),
        None => return Err(invalid("must declare type \"object\"")),
    }
    let properties = match object.get("properties") {
        Some(properties) => Some(
            properties
                .as_object()
                .ok_or_else(|| invalid("properties must be a JSON object"))?,
        ),
        None => None,
    };
    if let Some(required) = object.get("required") {
        let required = required
            .as_array()
            .ok_or_else(|| invalid("required must be an array"))?;
        for entry in required {
            let name = entry
                .as_str()
                .ok_or_else(|| invalid("required entries must be strings"))?;
            match properties {
                Some(properties) if properties.contains_key(name) => {}
                Some(_) => {
                    return Err(invalid(&format!(
                        "required property '{name}' is not declared in properties"
                    )));
                }
                None => {
                    return Err(invalid(
                        "required cannot be used without declaring properties",
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Caller-driven cancellation for one in-flight request.
#[derive(Debug, Clone)]
pub struct McpCancellation {
    sender: watch::Sender<bool>,
}

impl Default for McpCancellation {
    fn default() -> Self {
        Self::new()
    }
}

impl McpCancellation {
    pub fn new() -> Self {
        let (sender, _receiver) = watch::channel(false);
        Self { sender }
    }

    pub fn cancel(&self) {
        let _ = self.sender.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.sender.borrow()
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.sender.subscribe()
    }
}

async fn wait_for_cancel(mut receiver: watch::Receiver<bool>) {
    loop {
        if *receiver.borrow_and_update() {
            return;
        }
        if receiver.changed().await.is_err() {
            // The caller dropped the handle without cancelling; never spin.
            std::future::pending::<()>().await;
        }
    }
}

/// Handshake result: what the server claimed about itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpHandshake {
    pub protocol_version: String,
    pub server_name: String,
    pub server_version: String,
    pub capabilities: Value,
}

/// Redacted, untrusted-classified tool output.
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolOutput {
    pub mount: String,
    pub tool: String,
    pub text: String,
    pub is_error: bool,
    /// Label of the redaction that occurred, if any.
    pub redacted: Option<String>,
    /// Content entries that were not text and were therefore not decoded.
    pub omitted_non_text: usize,
    pub untrusted: bool,
}

impl McpToolOutput {
    /// Metadata a caller can attach to the resulting tool result. The untrusted
    /// marker is unconditional: MCP output is server-supplied data.
    pub fn to_meta(&self) -> Value {
        let mut meta = Map::new();
        meta.insert("untrusted".into(), Value::Bool(true));
        meta.insert("mcp_mount".into(), Value::String(self.mount.clone()));
        meta.insert("mcp_tool".into(), Value::String(self.tool.clone()));
        if let Some(label) = &self.redacted {
            meta.insert("redacted".into(), Value::String(label.clone()));
        }
        if self.is_error {
            meta.insert("mcp_is_error".into(), Value::Bool(true));
        }
        if self.omitted_non_text > 0 {
            meta.insert(
                "mcp_omitted_non_text".into(),
                Value::Number(self.omitted_non_text.into()),
            );
        }
        Value::Object(meta)
    }
}

/// The JSON-RPC connection machine over an already-established, owner-supplied
/// transport. It never spawns anything and never grants a capability.
pub struct McpConnection<R, W> {
    mount_id: String,
    reader: R,
    writer: W,
    next_id: u64,
    initialized: bool,
    cancelled: BTreeSet<u64>,
    partial: Vec<u8>,
    max_frame_bytes: usize,
}

impl<R, W> McpConnection<R, W>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    pub fn new(mount_id: impl Into<String>, reader: R, writer: W) -> Self {
        Self {
            mount_id: mount_id.into(),
            reader,
            writer,
            next_id: 1,
            initialized: false,
            cancelled: BTreeSet::new(),
            partial: Vec::new(),
            max_frame_bytes: MAX_FRAME_BYTES,
        }
    }

    /// Tighten the frame bound. Tests use this to exercise the refusal without
    /// allocating a multi-megabyte frame.
    pub fn with_max_frame_bytes(mut self, bytes: usize) -> Self {
        self.max_frame_bytes = bytes.max(1);
        self
    }

    pub fn mount_id(&self) -> &str {
        &self.mount_id
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn max_frame_bytes(&self) -> usize {
        self.max_frame_bytes
    }

    /// Send `initialize`, validate the answer, then send
    /// `notifications/initialized`. A version the client does not support is
    /// refused instead of being tolerated.
    pub async fn handshake(
        &mut self,
        client_name: &str,
        protocol_version: &str,
        limit: Duration,
    ) -> Result<McpHandshake, McpError> {
        if self.initialized {
            return Err(McpError::AlreadyInitialized);
        }
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&protocol_version) {
            return Err(McpError::UnsupportedProtocolVersion(
                protocol_version.to_owned(),
            ));
        }
        let id = self.take_id();
        let params = json!({
            "protocolVersion": protocol_version,
            "capabilities": {},
            "clientInfo": {
                "name": client_name,
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        self.write_request(id, METHOD_INITIALIZE, Some(params))
            .await?;
        let result = match timeout(limit, self.read_response(id, METHOD_INITIALIZE)).await {
            Ok(result) => result?,
            Err(_) => return Err(McpError::HandshakeTimeout),
        };
        let object = result.as_object().ok_or_else(|| {
            McpError::InvalidMessage("initialize result must be an object".into())
        })?;
        let negotiated = object
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                McpError::InvalidMessage("initialize result has no protocolVersion".into())
            })?;
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&negotiated) {
            return Err(McpError::UnsupportedProtocolVersion(negotiated.to_owned()));
        }
        let server_info = object.get("serverInfo");
        let server_name = server_info
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("unknown-server");
        let server_version = server_info
            .and_then(|info| info.get("version"))
            .and_then(Value::as_str)
            .unwrap_or("unknown-version");
        let capabilities = object
            .get("capabilities")
            .cloned()
            .unwrap_or_else(|| json!({}));
        self.write_notification(METHOD_INITIALIZED, Some(json!({})))
            .await?;
        self.initialized = true;
        Ok(McpHandshake {
            protocol_version: negotiated.to_owned(),
            server_name: server_name.to_owned(),
            server_version: server_version.to_owned(),
            capabilities,
        })
    }

    pub async fn list_tools(&mut self, limit: Duration) -> Result<Vec<McpToolSchema>, McpError> {
        let mut parsed = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = BTreeSet::new();
        for _ in 0..MAX_LIST_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let result = self
                .request(METHOD_LIST_TOOLS, Some(params), limit, None)
                .await?;
            let tools = result
                .get("tools")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    McpError::InvalidMessage("tools/list result has no tools array".into())
                })?;
            if parsed.len() + tools.len() > MAX_TOOLS_PER_MOUNT {
                return Err(McpError::InvalidMessage(format!(
                    "tools/list returned more than the limit of {MAX_TOOLS_PER_MOUNT} tools"
                )));
            }
            for value in tools {
                parsed.push(serde_json::from_value(value.clone()).map_err(|error| {
                    McpError::InvalidMessage(format!("tools/list entry is invalid: {error}"))
                })?);
            }
            cursor = match result.get("nextCursor") {
                None | Some(Value::Null) => None,
                Some(Value::String(next)) if next.is_empty() => None,
                Some(Value::String(next)) => Some(next.clone()),
                Some(_) => {
                    return Err(McpError::InvalidMessage(
                        "tools/list nextCursor must be a string".into(),
                    ));
                }
            };
            let Some(next) = cursor.clone() else {
                return Ok(parsed);
            };
            if !seen.insert(next.clone()) {
                return Err(McpError::InvalidMessage(
                    "tools/list repeated a pagination cursor".into(),
                ));
            }
            cursor = Some(next);
        }
        Err(McpError::InvalidMessage(format!(
            "tools/list exceeded the page limit of {MAX_LIST_PAGES}"
        )))
    }

    /// Call one tool and return its redacted text output.
    async fn call_tool(
        &mut self,
        mount_id: &str,
        tool: &str,
        arguments: Value,
        limit: Duration,
        cancel: Option<&McpCancellation>,
    ) -> Result<McpToolOutput, McpError> {
        if !arguments.is_object() {
            return Err(McpError::InvalidMessage(
                "tool arguments must be a JSON object".into(),
            ));
        }
        let params = json!({ "name": tool, "arguments": arguments });
        let result = self
            .request(METHOD_CALL_TOOL, Some(params), limit, cancel)
            .await?;
        let object = result.as_object().ok_or_else(|| {
            McpError::InvalidMessage("tools/call result must be an object".into())
        })?;
        let is_error = object
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut text = String::new();
        let mut omitted_non_text = 0usize;
        if let Some(content) = object.get("content") {
            let items = content.as_array().ok_or_else(|| {
                McpError::InvalidMessage("tools/call content must be an array".into())
            })?;
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let chunk = item.get("text").and_then(Value::as_str).unwrap_or("");
                        if text.len() + chunk.len() > MAX_TOOL_OUTPUT_BYTES {
                            return Err(McpError::OutputTooLarge {
                                limit: MAX_TOOL_OUTPUT_BYTES,
                            });
                        }
                        text.push_str(chunk);
                    }
                    // Non-text content (image, audio, resource) is counted, not
                    // decoded: this lane has no media handling.
                    Some(_) => omitted_non_text += 1,
                    None => {
                        return Err(McpError::InvalidMessage(
                            "tools/call content entry has no type".into(),
                        ));
                    }
                }
            }
        }
        let (text, meta) = redact::redact_tool_text_with(&text, true);
        let redacted = meta
            .get("redacted")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(McpToolOutput {
            mount: mount_id.to_owned(),
            tool: tool.to_owned(),
            text,
            is_error,
            redacted,
            omitted_non_text,
            untrusted: true,
        })
    }

    /// Close the write half. The reader may still drain until the owner tears
    /// the transport down.
    pub async fn shutdown(&mut self) -> Result<(), McpError> {
        self.writer.shutdown().await?;
        Ok(())
    }

    async fn request(
        &mut self,
        method: &str,
        params: Option<Value>,
        limit: Duration,
        cancel: Option<&McpCancellation>,
    ) -> Result<Value, McpError> {
        if !self.initialized {
            return Err(McpError::NotInitialized);
        }
        let id = self.take_id();
        self.write_request(id, method, params).await?;
        let Some(cancel) = cancel else {
            return match timeout(limit, self.read_response(id, method)).await {
                Ok(result) => result,
                Err(_) => Err(McpError::RequestTimeout {
                    method: method.to_owned(),
                }),
            };
        };
        let mut cancelled = false;
        let result = {
            let receiver = cancel.subscribe();
            tokio::select! {
                biased;
                () = wait_for_cancel(receiver) => {
                    cancelled = true;
                    Err(McpError::Cancelled)
                }
                result = timeout(limit, self.read_response(id, method)) => match result {
                    Ok(inner) => inner,
                    Err(_) => Err(McpError::RequestTimeout {
                        method: method.to_owned(),
                    }),
                },
            }
        };
        if cancelled {
            // Record the id first so a late response is dropped even if the
            // server answers before it observes the notification.
            self.cancelled.insert(id);
            self.write_notification(
                METHOD_CANCELLED,
                Some(json!({ "requestId": id, "reason": "cancelled by caller" })),
            )
            .await?;
            return Err(McpError::Cancelled);
        }
        result
    }

    async fn read_response(&mut self, expected_id: u64, method: &str) -> Result<Value, McpError> {
        let mut skipped = 0usize;
        loop {
            let line = self.read_frame_line().await?;
            let message: Value = serde_json::from_slice(&line)
                .map_err(|error| McpError::InvalidMessage(format!("frame is not JSON: {error}")))?;
            let object = message.as_object().ok_or_else(|| {
                McpError::InvalidMessage("JSON-RPC message must be an object".into())
            })?;
            match object.get("jsonrpc").and_then(Value::as_str) {
                Some(JSONRPC_VERSION) => {}
                Some(other) => {
                    return Err(McpError::InvalidMessage(format!(
                        "unsupported JSON-RPC version '{other}'"
                    )));
                }
                None => {
                    return Err(McpError::InvalidMessage(
                        "JSON-RPC message has no version".into(),
                    ));
                }
            }
            let message_id = object.get("id").cloned();
            let message_method = object
                .get("method")
                .and_then(Value::as_str)
                .map(str::to_owned);
            match (message_id, message_method) {
                (Some(id), Some(method)) => {
                    // Server-initiated request: refused, never served.
                    self.write_error_response(
                        id,
                        CODE_METHOD_NOT_FOUND,
                        &format!("client does not serve server-initiated method '{method}'"),
                    )
                    .await?;
                    skipped += 1;
                }
                (Some(id), None) => {
                    let Some(actual) = id.as_u64() else {
                        return Err(McpError::InvalidMessage(
                            "response id must be an unsigned integer".into(),
                        ));
                    };
                    if actual == expected_id {
                        if let Some(error) = object.get("error") {
                            let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                            let message = error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("unspecified server error")
                                .to_owned();
                            return Err(McpError::Remote { code, message });
                        }
                        return object.get("result").cloned().ok_or_else(|| {
                            McpError::InvalidMessage(
                                "response carries neither result nor error".into(),
                            )
                        });
                    }
                    if self.cancelled.remove(&actual) {
                        skipped += 1;
                    } else {
                        return Err(McpError::ResponseIdMismatch {
                            expected: expected_id,
                            actual,
                        });
                    }
                }
                (None, Some(_)) => skipped += 1,
                (None, None) => {
                    return Err(McpError::InvalidMessage(
                        "message has neither id nor method".into(),
                    ));
                }
            }
            if skipped > MAX_SKIPPED_MESSAGES {
                return Err(McpError::InvalidMessage(format!(
                    "more than {MAX_SKIPPED_MESSAGES} unrelated messages while awaiting '{method}'"
                )));
            }
        }
    }

    /// Read one `\n`-terminated frame. Partial progress is kept on `self`, so a
    /// dropped future (cancellation, timeout slice) cannot lose bytes.
    async fn read_frame_line(&mut self) -> Result<Vec<u8>, McpError> {
        loop {
            if let Some(position) = self.partial.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.partial.drain(..=position).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.is_empty() {
                    return Err(McpError::InvalidMessage("frame is empty".into()));
                }
                return Ok(line);
            }
            if self.partial.len() > self.max_frame_bytes {
                return Err(McpError::FrameTooLarge {
                    limit: self.max_frame_bytes,
                });
            }
            let buffer = self.reader.fill_buf().await?;
            if buffer.is_empty() {
                return if self.partial.is_empty() {
                    Err(McpError::StreamClosed)
                } else {
                    Err(McpError::IncompleteFrame)
                };
            }
            let newline = buffer.iter().position(|byte| *byte == b'\n');
            let take = newline.map_or(buffer.len(), |position| position + 1);
            if self.partial.len() + take > self.max_frame_bytes + 1 {
                return Err(McpError::FrameTooLarge {
                    limit: self.max_frame_bytes,
                });
            }
            self.partial.extend_from_slice(&buffer[..take]);
            self.reader.consume(take);
        }
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn write_json<T: Serialize>(&mut self, value: &T) -> Result<(), McpError> {
        let mut encoded = serde_json::to_vec(value).map_err(|error| {
            McpError::InvalidMessage(format!("message is not serializable: {error}"))
        })?;
        if encoded.len() > self.max_frame_bytes {
            return Err(McpError::FrameTooLarge {
                limit: self.max_frame_bytes,
            });
        }
        encoded.push(b'\n');
        self.writer.write_all(&encoded).await?;
        self.writer.flush().await?;
        Ok(())
    }

    async fn write_request(
        &mut self,
        id: u64,
        method: &str,
        params: Option<Value>,
    ) -> Result<(), McpError> {
        let mut message = Map::new();
        message.insert("jsonrpc".into(), json!(JSONRPC_VERSION));
        message.insert("id".into(), json!(id));
        message.insert("method".into(), json!(method));
        if let Some(params) = params {
            message.insert("params".into(), params);
        }
        self.write_json(&Value::Object(message)).await
    }

    async fn write_notification(
        &mut self,
        method: &str,
        params: Option<Value>,
    ) -> Result<(), McpError> {
        let mut message = Map::new();
        message.insert("jsonrpc".into(), json!(JSONRPC_VERSION));
        message.insert("method".into(), json!(method));
        if let Some(params) = params {
            message.insert("params".into(), params);
        }
        self.write_json(&Value::Object(message)).await
    }

    async fn write_error_response(
        &mut self,
        id: Value,
        code: i64,
        message: &str,
    ) -> Result<(), McpError> {
        let response = json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id,
            "error": { "code": code, "message": message },
        });
        self.write_json(&response).await
    }
}

/// A qualified mount bound to an owner-supplied transport. Capability checks
/// happen here, before any I/O reaches the server.
pub struct McpMount<R, W> {
    mount: QualifiedMount,
    connection: McpConnection<R, W>,
    registered_tools: BTreeMap<String, McpToolSchema>,
}

impl<R, W> McpMount<R, W>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    pub fn new(mount: QualifiedMount, reader: R, writer: W) -> Self {
        let connection = McpConnection::new(mount.id.clone(), reader, writer);
        Self {
            mount,
            connection,
            registered_tools: BTreeMap::new(),
        }
    }

    pub fn with_max_frame_bytes(mut self, bytes: usize) -> Self {
        self.connection = self.connection.with_max_frame_bytes(bytes);
        self
    }

    pub fn mount(&self) -> &QualifiedMount {
        &self.mount
    }

    pub fn mount_id(&self) -> &str {
        self.mount.id()
    }

    pub fn is_initialized(&self) -> bool {
        self.connection.is_initialized()
    }

    pub async fn handshake(&mut self, client_name: &str) -> Result<McpHandshake, McpError> {
        let protocol_version = self.mount.protocol_version().to_owned();
        let limit = self.mount.handshake_timeout();
        self.connection
            .handshake(client_name, &protocol_version, limit)
            .await
    }

    pub async fn list_tools(&mut self) -> Result<Vec<McpToolSchema>, McpError> {
        let limit = self.mount.request_timeout();
        self.connection.list_tools(limit).await
    }

    /// List and register this mount's tools. A tool the mount did not declare
    /// is a hard registry refusal, not a silent filter.
    pub async fn register(
        &mut self,
        registry: &mut McpSchemaRegistry,
    ) -> Result<Vec<RegisteredTool>, McpError> {
        let tools = self.list_tools().await?;
        let registered = registry.register_mount(&self.mount, tools)?;
        self.registered_tools = registered
            .iter()
            .map(|tool| (tool.schema.name.clone(), tool.schema.clone()))
            .collect();
        Ok(registered)
    }

    pub async fn call_tool(
        &mut self,
        tool: &str,
        arguments: Value,
    ) -> Result<McpToolOutput, McpError> {
        self.call_tool_with_cancel(tool, arguments, None).await
    }

    pub async fn call_tool_with_cancel(
        &mut self,
        tool: &str,
        arguments: Value,
        cancel: Option<&McpCancellation>,
    ) -> Result<McpToolOutput, McpError> {
        if !self.mount.exposes_tool(tool) {
            return Err(McpError::CapabilityDenied {
                tool: tool.to_owned(),
            });
        }
        // Calling is deliberately separate from `exposes`: the mount's
        // declaration is only a capability ceiling. The server schema must
        // have been fetched, validated and registered before arguments can
        // reach the transport.
        let schema = self
            .registered_tools
            .get(tool)
            .ok_or_else(|| McpError::UnregisteredTool {
                tool: tool.to_owned(),
            })?;
        if let Err(reason) = validate_tool_arguments(schema, &arguments) {
            return Err(McpError::ArgumentsRejected {
                tool: tool.to_owned(),
                reason,
            });
        }
        let limit = self.mount.request_timeout();
        let mount_id = self.mount.id().to_owned();
        self.connection
            .call_tool(&mount_id, tool, arguments, limit, cancel)
            .await
    }

    pub async fn shutdown(&mut self) -> Result<(), McpError> {
        self.connection.shutdown().await
    }
}

fn validate_tool_arguments(schema: &McpToolSchema, arguments: &Value) -> Result<(), String> {
    let object = arguments
        .as_object()
        .ok_or_else(|| "arguments must be a JSON object".to_owned())?;
    let schema_object = schema
        .input_schema
        .as_object()
        .ok_or_else(|| "input schema must be a JSON object".to_owned())?;
    let properties = schema_object
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| "input schema properties must be an object".to_owned())?;
    if let Some(required) = schema_object.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            if !object.contains_key(name) {
                return Err(format!("required argument '{name}' is missing"));
            }
        }
    }
    for (name, value) in object {
        let property = properties
            .get(name)
            .ok_or_else(|| format!("unknown argument '{name}' is not in the schema"))?;
        if let Some(expected) = property.get("type").and_then(Value::as_str) {
            let valid = match expected {
                "null" => value.is_null(),
                "boolean" => value.is_boolean(),
                "object" => value.is_object(),
                "array" => value.is_array(),
                "string" => value.is_string(),
                "number" => value.is_number(),
                "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
                _ => true,
            };
            if !valid {
                return Err(format!(
                    "argument '{name}' has the wrong type; expected {expected}"
                ));
            }
        }
    }
    Ok(())
}

/// A qualified MCP mount running as a sandboxed child process with piped stdio.
pub struct McpStdioMount {
    mount: McpMount<BufReader<ChildStdout>, ChildStdin>,
    child: Child,
}

impl std::fmt::Debug for McpStdioMount {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpStdioMount")
            .field("mount_id", &self.mount_id())
            .field("child_id", &self.child.id())
            .field("initialized", &self.is_initialized())
            .finish()
    }
}

impl McpStdioMount {
    /// Spawn a qualified mount through the shared sandbox planner and the
    /// shared environment/process constructor. Server stderr is discarded: it
    /// is never model-visible and never retained.
    ///
    /// `network` may only be `Full` for a mount that explicitly declared
    /// `requiring_network()`; anything else is refused before planning.
    pub async fn spawn(
        mount: QualifiedMount,
        sandbox: &SandboxConfig,
        network: NetworkMode,
    ) -> Result<Self, McpError> {
        Self::spawn_with_env(mount, sandbox, network, &BTreeMap::new()).await
    }

    /// Spawn a qualified mount with an explicit argv, without any shell or
    /// sandbox. This is the Windows transport: `cmd` is deliberately not used,
    /// so a configured argument containing `&`, `|`, `^`, `%VAR%` or `>` stays
    /// a literal argv element and can never become shell syntax.
    ///
    /// The daemon environment is inherited; `env` is applied on top. Values may
    /// be credentials and are never logged. stderr is discarded, stdin/stdout
    /// are piped for JSON-RPC, and the child is killed on drop.
    pub async fn spawn_direct(
        mount: QualifiedMount,
        command: &str,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<Self, McpError> {
        let mut process = Command::new(command);
        process.args(args);
        process.envs(env.iter().map(|(key, value)| (key, value)));
        process
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = process.spawn()?;
        let stdin = child.stdin.take().ok_or(McpError::StdioUnavailable)?;
        let stdout = child.stdout.take().ok_or(McpError::StdioUnavailable)?;
        Ok(Self {
            mount: McpMount::new(mount, BufReader::new(stdout), stdin),
            child,
        })
    }

    /// Spawn a qualified mount through the shared sandbox planner and the
    /// shared environment/process constructor. Server stderr is discarded: it
    /// is never model-visible and never retained.
    ///
    /// `network` may only be `Full` for a mount that explicitly declared
    /// `requiring_network()`; anything else is refused before planning.
    ///
    /// This is the Unix sandboxed path. It never falls back to an unsandboxed
    /// process when bubblewrap is unavailable: the spawn is refused instead.
    /// Windows has no bubblewrap backend; callers there must choose
    /// [`McpStdioMount::spawn_direct`] explicitly.
    pub async fn spawn_with_env(
        mount: QualifiedMount,
        sandbox: &SandboxConfig,
        network: NetworkMode,
        env: &BTreeMap<String, String>,
    ) -> Result<Self, McpError> {
        let network_allowed = match network {
            NetworkMode::Isolated => true,
            NetworkMode::Full => mount.requires_network(),
            NetworkMode::Allow | NetworkMode::Invalid => false,
        };
        if !network_allowed {
            return Err(McpError::NetworkNotPermitted);
        }

        #[cfg(windows)]
        {
            let _ = (sandbox, env);
            return Err(McpError::Sandbox(
                "the bubblewrap sandbox is unavailable on Windows; use spawn_direct".into(),
            ));
        }

        #[cfg(not(windows))]
        {
            let env_pairs: Vec<(String, String)> = env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let plan = sandbox
                .plan_shell_with_network_and_env(mount.command(), network, &env_pairs)
                .map_err(|error| McpError::Sandbox(error.to_string()))?;
            let mut command = Command::new(&plan.program);
            configure_sandboxed_command(&mut command, &plan);
            // The planner already placed each pair after `--clearenv` inside
            // the sandbox. Setting it on the launcher too keeps non-bwrap
            // backends consistent; values are never logged.
            for (key, value) in env {
                command.env(key, value);
            }
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let mut child = command.spawn()?;
            let stdin = child.stdin.take().ok_or(McpError::StdioUnavailable)?;
            let stdout = child.stdout.take().ok_or(McpError::StdioUnavailable)?;
            Ok(Self {
                mount: McpMount::new(mount, BufReader::new(stdout), stdin),
                child,
            })
        }
    }

    pub fn mount(&self) -> &QualifiedMount {
        self.mount.mount()
    }

    pub fn mount_id(&self) -> &str {
        self.mount.mount_id()
    }

    pub fn child_id(&self) -> Option<u32> {
        self.child.id()
    }

    pub fn is_initialized(&self) -> bool {
        self.mount.is_initialized()
    }

    pub async fn handshake(&mut self, client_name: &str) -> Result<McpHandshake, McpError> {
        self.mount.handshake(client_name).await
    }

    pub async fn list_tools(&mut self) -> Result<Vec<McpToolSchema>, McpError> {
        self.mount.list_tools().await
    }

    pub async fn register(
        &mut self,
        registry: &mut McpSchemaRegistry,
    ) -> Result<Vec<RegisteredTool>, McpError> {
        self.mount.register(registry).await
    }

    pub async fn call_tool(
        &mut self,
        tool: &str,
        arguments: Value,
    ) -> Result<McpToolOutput, McpError> {
        self.mount.call_tool(tool, arguments).await
    }

    pub async fn call_tool_with_cancel(
        &mut self,
        tool: &str,
        arguments: Value,
        cancel: &McpCancellation,
    ) -> Result<McpToolOutput, McpError> {
        self.mount
            .call_tool_with_cancel(tool, arguments, Some(cancel))
            .await
    }

    /// Close stdin, then wait for the child to exit. A child that ignores the
    /// close is killed by `kill_on_drop` and reported as a close timeout.
    pub async fn close(mut self, limit: Duration) -> Result<(), McpError> {
        self.mount.shutdown().await?;
        match timeout(limit, self.child.wait()).await {
            Ok(Ok(_status)) => Ok(()),
            Ok(Err(error)) => Err(McpError::Io(error)),
            Err(_) => {
                let _ = self.child.start_kill();
                Err(McpError::CloseTimeout)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> McpMountSpec {
        McpMountSpec::new("files", "mcp-server --stdio").exposing(["read_file", "write_file"])
    }

    #[test]
    fn qualification_refuses_unbounded_or_ambiguous_mounts() {
        assert_eq!(
            McpMountSpec::new("", "cmd")
                .exposing(["read_file"])
                .qualify(),
            Err(MountRefusal::InvalidMountId)
        );
        assert_eq!(
            McpMountSpec::new("bad id", "cmd")
                .exposing(["read_file"])
                .qualify(),
            Err(MountRefusal::InvalidMountId)
        );
        assert_eq!(
            McpMountSpec::new("files", "   ")
                .exposing(["read_file"])
                .qualify(),
            Err(MountRefusal::InvalidCommand)
        );
        assert_eq!(
            McpMountSpec::new("files", "cmd").qualify(),
            Err(MountRefusal::NoExposedTools)
        );
        assert_eq!(
            McpMountSpec::new("files", "cmd")
                .exposing(["../escape"])
                .qualify(),
            Err(MountRefusal::InvalidToolName("../escape".into()))
        );
        assert_eq!(
            spec().with_protocol_version("1999-01-01").qualify(),
            Err(MountRefusal::UnsupportedProtocolVersion(
                "1999-01-01".into()
            ))
        );
        assert_eq!(
            spec()
                .with_timeouts(Duration::ZERO, DEFAULT_REQUEST_TIMEOUT)
                .qualify(),
            Err(MountRefusal::InvalidHandshakeTimeout)
        );
        // Network is an explicit opt-in recorded on the qualified mount; the
        // spawn boundary, not qualification, decides whether to grant it.
        let networked = spec()
            .requiring_network()
            .qualify()
            .expect("network opt-in");
        assert!(networked.requires_network());
    }

    #[test]
    fn wildcard_exposure_accepts_any_valid_tool_and_keeps_the_allowlist_strict() {
        let wildcard = McpMountSpec::new("installed", "cmd")
            .exposing_all()
            .qualify()
            .expect("wildcard mount qualifies");
        assert!(wildcard.exposes_all());
        assert!(wildcard.exposes_tool("anything_the_server_lists"));
        assert!(wildcard.exposes_tool("read_file"));
        // A wildcard is still bounded to well-formed MCP tool names.
        assert!(!wildcard.exposes_tool("bad/name"));
        assert!(!wildcard.exposes_tool(""));

        // Explicit allowlists keep the pre-existing strict behavior.
        let explicit = McpMountSpec::new("files", "cmd")
            .exposing(["read_file"])
            .qualify()
            .expect("explicit mount qualifies");
        assert!(!explicit.exposes_all());
        assert!(explicit.exposes_tool("read_file"));
        assert!(!explicit.exposes_tool("write_file"));

        // A later `exposing` call replaces wildcard mode, and vice versa.
        let switched = McpMountSpec::new("files", "cmd")
            .exposing_all()
            .exposing(["read_file"])
            .qualify()
            .expect("allowlist wins");
        assert!(!switched.exposes_all());
        assert!(!switched.exposes_tool("write_file"));

        let mut registry = McpSchemaRegistry::new();
        let registered = registry
            .register_mount(
                &wildcard,
                vec![
                    McpToolSchema::new("read_file"),
                    McpToolSchema::new("search_web"),
                ],
            )
            .expect("wildcard registers server tools");
        assert_eq!(registered.len(), 2);
        assert_eq!(
            registry.authorize("installed", "search_web").unwrap().mount,
            "installed"
        );
        // Invalid names are still refused even in wildcard mode.
        assert!(matches!(
            registry.register_mount(
                &McpMountSpec::new("other", "cmd")
                    .exposing_all()
                    .qualify()
                    .unwrap(),
                vec![McpToolSchema::new("bad/name")]
            ),
            Err(RegistryError::InvalidToolName(_))
        ));
        // The explicit allowlist still refuses undeclared tools at registration.
        let mut strict = McpSchemaRegistry::new();
        assert!(matches!(
            strict.register_mount(&explicit, vec![McpToolSchema::new("write_file")]),
            Err(RegistryError::CapabilityDenied { .. })
        ));
        assert!(strict.is_empty(), "a refused registration stores nothing");
    }

    #[test]
    fn qualification_deduplicates_and_sorts_the_capability_ceiling() {
        let mount = McpMountSpec::new("files", "cmd")
            .exposing(["write_file", "read_file", "write_file"])
            .qualify()
            .expect("mount qualifies");
        assert_eq!(mount.id(), "files");
        assert!(mount.exposes_tool("read_file"));
        assert!(!mount.exposes_tool("list_dir"));
        assert_eq!(
            mount.exposes().iter().cloned().collect::<Vec<_>>(),
            vec!["read_file".to_owned(), "write_file".to_owned()]
        );
        assert_eq!(
            provider_tool_name("files", "read_file"),
            "mcp.files.read_file"
        );
    }

    #[test]
    fn registry_refuses_undeclared_tools_and_bad_schemas() {
        let mount = McpMountSpec::new("files", "cmd")
            .exposing(["read_file"])
            .qualify()
            .expect("mount qualifies");
        let mut registry = McpSchemaRegistry::new();

        let undeclared = McpToolSchema::new("write_file");
        assert!(matches!(
            registry.register_mount(&mount, vec![undeclared]),
            Err(RegistryError::CapabilityDenied { .. })
        ));
        assert!(registry.is_empty(), "a refused registration stores nothing");

        let mut invalid = McpToolSchema::new("read_file");
        invalid.input_schema = json!({"type": "string"});
        assert!(matches!(
            registry.register_mount(&mount, vec![invalid]),
            Err(RegistryError::InvalidSchema { .. })
        ));

        let registered = registry
            .register_mount(&mount, vec![McpToolSchema::new("read_file")])
            .expect("declared tool registers");
        assert_eq!(registered.len(), 1);
        assert_eq!(registered[0].provider_name, "mcp.files.read_file");
        assert!(matches!(
            registry.register_mount(&mount, vec![McpToolSchema::new("read_file")]),
            Err(RegistryError::AlreadyMounted(_))
        ));
        assert!(matches!(
            registry.authorize("files", "write_file"),
            Err(RegistryError::CapabilityDenied { .. })
        ));
        assert!(matches!(
            registry.authorize("other", "read_file"),
            Err(RegistryError::UnknownMount(_))
        ));
        assert_eq!(
            registry.authorize("files", "read_file").unwrap().mount,
            "files"
        );
        assert_eq!(registry.all_tools().len(), 1);
    }
}
