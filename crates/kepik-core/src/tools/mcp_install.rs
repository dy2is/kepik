//! Model-facing `mcp_install` tool: add or update one MCP server entry in
//! `<KEPIK_HOME>/mcp.json`.
//!
//! The tool is the write half of the existing read path: [`super::mcp_http`]
//! loads `mcp.json` and the daemon hot-reloads it, so an install performed in
//! one turn makes `mcp_search` / `mcp_call` appear on the next turn. Two
//! transports are installable: a Streamable HTTP `url` entry and a stdio
//! `command` entry (`{"type":"stdio","command":"uvx","args":["..."]}`) that
//! runs a local program. Exactly one of `url` and `command` is required; the
//! entry `type` is inferred from which one is present.
//!
//! Every refusal is a no-effect refusal: a corrupt `mcp.json` is never
//! overwritten, a duplicate name needs an explicit `replace`, and the write
//! itself is an atomic sibling temp-file rename. Header values and stdio `env`
//! values may be credentials, so they are validated but never echoed in the
//! result, the approval preview, or the metadata: only their *names* are.

use super::mcp_http::{
    validate_http_url, MAX_MCP_CALL_TIMEOUT_SECS, MAX_MCP_STARTUP_TIMEOUT_SECS,
    MIN_MCP_TIMEOUT_SECS,
};
use super::registry::{tool_result_schema, ToolDescriptor, ToolEffect};
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

pub const MCP_INSTALL_TOOL: &str = "mcp_install";

const CONFIG_FILE: &str = "mcp.json";
const MAX_SERVER_NAME_BYTES: usize = 128;
const MAX_COMMAND_BYTES: usize = 8192;
const MAX_ARGS: usize = 64;
const MAX_ARG_BYTES: usize = 4096;
const MAX_ENV: usize = 32;
const MAX_ENV_VALUE_BYTES: usize = 4096;
const MAX_ENV_TOTAL_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 32;
const MAX_HEADER_NAME_BYTES: usize = 128;
const MAX_HEADER_VALUE_BYTES: usize = 4096;
const MAX_HEADERS_TOTAL_BYTES: usize = 16 * 1024;
const MAX_PREVIEW_FIELD_CHARS: usize = 2048;

/// Every argument `mcp_install` accepts. `type` is deliberately absent: the
/// transport is inferred from `url` vs `command`, never declared.
const INSTALL_ARGUMENTS: [&str; 11] = [
    "name",
    "url",
    "command",
    "args",
    "env",
    "network",
    "headers",
    "replace",
    "trust_read_only_hints",
    "timeout_seconds",
    "startup_timeout_seconds",
];

/// Validated install target. Header and env values stay inside this value and
/// are written to disk; they are never formatted into model-facing text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallTransport {
    /// Streamable HTTP endpoint. `headers` values may be credentials.
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
    /// Local program launched by the daemon. `env` values may be credentials.
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        network: bool,
    },
}

impl InstallTransport {
    /// The `type` written to `mcp.json`.
    pub fn entry_type(&self) -> &'static str {
        match self {
            Self::Http { .. } => "streamable-http",
            Self::Stdio { .. } => "stdio",
        }
    }
}

/// Validated `mcp_install` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallParams {
    pub name: String,
    pub transport: InstallTransport,
    pub replace: bool,
    pub trust_read_only_hints: bool,
    pub timeout_seconds: Option<u64>,
    pub startup_timeout_seconds: Option<u64>,
}

/// What one successful install published, in model-safe form: header and env
/// *values* are never retained here, only their names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstalledTarget {
    Http {
        url: String,
        header_names: Vec<String>,
    },
    Stdio {
        command: String,
        args: Vec<String>,
        env_names: Vec<String>,
        network: bool,
    },
}

impl InstalledTarget {
    fn entry_type(&self) -> &'static str {
        match self {
            Self::Http { .. } => "streamable-http",
            Self::Stdio { .. } => "stdio",
        }
    }
}

/// What one successful install did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub name: String,
    pub target: InstalledTarget,
    pub replaced: bool,
    pub server_count: usize,
    pub timeout_seconds: Option<u64>,
    pub startup_timeout_seconds: Option<u64>,
}

impl InstallOutcome {
    /// Model-facing summary. Header and env values are deliberately absent.
    pub fn model_text(&self) -> String {
        let action = if self.replaced {
            "Updated"
        } else {
            "Installed"
        };
        let detail = match &self.target {
            InstalledTarget::Http { url, header_names } => format!(
                "{action} Streamable HTTP MCP server '{}' at {}.\nHeaders: {} (values not shown).",
                self.name,
                url,
                display_names(header_names)
            ),
            InstalledTarget::Stdio {
                command,
                args,
                env_names,
                network,
            } => format!(
                "{action} stdio MCP server '{}'.\nCommand: {}\nArguments: {}\nEnvironment: {} \
                 (values not shown)\nNetwork: {network}",
                self.name,
                display_quoted(command),
                display_args(args),
                display_names(env_names)
            ),
        };
        let timeout_line = self
            .timeout_seconds
            .map(|secs| format!("\nTimeout: {secs}s"))
            .unwrap_or_default();
        let startup_timeout_line = self
            .startup_timeout_seconds
            .map(|secs| format!("\nStartup timeout: {secs}s"))
            .unwrap_or_default();
        format!(
            "{detail}{timeout_line}{startup_timeout_line}\nThe daemon watches mcp.json and \
             hot-reloads it: mcp_search and mcp_call become available on the next turn."
        )
    }

    /// Machine-readable result. Header and env *names* only: values may be
    /// credentials and are never copied into the result.
    pub fn meta(&self) -> Value {
        let mut meta = Map::new();
        meta.insert("server".into(), json!(self.name));
        meta.insert("transport".into(), json!(self.target.entry_type()));
        match &self.target {
            InstalledTarget::Http { url, header_names } => {
                meta.insert("url".into(), json!(url));
                meta.insert("header_names".into(), json!(header_names));
            }
            InstalledTarget::Stdio {
                command,
                args,
                env_names,
                network,
            } => {
                meta.insert("command".into(), json!(command));
                meta.insert("args".into(), json!(args));
                meta.insert("env_names".into(), json!(env_names));
                meta.insert("network".into(), json!(network));
            }
        }
        if let Some(secs) = self.timeout_seconds {
            meta.insert("timeout_seconds".into(), json!(secs));
        }
        if let Some(secs) = self.startup_timeout_seconds {
            meta.insert("startup_timeout_seconds".into(), json!(secs));
        }
        meta.insert("replaced".into(), json!(self.replaced));
        meta.insert("server_count".into(), json!(self.server_count));
        meta.insert("config".into(), json!(CONFIG_FILE));
        meta.insert("hot_reload".into(), json!(true));
        Value::Object(meta)
    }
}

/// A refusal from [`install`]. `Refused` means no write was attempted at all;
/// `Io` means the atomic write was attempted and did not publish a new file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallFailure {
    Refused(String),
    Io(String),
}

impl InstallFailure {
    pub fn message(&self) -> &str {
        match self {
            Self::Refused(message) | Self::Io(message) => message,
        }
    }
}

/// The single descriptor source for `mcp_install`. The write effect class is
/// [`ToolEffect::WorkspaceMutation`] (the enum's write/mutation family), and
/// `approval_required` is always true: installing a server widens the tool
/// surface, may carry credentials, and a stdio command runs a local program,
/// so it is never approval-free.
pub fn mcp_install_descriptor() -> ToolDescriptor {
    let windows_note = if cfg!(windows) {
        " On Windows a stdio command runs unsandboxed and its network is not isolated."
    } else {
        ""
    };
    ToolDescriptor {
        name: MCP_INSTALL_TOOL.to_owned(),
        description: format!(
            "Install or update one MCP server in the daemon's mcp.json so its tools become callable. Two transports are supported: a Streamable HTTP 'url' (http:// or https://), or a stdio 'command' that runs a local program such as uvx with optional 'args' and 'env'. Exactly one of url and command is required; the entry type is inferred. This is how you add MCP capability yourself: after approval, the daemon hot-reloads mcp.json and mcp_search/mcp_call appear on the next turn. Header and env values are written but never echoed; stdio 'network' defaults to false and grants that local server network access. A duplicate name is refused unless replace=true, and a corrupt mcp.json is never overwritten.{windows_note}"
        ),
        input_schema: json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                    "description": "Server name used by mcp_search/mcp_call. ASCII letters, digits, '_' or '-' (HTTP servers may also use '.', except '.' and '..'; stdio server names cannot contain '.')."
                },
                "url": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 2048,
                    "description": "Streamable HTTP endpoint, http:// or https://. Mutually exclusive with 'command': exactly one is required."
                },
                "command": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 8192,
                    "description": "stdio: local program to run, for example uvx. Mutually exclusive with 'url': exactly one is required."
                },
                "args": {
                    "type": "array",
                    "maxItems": 64,
                    "items": {"type": "string", "maxLength": 4096},
                    "description": "stdio only: optional command arguments, for example [\"duckduckgo-mcp-server\"]."
                },
                "env": {
                    "type": "object",
                    "maxProperties": 32,
                    "additionalProperties": {"type": "string", "maxLength": 4096},
                    "description": "stdio only: optional environment variables for the command. Values are stored, never echoed."
                },
                "network": {
                    "type": "boolean",
                    "description": "stdio only: grant the local server network access. Default false; always shown in the approval."
                },
                "headers": {
                    "type": "object",
                    "maxProperties": 32,
                    "additionalProperties": {"type": "string"},
                    "description": "Streamable HTTP only: optional request headers (for example authorization). Values are stored, never echoed."
                },
                "replace": {
                    "type": "boolean",
                    "description": "Replace an existing entry with this name. Default false; a duplicate is refused."
                },
                "trust_read_only_hints": {
                    "type": "boolean",
                    "description": "Streamable HTTP only: operator opt-in to trust this server's readOnlyHint annotations for the batch-abort rule. Refused for stdio servers. Default false."
                },
                "timeout_seconds": {
                    "type": "integer",
                    "minimum": MIN_MCP_TIMEOUT_SECS,
                    "maximum": MAX_MCP_CALL_TIMEOUT_SECS,
                    "description": "Optional per-server tool call timeout in seconds (1..=900)."
                },
                "startup_timeout_seconds": {
                    "type": "integer",
                    "minimum": MIN_MCP_TIMEOUT_SECS,
                    "maximum": MAX_MCP_STARTUP_TIMEOUT_SECS,
                    "description": "Optional per-server startup/handshake timeout in seconds (1..=60)."
                }
            },
            "additionalProperties": false
        }),
        output_schema: tool_result_schema(),
        effect: ToolEffect::WorkspaceMutation,
        available: true,
        approval_required: true,
        reason: None,
    }
}

/// Validate and normalize `mcp_install` arguments. This is the argument gate
/// for both policy evaluation (before any approval prompt) and execution, so
/// an invalid transport, command, argument, env value, URL or header can never
/// reach the approval preview.
pub fn parse_install_params(arguments: &Value) -> Result<InstallParams, String> {
    let object = arguments.as_object().ok_or_else(|| {
        "mcp_install arguments must be a JSON object; no effect was executed".to_owned()
    })?;
    for key in object.keys() {
        if !INSTALL_ARGUMENTS.contains(&key.as_str()) {
            return Err(format!(
                "unknown mcp_install argument '{key}'; no effect was executed"
            ));
        }
    }

    let name = object.get("name").and_then(Value::as_str).ok_or_else(|| {
        "mcp_install requires a non-empty string 'name'; no effect was executed".to_owned()
    })?;
    validate_install_name(name)?;

    let transport =
        match (is_present(object, "url"), is_present(object, "command")) {
            (true, true) => return Err(
                "mcp_install takes either 'url' (Streamable HTTP) or 'command' (stdio), not both; \
                 no effect was executed"
                    .to_owned(),
            ),
            (false, false) => return Err(
                "mcp_install requires either a 'url' (Streamable HTTP) or a 'command' (stdio); \
                 no effect was executed"
                    .to_owned(),
            ),
            (true, false) => {
                for field in ["args", "env", "network"] {
                    if is_present(object, field) {
                        return Err(format!(
                        "mcp_install '{field}' applies to stdio 'command' entries only; no effect \
                         was executed"
                    ));
                    }
                }
                let raw_url = object.get("url").and_then(Value::as_str).ok_or_else(|| {
                    "mcp_install 'url' must be a string; no effect was executed".to_owned()
                })?;
                let url = validate_http_url(raw_url)
                    .map_err(|error| format!("{error}; no effect was executed"))?;
                let headers = match object.get("headers") {
                    None | Some(Value::Null) => BTreeMap::new(),
                    Some(Value::Object(headers)) => validate_headers(headers)?,
                    Some(_) => return Err(
                        "mcp_install 'headers' must be a JSON object of string values; no effect \
                         was executed"
                            .to_owned(),
                    ),
                };
                InstallTransport::Http { url, headers }
            }
            (false, true) => {
                if !super::mcp::valid_mount_id(name) {
                    return Err(
                        "mcp_install stdio server 'name' must use only ASCII letters, digits, \
                         '_' or '-' (stdio server names cannot contain '.'); no effect was executed"
                            .to_owned(),
                    );
                }
                if is_present(object, "headers") {
                    return Err(
                        "mcp_install 'headers' applies to Streamable HTTP 'url' entries only; no \
                     effect was executed"
                            .to_owned(),
                    );
                }
                let command = object
                    .get("command")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        "mcp_install 'command' must be a string; no effect was executed".to_owned()
                    })?;
                validate_command(command)?;
                let args =
                    match object.get("args") {
                        None | Some(Value::Null) => Vec::new(),
                        Some(Value::Array(items)) => validate_args(items)?,
                        Some(_) => return Err(
                            "mcp_install 'args' must be a JSON array of strings; no effect was \
                         executed"
                                .to_owned(),
                        ),
                    };
                let env = match object.get("env") {
                    None | Some(Value::Null) => BTreeMap::new(),
                    Some(Value::Object(env)) => validate_env(env)?,
                    Some(_) => return Err(
                        "mcp_install 'env' must be a JSON object of string values; no effect was \
                         executed"
                            .to_owned(),
                    ),
                };
                InstallTransport::Stdio {
                    command: command.to_owned(),
                    args,
                    env,
                    network: optional_bool(object, "network")?,
                }
            }
        };

    let trust_read_only_hints = optional_bool(object, "trust_read_only_hints")?;
    if matches!(transport, InstallTransport::Stdio { .. }) && trust_read_only_hints {
        return Err(
            "mcp_install 'trust_read_only_hints' is only supported for HTTP MCP servers; stdio \
             tools are never treated as read-only; no effect was executed"
                .to_owned(),
        );
    }
    let timeout_seconds = optional_bounded_u64(
        object,
        "timeout_seconds",
        MIN_MCP_TIMEOUT_SECS,
        MAX_MCP_CALL_TIMEOUT_SECS,
    )?;
    let startup_timeout_seconds = optional_bounded_u64(
        object,
        "startup_timeout_seconds",
        MIN_MCP_TIMEOUT_SECS,
        MAX_MCP_STARTUP_TIMEOUT_SECS,
    )?;

    Ok(InstallParams {
        name: name.to_owned(),
        transport,
        replace: optional_bool(object, "replace")?,
        trust_read_only_hints,
        timeout_seconds,
        startup_timeout_seconds,
    })
}

/// `null` counts as absent, so a caller can clear an optional field explicitly.
fn is_present(object: &Map<String, Value>, field: &str) -> bool {
    matches!(object.get(field), Some(value) if !value.is_null())
}

fn optional_bool(object: &Map<String, Value>, field: &str) -> Result<bool, String> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!(
            "mcp_install '{field}' must be a boolean; no effect was executed"
        )),
    }
}

fn optional_bounded_u64(
    object: &Map<String, Value>,
    field: &str,
    min: u64,
    max: u64,
) -> Result<Option<u64>, String> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => {
            let Some(value) = number.as_u64() else {
                return Err(format!(
                    "mcp_install '{field}' must be an integer between {min} and {max}; no effect \
                     was executed"
                ));
            };
            if !(min..=max).contains(&value) {
                return Err(format!(
                    "mcp_install '{field}' must be between {min} and {max} seconds (got {value}); \
                     no effect was executed"
                ));
            }
            Ok(Some(value))
        }
        Some(_) => Err(format!(
            "mcp_install '{field}' must be an integer between {min} and {max}; no effect was \
             executed"
        )),
    }
}

/// Server names are keys in `mcpServers` and arguments to `mcp_search` /
/// `mcp_call`; they are never paths. The closed charset also rules out path
/// separators, whitespace, control characters, and non-ASCII homoglyphs.
fn validate_install_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_SERVER_NAME_BYTES {
        return Err(format!(
            "mcp_install 'name' must be 1..={MAX_SERVER_NAME_BYTES} bytes; no effect was executed"
        ));
    }
    if name == "." || name == ".." {
        return Err(
            "mcp_install 'name' must not be '.' or '..'; no effect was executed".to_owned(),
        );
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(
            "mcp_install 'name' must use only ASCII letters, digits, '.', '_' or '-'; no effect \
             was executed"
                .to_owned(),
        );
    }
    Ok(())
}

/// A stdio command is one program token (argv[0]), never a shell line: the
/// bounds and the NUL refusal keep it representable in JSON and in argv.
fn validate_command(command: &str) -> Result<(), String> {
    if command.is_empty() || command.len() > MAX_COMMAND_BYTES {
        return Err(format!(
            "mcp_install 'command' must be 1..={MAX_COMMAND_BYTES} bytes; no effect was executed"
        ));
    }
    if command.contains('\0') {
        return Err(
            "mcp_install 'command' must not contain NUL; no effect was executed".to_owned(),
        );
    }
    Ok(())
}

/// Arguments are echoed by index only: an argument may carry a token.
fn validate_args(items: &[Value]) -> Result<Vec<String>, String> {
    if items.len() > MAX_ARGS {
        return Err(format!(
            "mcp_install 'args' exceeds {MAX_ARGS} entries; no effect was executed"
        ));
    }
    let mut args = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let arg = item.as_str().ok_or_else(|| {
            format!("mcp_install 'args[{index}]' must be a string; no effect was executed")
        })?;
        if arg.len() > MAX_ARG_BYTES {
            return Err(format!(
                "mcp_install 'args[{index}]' exceeds {MAX_ARG_BYTES} bytes; no effect was executed"
            ));
        }
        if arg.contains('\0') {
            return Err(format!(
                "mcp_install 'args[{index}]' must not contain NUL; no effect was executed"
            ));
        }
        args.push(arg.to_owned());
    }
    Ok(args)
}

/// Environment variable names must be usable by a POSIX-style shell:
/// `[A-Za-z_][A-Za-z0-9_]*`. Values are credentials until proven otherwise, so
/// they are validated and stored, never echoed.
fn validate_env(env: &Map<String, Value>) -> Result<BTreeMap<String, String>, String> {
    if env.len() > MAX_ENV {
        return Err(format!(
            "mcp_install 'env' exceeds {MAX_ENV} entries; no effect was executed"
        ));
    }
    let mut validated = BTreeMap::new();
    let mut total = 0usize;
    for (name, value) in env {
        if !is_env_name(name) {
            return Err(format!(
                "mcp_install env name '{}' must match [A-Za-z_][A-Za-z0-9_]*; no effect was \
                 executed",
                display_field(name)
            ));
        }
        let value = value.as_str().ok_or_else(|| {
            format!(
                "mcp_install env '{}' must be a string; no effect was executed",
                display_field(name)
            )
        })?;
        if value.len() > MAX_ENV_VALUE_BYTES {
            return Err(format!(
                "mcp_install env '{}' exceeds {MAX_ENV_VALUE_BYTES} bytes; no effect was executed",
                display_field(name)
            ));
        }
        // Never echo the value: name it, not its content.
        if value.chars().any(char::is_control) {
            return Err(format!(
                "mcp_install env '{}' has an invalid value; no effect was executed",
                display_field(name)
            ));
        }
        total += name.len() + value.len();
        if total > MAX_ENV_TOTAL_BYTES {
            return Err(format!(
                "mcp_install 'env' exceeds {MAX_ENV_TOTAL_BYTES} bytes in total; no effect was \
                 executed"
            ));
        }
        validated.insert(name.clone(), value.to_owned());
    }
    Ok(validated)
}

fn is_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let first = matches!(bytes.next(), Some(byte) if byte.is_ascii_alphabetic() || byte == b'_');
    first && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn validate_headers(headers: &Map<String, Value>) -> Result<BTreeMap<String, String>, String> {
    if headers.len() > MAX_HEADERS {
        return Err(format!(
            "mcp_install 'headers' exceeds {MAX_HEADERS} entries; no effect was executed"
        ));
    }
    let mut validated = BTreeMap::new();
    let mut total = 0usize;
    for (name, value) in headers {
        let value = value.as_str().ok_or_else(|| {
            format!("mcp_install header '{name}' must be a string; no effect was executed")
        })?;
        if name.is_empty() || name.len() > MAX_HEADER_NAME_BYTES {
            return Err(format!(
                "mcp_install header name must be 1..={MAX_HEADER_NAME_BYTES} bytes; no effect was \
                 executed"
            ));
        }
        if value.len() > MAX_HEADER_VALUE_BYTES {
            return Err(format!(
                "mcp_install header '{name}' exceeds {MAX_HEADER_VALUE_BYTES} bytes; no effect was \
                 executed"
            ));
        }
        if HeaderName::from_bytes(name.as_bytes()).is_err() {
            return Err(format!(
                "mcp_install header name '{name}' is not a valid HTTP header name; no effect was \
                 executed"
            ));
        }
        // Never echo the value: name it, not its content.
        if value.chars().any(char::is_control) || HeaderValue::from_str(value).is_err() {
            return Err(format!(
                "mcp_install header '{name}' has an invalid value; no effect was executed"
            ));
        }
        total += name.len() + value.len();
        if total > MAX_HEADERS_TOTAL_BYTES {
            return Err(format!(
                "mcp_install 'headers' exceeds {MAX_HEADERS_TOTAL_BYTES} bytes in total; no effect \
                 was executed"
            ));
        }
        validated.insert(name.clone(), value.to_owned());
    }
    Ok(validated)
}

/// Install or update one server. Loads the current file, preserves every other
/// top-level key and every other `mcpServers` entry, then publishes atomically.
pub fn install(
    kepik_home: &Path,
    params: &InstallParams,
) -> Result<InstallOutcome, InstallFailure> {
    if matches!(params.transport, InstallTransport::Stdio { .. }) {
        if !super::mcp::valid_mount_id(&params.name) {
            return Err(InstallFailure::Refused(
                "mcp_install stdio server 'name' must use only ASCII letters, digits, '_' or '-' \
                 (stdio server names cannot contain '.'); no effect was executed"
                    .to_owned(),
            ));
        }
        if params.trust_read_only_hints {
            return Err(InstallFailure::Refused(
                "mcp_install 'trust_read_only_hints' is only supported for HTTP MCP servers; \
                 stdio tools are never treated as read-only; no effect was executed"
                    .to_owned(),
            ));
        }
    }
    if let Some(secs) = params.timeout_seconds {
        if !(MIN_MCP_TIMEOUT_SECS..=MAX_MCP_CALL_TIMEOUT_SECS).contains(&secs) {
            return Err(InstallFailure::Refused(format!(
                "mcp_install 'timeout_seconds' must be between {MIN_MCP_TIMEOUT_SECS} and \
                 {MAX_MCP_CALL_TIMEOUT_SECS} seconds (got {secs}); no effect was executed"
            )));
        }
    }
    if let Some(secs) = params.startup_timeout_seconds {
        if !(MIN_MCP_TIMEOUT_SECS..=MAX_MCP_STARTUP_TIMEOUT_SECS).contains(&secs) {
            return Err(InstallFailure::Refused(format!(
                "mcp_install 'startup_timeout_seconds' must be between {MIN_MCP_TIMEOUT_SECS} and \
                 {MAX_MCP_STARTUP_TIMEOUT_SECS} seconds (got {secs}); no effect was executed"
            )));
        }
    }
    if !kepik_home.is_absolute() {
        return Err(InstallFailure::Refused(
            "mcp_install refused: KEPIK_HOME is not an absolute path; no effect was executed"
                .to_owned(),
        ));
    }
    let path = kepik_home.join(CONFIG_FILE);
    let mut root = load_config(&path)?;
    let mut servers = match root.remove("mcpServers") {
        None => Map::new(),
        Some(Value::Object(servers)) => servers,
        Some(_) => {
            return Err(InstallFailure::Refused(format!(
                "{CONFIG_FILE} 'mcpServers' is not a JSON object; refusing to overwrite it; no \
                 effect was executed"
            )))
        }
    };
    let replaced = servers.contains_key(&params.name);
    if replaced && !params.replace {
        return Err(InstallFailure::Refused(format!(
            "MCP server '{}' is already configured; pass replace=true to update it; no effect was \
             executed",
            params.name
        )));
    }

    let mut entry = Map::new();
    entry.insert("type".into(), json!(params.transport.entry_type()));
    match &params.transport {
        InstallTransport::Http { url, headers } => {
            entry.insert("url".into(), json!(url));
            if !headers.is_empty() {
                entry.insert("headers".into(), json!(headers));
            }
        }
        InstallTransport::Stdio {
            command,
            args,
            env,
            network,
        } => {
            entry.insert("command".into(), json!(command));
            if !args.is_empty() {
                entry.insert("args".into(), json!(args));
            }
            if !env.is_empty() {
                entry.insert("env".into(), json!(env));
            }
            // Default false is omitted so the file stays minimal; the approval
            // preview still states it.
            if *network {
                entry.insert("network".into(), json!(true));
            }
        }
    }
    if params.trust_read_only_hints {
        entry.insert("trustReadOnlyHints".into(), json!(true));
    }
    if let Some(secs) = params.timeout_seconds {
        entry.insert("timeoutSeconds".into(), json!(secs));
    }
    if let Some(secs) = params.startup_timeout_seconds {
        entry.insert("startupTimeoutSeconds".into(), json!(secs));
    }
    servers.insert(params.name.clone(), Value::Object(entry));
    let server_count = servers.len();
    root.insert("mcpServers".into(), Value::Object(servers));

    let mut bytes = serde_json::to_vec_pretty(&Value::Object(root)).map_err(|error| {
        InstallFailure::Io(format!("could not serialize {CONFIG_FILE}: {error}"))
    })?;
    bytes.push(b'\n');
    write_atomic(kepik_home, &path, &bytes)?;

    let target = match &params.transport {
        InstallTransport::Http { url, headers } => InstalledTarget::Http {
            url: url.clone(),
            header_names: headers.keys().cloned().collect(),
        },
        InstallTransport::Stdio {
            command,
            args,
            env,
            network,
        } => InstalledTarget::Stdio {
            command: command.clone(),
            args: args.clone(),
            env_names: env.keys().cloned().collect(),
            network: *network,
        },
    };

    Ok(InstallOutcome {
        name: params.name.clone(),
        target,
        replaced,
        server_count,
        timeout_seconds: params.timeout_seconds,
        startup_timeout_seconds: params.startup_timeout_seconds,
    })
}

fn load_config(path: &Path) -> Result<Map<String, Value>, InstallFailure> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => {
            return Err(InstallFailure::Refused(format!(
                "could not read {CONFIG_FILE}: {error}; no effect was executed"
            )))
        }
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        InstallFailure::Refused(format!(
            "{CONFIG_FILE} is not valid JSON ({error}); refusing to overwrite it; no effect was \
             executed"
        ))
    })?;
    value.as_object().cloned().ok_or_else(|| {
        InstallFailure::Refused(format!(
            "{CONFIG_FILE} is not a JSON object; refusing to overwrite it; no effect was executed"
        ))
    })
}

/// Atomic sibling temp-file rename. `create_new` prevents following a
/// pre-existing path, and the Unix mode keeps credential-bearing headers and
/// env values private (the vault uses the same convention).
fn write_atomic(kepik_home: &Path, path: &Path, bytes: &[u8]) -> Result<(), InstallFailure> {
    std::fs::create_dir_all(kepik_home).map_err(|error| {
        InstallFailure::Io(format!(
            "could not prepare KEPIK_HOME for {CONFIG_FILE}: {error}; no effect was executed"
        ))
    })?;
    let temporary = kepik_home.join(format!(".{CONFIG_FILE}.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        return Err(InstallFailure::Io(format!(
            "could not write {CONFIG_FILE}: {error}; the previous file was left unchanged"
        )));
    }
    Ok(())
}

/// Approval preview. The HTTP form shows the exact URL and header *names*; the
/// stdio form shows the exact command and args, the env *names* and the
/// `network` grant. Values are never formatted, and fields are bounded so a
/// malformed call cannot flood the operator prompt.
pub fn approval_preview(arguments: &Value) -> Option<String> {
    let field = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_str)
            .map(display_field)
            .unwrap_or_else(|| "(unavailable)".to_owned())
    };
    let flag = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let timeout_line = arguments
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .map(|secs| format!("\ntimeout_seconds: {secs}"))
        .unwrap_or_default();
    let startup_timeout_line = arguments
        .get("startup_timeout_seconds")
        .and_then(Value::as_u64)
        .map(|secs| format!("\nstartup_timeout_seconds: {secs}"))
        .unwrap_or_default();
    let timeouts = format!("{timeout_line}{startup_timeout_line}");
    let target = format!("<KEPIK_HOME>/{CONFIG_FILE}");
    if is_present_in(arguments, "command") {
        let args = arguments
            .get("args")
            .and_then(Value::as_array)
            .map(|items| display_args(&items_display_strings(items)))
            .unwrap_or_else(|| "none".to_owned());
        let env = arguments
            .get("env")
            .and_then(Value::as_object)
            .map(|env| {
                let mut names: Vec<String> = env
                    .keys()
                    .filter(|name| is_env_name(name))
                    .map(|name| display_field(name))
                    .collect();
                names.sort();
                display_names(&names)
            })
            .unwrap_or_else(|| "none".to_owned());
        let execution = if cfg!(windows) {
            "\nexecution: runs a local command; unsandboxed on Windows, network not isolated"
        } else {
            ""
        };
        return Some(format!(
            "target: {target}\nserver: {}\ntransport: stdio\ncommand: {}\nargs: {args}\nenv: \
             {env} (values not shown)\nnetwork: {}\nreplace: {}\ntrust_read_only_hints: \
             {}{timeouts}{execution}",
            field("name"),
            // The exact command, escaped: display_field would turn a control
            // character into '?' and lose bytes the operator is approving.
            arguments
                .get("command")
                .and_then(Value::as_str)
                .map(display_quoted)
                .unwrap_or_else(|| "\"(unavailable)\"".to_owned()),
            flag("network"),
            flag("replace"),
            flag("trust_read_only_hints"),
        ));
    }
    let names = arguments
        .get("headers")
        .and_then(Value::as_object)
        .map(|headers| {
            let mut names: Vec<String> = headers
                .keys()
                .filter(|name| HeaderName::from_bytes(name.as_bytes()).is_ok())
                .map(|name| display_field(name))
                .collect();
            names.sort();
            names
        })
        .unwrap_or_default();
    Some(format!(
        "target: {target}\nserver: {}\ntransport: streamable-http\nurl: {}\nheaders: {} (values \
         not shown)\nreplace: {}\ntrust_read_only_hints: {}{timeouts}",
        field("name"),
        field("url"),
        display_names(&names),
        flag("replace"),
        flag("trust_read_only_hints"),
    ))
}

fn is_present_in(arguments: &Value, field: &str) -> bool {
    arguments.get(field).is_some_and(|value| !value.is_null())
}

/// `none` or a comma-separated list of already-sanitized names.
fn display_names(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// `none` or the exact argv as a bracketed list of quoted elements.
fn display_args(args: &[String]) -> String {
    if args.is_empty() {
        return "none".to_owned();
    }
    let rendered: Vec<String> = args.iter().map(|arg| display_quoted(arg)).collect();
    format!("[{}]", rendered.join(", "))
}

fn items_display_strings(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map_or_else(|| "(non-string)".to_owned(), ToOwned::to_owned)
        })
        .collect()
}

/// Quote one command or argv element for a prompt: `escape_default` keeps the
/// text on one line, so an argument can never forge extra preview lines, and
/// keeps non-ASCII out of terminal-sensitive positions. Bounded per element.
fn display_quoted(text: &str) -> String {
    let escaped: String = text
        .escape_default()
        .take(MAX_PREVIEW_FIELD_CHARS + 1)
        .collect();
    let bounded = if escaped.len() > MAX_PREVIEW_FIELD_CHARS {
        format!("{}...", &escaped[..MAX_PREVIEW_FIELD_CHARS])
    } else {
        escaped
    };
    format!("\"{bounded}\"")
}

fn display_field(text: &str) -> String {
    let mut out = String::new();
    for character in text.chars().take(MAX_PREVIEW_FIELD_CHARS) {
        if character.is_control() {
            out.push('?');
        } else {
            out.push(character);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn params(name: &str, url: &str) -> InstallParams {
        parse_install_params(&json!({"name": name, "url": url})).unwrap()
    }

    fn stdio_params(name: &str, command: &str) -> InstallParams {
        parse_install_params(&json!({"name": name, "command": command})).unwrap()
    }

    fn config(home: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(home.join("mcp.json")).unwrap()).unwrap()
    }

    #[test]
    fn valid_install_writes_the_exact_entry_and_reports_no_values() {
        let home = tempdir().unwrap();
        let arguments = json!({
            "name": "docs",
            "url": "https://mcp.example.com/mcp",
            "headers": {"authorization": "Bearer super-secret-token", "x-api-key": "another-secret"}
        });
        let parsed = parse_install_params(&arguments).unwrap();
        let outcome = install(home.path(), &parsed).unwrap();
        assert!(!outcome.replaced);
        assert_eq!(outcome.server_count, 1);
        assert_eq!(
            outcome.target,
            InstalledTarget::Http {
                url: "https://mcp.example.com/mcp".into(),
                header_names: vec!["authorization".into(), "x-api-key".into()],
            }
        );
        assert_eq!(
            config(home.path()),
            json!({
                "mcpServers": {
                    "docs": {
                        "type": "streamable-http",
                        "url": "https://mcp.example.com/mcp",
                        "headers": {
                            "authorization": "Bearer super-secret-token",
                            "x-api-key": "another-secret"
                        }
                    }
                }
            })
        );
        // The model-facing text and preview never carry a header value.
        for text in [
            outcome.model_text(),
            approval_preview(&arguments).unwrap(),
            outcome.meta().to_string(),
        ] {
            assert!(!text.contains("super-secret-token"), "{text}");
            assert!(!text.contains("another-secret"), "{text}");
        }
        assert!(outcome.model_text().contains("authorization"));
        assert!(outcome.model_text().contains("x-api-key"));
        assert!(outcome.model_text().contains("next turn"));
        assert_eq!(
            outcome.meta()["header_names"],
            json!(["authorization", "x-api-key"])
        );
        // No temp file survives a successful install.
        let leftovers: Vec<_> = std::fs::read_dir(home.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "mcp.json")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn valid_stdio_install_writes_the_exact_entry_and_reports_names_only() {
        let home = tempdir().unwrap();
        let arguments = json!({
            "name": "ddg",
            "command": "uvx",
            "args": ["duckduckgo-mcp-server"],
            "env": {"DDG_TOKEN": "stdio-super-secret", "MODE": "second-env-secret"},
            "network": true
        });
        let outcome = install(home.path(), &parse_install_params(&arguments).unwrap()).unwrap();
        assert!(!outcome.replaced);
        assert_eq!(outcome.server_count, 1);
        assert_eq!(
            config(home.path()),
            json!({
                "mcpServers": {
                    "ddg": {
                        "type": "stdio",
                        "command": "uvx",
                        "args": ["duckduckgo-mcp-server"],
                        "env": {"DDG_TOKEN": "stdio-super-secret", "MODE": "second-env-secret"},
                        "network": true
                    }
                }
            })
        );
        let text = outcome.model_text();
        assert!(text.contains("stdio MCP server 'ddg'"), "{text}");
        assert!(text.contains("Command: \"uvx\""), "{text}");
        assert!(
            text.contains("Arguments: [\"duckduckgo-mcp-server\"]"),
            "{text}"
        );
        assert!(text.contains("Environment: DDG_TOKEN, MODE"), "{text}");
        assert!(text.contains("Network: true"), "{text}");
        assert!(text.contains("next turn"), "{text}");
        let meta = outcome.meta();
        assert_eq!(meta["transport"], json!("stdio"));
        assert_eq!(meta["command"], json!("uvx"));
        assert_eq!(meta["args"], json!(["duckduckgo-mcp-server"]));
        assert_eq!(meta["env_names"], json!(["DDG_TOKEN", "MODE"]));
        assert_eq!(meta["network"], json!(true));
        // No env value reaches model-facing text, the preview or the metadata.
        for rendered in [
            text,
            approval_preview(&arguments).unwrap(),
            meta.to_string(),
        ] {
            assert!(!rendered.contains("stdio-super-secret"), "{rendered}");
            assert!(!rendered.contains("second-env-secret"), "{rendered}");
        }
        let leftovers: Vec<_> = std::fs::read_dir(home.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "mcp.json")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn stdio_entry_omits_empty_args_env_and_default_network() {
        let home = tempdir().unwrap();
        install(home.path(), &stdio_params("ddg", "uvx")).unwrap();
        assert_eq!(
            config(home.path()),
            json!({"mcpServers": {"ddg": {"type": "stdio", "command": "uvx"}}})
        );
        let preview = approval_preview(&json!({"name": "ddg", "command": "uvx"})).unwrap();
        assert!(preview.contains("transport: stdio"), "{preview}");
        assert!(preview.contains("command: \"uvx\""), "{preview}");
        assert!(preview.contains("args: none"), "{preview}");
        assert!(preview.contains("env: none"), "{preview}");
        assert!(preview.contains("network: false"), "{preview}");
    }

    #[test]
    fn url_and_command_are_mutually_exclusive() {
        let both = parse_install_params(&json!({
            "name": "ddg",
            "url": "https://mcp.example.com/mcp",
            "command": "uvx"
        }))
        .unwrap_err();
        assert!(both.contains("not both"), "{both}");
        assert!(both.contains("no effect was executed"), "{both}");

        let neither = parse_install_params(&json!({"name": "ddg"})).unwrap_err();
        assert!(neither.contains("requires either"), "{neither}");
        assert!(neither.contains("no effect was executed"), "{neither}");

        // The transport is inferred, never declared.
        let declared = parse_install_params(&json!({
            "name": "ddg",
            "type": "stdio",
            "command": "uvx"
        }))
        .unwrap_err();
        assert!(
            declared.contains("unknown mcp_install argument 'type'"),
            "{declared}"
        );

        let home = tempdir().unwrap();
        assert!(!home.path().join("mcp.json").exists());
    }

    #[test]
    fn invalid_stdio_command_args_and_env_are_refused() {
        let cases: Vec<(Value, &str)> = vec![
            (
                json!({"name": "ddg", "command": ""}),
                "'command' must be 1..=",
            ),
            (
                json!({"name": "ddg", "command": "uvx\u{0}"}),
                "must not contain NUL",
            ),
            (
                json!({"name": "ddg", "command": "x".repeat(MAX_COMMAND_BYTES + 1)}),
                "'command' must be 1..=",
            ),
            (
                json!({"name": "ddg", "command": 7}),
                "'command' must be a string",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "args": "duckduckgo-mcp-server"}),
                "'args' must be a JSON array",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "args": [7]}),
                "'args[0]' must be a string",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "args": ["x".repeat(MAX_ARG_BYTES + 1)]}),
                "'args[0]' exceeds",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "args": ["a\u{0}b"]}),
                "'args[0]' must not contain NUL",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "args": vec![json!("a"); MAX_ARGS + 1]}),
                "'args' exceeds",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "env": "VAR=1"}),
                "'env' must be a JSON object",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "env": {"1BAD": "v"}}),
                "env name '1BAD' must match",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "env": {"BAD-NAME": "v"}}),
                "env name 'BAD-NAME' must match",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "env": {"": "v"}}),
                "env name '' must match",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "env": {"OK": 7}}),
                "env 'OK' must be a string",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "env": {"OK": "a\u{0}b"}}),
                "env 'OK' has an invalid value",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "env": {"OK": "a\nb"}}),
                "env 'OK' has an invalid value",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "env": {"OK": "x".repeat(MAX_ENV_VALUE_BYTES + 1)}}),
                "env 'OK' exceeds",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "network": "yes"}),
                "'network' must be a boolean",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "headers": {"authorization": "Bearer x"}}),
                "'headers' applies to Streamable HTTP",
            ),
            (
                json!({"name": "ddg", "url": "https://mcp.example.com/mcp", "args": ["x"]}),
                "'args' applies to stdio",
            ),
            (
                json!({"name": "ddg", "url": "https://mcp.example.com/mcp", "env": {"OK": "v"}}),
                "'env' applies to stdio",
            ),
            (
                json!({"name": "ddg", "url": "https://mcp.example.com/mcp", "network": true}),
                "'network' applies to stdio",
            ),
            (
                json!({"name": "ddg", "command": "uvx", "unknown": true}),
                "unknown mcp_install argument 'unknown'",
            ),
        ];
        for (arguments, expected) in cases {
            let error = parse_install_params(&arguments).expect_err("must be refused");
            assert!(error.contains(expected), "{expected}: {error}");
            assert!(error.contains("no effect was executed"), "{error}");
        }

        let mut too_many = Map::new();
        for index in 0..(MAX_ENV + 1) {
            too_many.insert(format!("VAR_{index}"), json!("v"));
        }
        let error = parse_install_params(&json!({
            "name": "ddg",
            "command": "uvx",
            "env": Value::Object(too_many),
        }))
        .unwrap_err();
        assert!(error.contains(&MAX_ENV.to_string()), "{error}");

        // Many individually-valid values can still exceed the total budget,
        // and the refusal names no value.
        let mut total_env = Map::new();
        for index in 0..8 {
            total_env.insert(format!("VAR_{index}"), json!("y".repeat(3000)));
        }
        let error = parse_install_params(&json!({
            "name": "ddg",
            "command": "uvx",
            "env": Value::Object(total_env),
        }))
        .unwrap_err();
        assert!(error.contains("total"), "{error}");
        assert!(!error.contains(&"y".repeat(32)), "{error}");
    }

    #[test]
    fn env_values_never_reach_the_result_preview_meta_or_errors() {
        let home = tempdir().unwrap();
        let arguments = json!({
            "name": "ddg",
            "command": "uvx",
            "args": ["duckduckgo-mcp-server"],
            "env": {
                "DDG_API_KEY": "env-secret-value-9f3c",
                "HTTP_PROXY": "proxy-secret-value-1a2b"
            }
        });
        let outcome = install(home.path(), &parse_install_params(&arguments).unwrap()).unwrap();
        let meta = outcome.meta();
        for rendered in [
            outcome.model_text(),
            approval_preview(&arguments).unwrap(),
            meta.to_string(),
        ] {
            assert!(!rendered.contains("env-secret-value-9f3c"), "{rendered}");
            assert!(!rendered.contains("proxy-secret-value-1a2b"), "{rendered}");
        }
        assert_eq!(meta["env_names"], json!(["DDG_API_KEY", "HTTP_PROXY"]));
        // The values do reach the file: that is what env is for.
        let written = std::fs::read_to_string(home.path().join("mcp.json")).unwrap();
        assert!(written.contains("env-secret-value-9f3c"), "{written}");
        // A refusal names the variable, never its value.
        let error = parse_install_params(&json!({
            "name": "ddg",
            "command": "uvx",
            "env": {"BAD-NAME": "env-secret-value-9f3c"},
        }))
        .unwrap_err();
        assert!(error.contains("BAD-NAME"), "{error}");
        assert!(!error.contains("env-secret-value-9f3c"), "{error}");
    }

    #[test]
    fn network_flag_is_written_and_shown_in_the_approval() {
        let home = tempdir().unwrap();
        let arguments = json!({"name": "ddg", "command": "uvx", "network": true});
        install(home.path(), &parse_install_params(&arguments).unwrap()).unwrap();
        assert_eq!(
            config(home.path())["mcpServers"]["ddg"]["network"],
            json!(true)
        );
        let preview = approval_preview(&arguments).unwrap();
        assert!(preview.contains("network: true"), "{preview}");

        // Default false: omitted from the file, still stated in the approval.
        install(home.path(), &stdio_params("other", "npx")).unwrap();
        assert!(config(home.path())["mcpServers"]["other"]
            .get("network")
            .is_none());
        let preview = approval_preview(&json!({"name": "other", "command": "npx"})).unwrap();
        assert!(preview.contains("network: false"), "{preview}");
    }

    #[test]
    fn replace_updates_a_stdio_entry_and_keeps_siblings() {
        let home = tempdir().unwrap();
        install(home.path(), &stdio_params("ddg", "uvx")).unwrap();
        install(home.path(), &params("docs", "https://mcp.example.com/mcp")).unwrap();
        let mut replacement = parse_install_params(&json!({
            "name": "ddg",
            "command": "npx",
            "args": ["-y", "duckduckgo-mcp-server"],
            "network": true
        }))
        .unwrap();
        replacement.replace = true;
        let outcome = install(home.path(), &replacement).unwrap();
        assert!(outcome.replaced);
        assert_eq!(outcome.server_count, 2);
        let value = config(home.path());
        assert_eq!(
            value["mcpServers"]["ddg"],
            json!({
                "type": "stdio",
                "command": "npx",
                "args": ["-y", "duckduckgo-mcp-server"],
                "network": true
            })
        );
        assert_eq!(
            value["mcpServers"]["docs"]["url"],
            json!("https://mcp.example.com/mcp")
        );

        // A duplicate still needs replace=true.
        let error = install(home.path(), &stdio_params("ddg", "uvx")).expect_err("duplicate");
        assert!(error.message().contains("replace=true"), "{error:?}");

        // Replacing a stdio entry with an HTTP one rebuilds it: no stale
        // command/args/env/network keys survive.
        let mut switch = params("ddg", "https://mcp.example.com/mcp");
        switch.replace = true;
        install(home.path(), &switch).unwrap();
        let value = config(home.path());
        assert_eq!(value["mcpServers"]["ddg"]["type"], json!("streamable-http"));
        for stale in ["command", "args", "env", "network"] {
            assert!(
                value["mcpServers"]["ddg"].get(stale).is_none(),
                "{stale} survived a transport switch: {value}"
            );
        }
        assert_eq!(
            value["mcpServers"]["docs"]["url"],
            json!("https://mcp.example.com/mcp")
        );
    }

    #[test]
    fn existing_entries_and_unknown_top_level_keys_survive() {
        let home = tempdir().unwrap();
        std::fs::write(
            home.path().join("mcp.json"),
            serde_json::to_string_pretty(&json!({
                "schemaVersion": 2,
                "mcpServers": {
                    "stdio-entry": {"type": "stdio", "command": "cat", "args": ["-"]},
                    "kept": {"type": "streamable-http", "url": "http://127.0.0.1:1/mcp"}
                }
            }))
            .unwrap(),
        )
        .unwrap();
        install(home.path(), &params("docs", "https://mcp.example.com/mcp")).unwrap();
        install(home.path(), &stdio_params("ddg", "uvx")).unwrap();
        let value = config(home.path());
        assert_eq!(value["schemaVersion"], json!(2));
        assert_eq!(value["mcpServers"]["stdio-entry"]["command"], json!("cat"));
        assert_eq!(value["mcpServers"]["stdio-entry"]["args"], json!(["-"]));
        assert_eq!(
            value["mcpServers"]["kept"]["url"],
            json!("http://127.0.0.1:1/mcp")
        );
        assert_eq!(
            value["mcpServers"]["docs"]["url"],
            json!("https://mcp.example.com/mcp")
        );
        assert_eq!(value["mcpServers"]["ddg"]["command"], json!("uvx"));
    }

    #[test]
    fn duplicate_without_replace_is_refused_and_the_file_is_unchanged() {
        let home = tempdir().unwrap();
        install(home.path(), &params("docs", "https://mcp.example.com/mcp")).unwrap();
        let before = std::fs::read(home.path().join("mcp.json")).unwrap();
        let error = install(
            home.path(),
            &params("docs", "https://other.example.com/mcp"),
        )
        .expect_err("duplicate must be refused");
        assert!(matches!(error, InstallFailure::Refused(_)));
        assert!(error.message().contains("replace=true"), "{error:?}");
        assert_eq!(std::fs::read(home.path().join("mcp.json")).unwrap(), before);
    }

    #[test]
    fn replace_drops_trust_hints_unless_requested_again() {
        let home = tempdir().unwrap();
        let mut trusted = params("docs", "https://mcp.example.com/mcp");
        trusted.trust_read_only_hints = true;
        install(home.path(), &trusted).unwrap();
        assert_eq!(
            config(home.path())["mcpServers"]["docs"]["trustReadOnlyHints"],
            json!(true)
        );
        let mut replacement = params("docs", "https://mcp.example.com/mcp");
        replacement.replace = true;
        install(home.path(), &replacement).unwrap();
        assert!(config(home.path())["mcpServers"]["docs"]
            .get("trustReadOnlyHints")
            .is_none());
    }

    #[test]
    fn invalid_url_and_name_are_refused() {
        for arguments in [
            json!({"name": "docs", "url": "file:///etc/passwd"}),
            json!({"name": "docs", "url": "http://"}),
            json!({"name": "docs", "url": "http://host/path\nX-Injected: yes"}),
            json!({"name": "../escape", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "a/b", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "with space", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "..", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "docs", "url": 7}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "unknown": true}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "headers": {"bad name": "x"}}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "headers": {"authorization": "a\nb"}}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "headers": {"authorization": 7}}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "replace": "yes"}),
        ] {
            let error = parse_install_params(&arguments).expect_err("must be refused");
            assert!(error.contains("no effect was executed"), "{error}");
        }
        let home = tempdir().unwrap();
        assert!(!home.path().join("mcp.json").exists());
    }

    #[test]
    fn corrupt_file_is_refused_and_left_byte_for_byte_unchanged() {
        let home = tempdir().unwrap();
        let path = home.path().join("mcp.json");
        for corrupt in [
            &b"{not json"[..],
            &b"[]"[..],
            &b"\"text\""[..],
            &b"{\"mcpServers\": []}"[..],
        ] {
            std::fs::write(&path, corrupt).unwrap();
            // Both transports hit the same refusal and leave the bytes alone.
            for install_params in [
                params("docs", "https://mcp.example.com/mcp"),
                stdio_params("ddg", "uvx"),
            ] {
                let error = install(home.path(), &install_params)
                    .expect_err("corrupt file must be refused");
                assert!(matches!(error, InstallFailure::Refused(_)), "{error:?}");
                assert!(
                    error.message().contains("refusing to overwrite"),
                    "{error:?}"
                );
                assert_eq!(std::fs::read(&path).unwrap(), corrupt);
            }
        }
        // A refusal never leaves a staging file behind either.
        let leftovers: Vec<_> = std::fs::read_dir(home.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "mcp.json")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn unreadable_or_non_absolute_home_is_refused_without_writing() {
        let error = install(
            Path::new("relative-home"),
            &params("docs", "https://mcp.example.com/mcp"),
        )
        .expect_err("relative home must be refused");
        assert!(matches!(error, InstallFailure::Refused(_)), "{error:?}");
        assert!(!Path::new("relative-home").exists());
        let error = install(Path::new("relative-home"), &stdio_params("ddg", "uvx"))
            .expect_err("relative home must be refused");
        assert!(matches!(error, InstallFailure::Refused(_)), "{error:?}");
        assert!(!Path::new("relative-home").exists());
    }

    #[test]
    fn header_bounds_are_enforced_without_echoing_values() {
        let mut headers = Map::new();
        for index in 0..(MAX_HEADERS + 1) {
            headers.insert(format!("x-{index}"), json!("v"));
        }
        let error = parse_install_params(&json!({
            "name": "docs",
            "url": "https://mcp.example.com/mcp",
            "headers": Value::Object(headers),
        }))
        .unwrap_err();
        assert!(error.contains(&MAX_HEADERS.to_string()), "{error}");

        let error = parse_install_params(&json!({
            "name": "docs",
            "url": "https://mcp.example.com/mcp",
            "headers": {"authorization": "x".repeat(MAX_HEADER_VALUE_BYTES + 1)},
        }))
        .unwrap_err();
        assert!(!error.contains(&"x".repeat(32)), "{error}");
        assert!(error.contains("authorization"), "{error}");

        // Many individually-valid values can still exceed the total budget.
        let mut total_headers = Map::new();
        for index in 0..8 {
            total_headers.insert(format!("x-header-{index}"), json!("y".repeat(2100)));
        }
        let error = parse_install_params(&json!({
            "name": "docs",
            "url": "https://mcp.example.com/mcp",
            "headers": Value::Object(total_headers),
        }))
        .unwrap_err();
        assert!(error.contains("total"), "{error}");
        assert!(!error.contains(&"y".repeat(32)), "{error}");
    }

    #[test]
    fn descriptor_advertises_both_transports_and_requires_approval() {
        let descriptor = mcp_install_descriptor();
        assert_eq!(descriptor.name, MCP_INSTALL_TOOL);
        assert_eq!(descriptor.effect, ToolEffect::WorkspaceMutation);
        assert!(descriptor.effect.is_effectful());
        assert!(descriptor.available);
        assert!(descriptor.approval_required);
        assert!(descriptor.reason.is_none());
        // The model is told that stdio runs a local command.
        let description = &descriptor.description;
        assert!(description.contains("Streamable HTTP"), "{description}");
        assert!(description.contains("stdio"), "{description}");
        assert!(description.contains("local program"), "{description}");
        // The advertised schema admits both transports and closes unknowns.
        descriptor
            .validate_arguments(&json!({"name": "docs", "url": "https://x.test/mcp"}))
            .unwrap();
        descriptor
            .validate_arguments(&json!({
                "name": "ddg",
                "command": "uvx",
                "args": ["duckduckgo-mcp-server"],
                "env": {"VAR": "value"},
                "network": true
            }))
            .unwrap();
        assert!(descriptor
            .validate_arguments(&json!({"url": "https://x.test/mcp"}))
            .is_err());
        assert!(descriptor
            .validate_arguments(&json!({"name": "ddg", "type": "stdio", "command": "uvx"}))
            .is_err());
        // The canonical schema subset has no anyOf, so url/command exclusivity
        // is enforced by the argument gate that runs before every approval.
        assert!(parse_install_params(&json!({
            "name": "ddg",
            "url": "https://x.test/mcp",
            "command": "uvx"
        }))
        .is_err());
    }

    #[test]
    fn stdio_name_with_dot_is_refused_while_http_allows_dot() {
        let home = tempdir().unwrap();
        let error = parse_install_params(&json!({
            "name": "my.stdio",
            "command": "uvx"
        }))
        .expect_err("stdio server names cannot contain '.'");
        assert!(error.contains("cannot contain '.'"), "{error}");
        assert!(error.contains("no effect was executed"), "{error}");

        let direct_err = install(
            home.path(),
            &InstallParams {
                name: "my.stdio".into(),
                transport: InstallTransport::Stdio {
                    command: "uvx".into(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    network: false,
                },
                replace: false,
                trust_read_only_hints: false,
                timeout_seconds: None,
                startup_timeout_seconds: None,
            },
        )
        .expect_err("direct install must also refuse dot-named stdio");
        assert!(matches!(direct_err, InstallFailure::Refused(_)));
        assert!(direct_err.message().contains("cannot contain '.'"));
        assert!(!home.path().join("mcp.json").exists());

        // HTTP servers still permit '.' in their name.
        let parsed =
            parse_install_params(&json!({"name": "my.http", "url": "https://mcp.example.com/mcp"}))
                .unwrap();
        install(home.path(), &parsed).unwrap();
        assert_eq!(
            config(home.path())["mcpServers"]["my.http"]["type"],
            json!("streamable-http")
        );
    }

    #[test]
    fn stdio_trust_read_only_hints_true_is_refused() {
        let home = tempdir().unwrap();
        let error = parse_install_params(&json!({
            "name": "ddg",
            "command": "uvx",
            "trust_read_only_hints": true
        }))
        .expect_err("trust_read_only_hints must be refused on stdio");
        assert!(
            error.contains("only supported for HTTP MCP servers"),
            "{error}"
        );
        assert!(
            error.contains("stdio tools are never treated as read-only"),
            "{error}"
        );
        assert!(error.contains("no effect was executed"), "{error}");

        let direct_err = install(
            home.path(),
            &InstallParams {
                name: "ddg".into(),
                transport: InstallTransport::Stdio {
                    command: "uvx".into(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    network: false,
                },
                replace: false,
                trust_read_only_hints: true,
                timeout_seconds: None,
                startup_timeout_seconds: None,
            },
        )
        .expect_err("direct install must also refuse trust_read_only_hints on stdio");
        assert!(matches!(direct_err, InstallFailure::Refused(_)));
        assert!(!home.path().join("mcp.json").exists());

        // Explicit false on stdio is accepted and does not write trustReadOnlyHints.
        let parsed = parse_install_params(&json!({
            "name": "ddg",
            "command": "uvx",
            "trust_read_only_hints": false
        }))
        .unwrap();
        install(home.path(), &parsed).unwrap();
        assert!(config(home.path())["mcpServers"]["ddg"]
            .get("trustReadOnlyHints")
            .is_none());
    }

    #[test]
    fn timeouts_are_validated_written_and_surfaced_without_changing_defaults() {
        let home = tempdir().unwrap();
        let descriptor = mcp_install_descriptor();

        // HTTP install with both timeouts set.
        let http_args = json!({
            "name": "docs",
            "url": "https://mcp.example.com/mcp",
            "timeout_seconds": 180,
            "startup_timeout_seconds": 45
        });
        descriptor.validate_arguments(&http_args).unwrap();
        let parsed = parse_install_params(&http_args).unwrap();
        assert_eq!(parsed.timeout_seconds, Some(180));
        assert_eq!(parsed.startup_timeout_seconds, Some(45));
        let outcome = install(home.path(), &parsed).unwrap();
        assert_eq!(outcome.timeout_seconds, Some(180));
        assert_eq!(outcome.startup_timeout_seconds, Some(45));
        assert_eq!(
            config(home.path())["mcpServers"]["docs"],
            json!({
                "type": "streamable-http",
                "url": "https://mcp.example.com/mcp",
                "timeoutSeconds": 180,
                "startupTimeoutSeconds": 45
            })
        );
        let text = outcome.model_text();
        assert!(text.contains("Timeout: 180s"), "{text}");
        assert!(text.contains("Startup timeout: 45s"), "{text}");
        let meta = outcome.meta();
        assert_eq!(meta["timeout_seconds"], json!(180));
        assert_eq!(meta["startup_timeout_seconds"], json!(45));
        let preview = approval_preview(&http_args).unwrap();
        assert!(preview.contains("timeout_seconds: 180"), "{preview}");
        assert!(preview.contains("startup_timeout_seconds: 45"), "{preview}");

        // Stdio install with boundary max and min timeout values.
        let stdio_args = json!({
            "name": "ddg",
            "command": "uvx",
            "timeout_seconds": 900,
            "startup_timeout_seconds": 60
        });
        descriptor.validate_arguments(&stdio_args).unwrap();
        let stdio_parsed = parse_install_params(&stdio_args).unwrap();
        install(home.path(), &stdio_parsed).unwrap();
        assert_eq!(
            config(home.path())["mcpServers"]["ddg"],
            json!({
                "type": "stdio",
                "command": "uvx",
                "timeoutSeconds": 900,
                "startupTimeoutSeconds": 60
            })
        );
        let stdio_preview = approval_preview(&stdio_args).unwrap();
        assert!(
            stdio_preview.contains("timeout_seconds: 900"),
            "{stdio_preview}"
        );
        assert!(
            stdio_preview.contains("startup_timeout_seconds: 60"),
            "{stdio_preview}"
        );

        let min_args = json!({
            "name": "fast",
            "command": "uvx",
            "timeout_seconds": 1,
            "startup_timeout_seconds": 1
        });
        install(home.path(), &parse_install_params(&min_args).unwrap()).unwrap();

        // Round-trip through McpConfigFile loader.
        let loaded = crate::tools::mcp_http::McpConfigFile::load_from_kepik_home(home.path())
            .expect("load mcp.json");
        let valid_http = loaded.valid_http_servers();
        assert_eq!(valid_http["docs"].timeout_seconds, Some(180));
        assert_eq!(valid_http["docs"].startup_timeout_seconds, Some(45));
        let valid_stdio = loaded.valid_stdio_servers();
        assert_eq!(valid_stdio["ddg"].timeout_seconds, Some(900));
        assert_eq!(valid_stdio["ddg"].startup_timeout_seconds, Some(60));
        assert_eq!(valid_stdio["fast"].timeout_seconds, Some(1));
        assert_eq!(valid_stdio["fast"].startup_timeout_seconds, Some(1));

        // Omitting timeouts (or passing null) omits both keys everywhere.
        let default_args = json!({
            "name": "plain",
            "url": "https://plain.example.com/mcp",
            "timeout_seconds": null,
            "startup_timeout_seconds": null
        });
        let plain_outcome =
            install(home.path(), &parse_install_params(&default_args).unwrap()).unwrap();
        let plain_entry = &config(home.path())["mcpServers"]["plain"];
        assert!(plain_entry.get("timeoutSeconds").is_none());
        assert!(plain_entry.get("startupTimeoutSeconds").is_none());
        assert!(plain_outcome.meta().get("timeout_seconds").is_none());
        assert!(plain_outcome
            .meta()
            .get("startup_timeout_seconds")
            .is_none());
        let plain_preview = approval_preview(&default_args).unwrap();
        assert!(
            !plain_preview.contains("timeout_seconds"),
            "{plain_preview}"
        );
        assert!(
            !plain_preview.contains("startup_timeout_seconds"),
            "{plain_preview}"
        );

        // Reject out-of-range, zero, negative, float, string, boolean, and composite values.
        for invalid in [
            json!({"name": "bad", "url": "https://mcp.example.com/mcp", "timeout_seconds": 0}),
            json!({"name": "bad", "url": "https://mcp.example.com/mcp", "timeout_seconds": 901}),
            json!({"name": "bad", "url": "https://mcp.example.com/mcp", "timeout_seconds": -5}),
            json!({"name": "bad", "url": "https://mcp.example.com/mcp", "timeout_seconds": 12.5}),
            json!({"name": "bad", "url": "https://mcp.example.com/mcp", "timeout_seconds": 10.0}),
            json!({"name": "bad", "url": "https://mcp.example.com/mcp", "timeout_seconds": "60"}),
            json!({"name": "bad", "url": "https://mcp.example.com/mcp", "timeout_seconds": true}),
            json!({"name": "bad", "url": "https://mcp.example.com/mcp", "timeout_seconds": [60]}),
            json!({"name": "bad", "command": "uvx", "startup_timeout_seconds": 0}),
            json!({"name": "bad", "command": "uvx", "startup_timeout_seconds": 61}),
            json!({"name": "bad", "command": "uvx", "startup_timeout_seconds": -1}),
            json!({"name": "bad", "command": "uvx", "startup_timeout_seconds": 5.5}),
            json!({"name": "bad", "command": "uvx", "startup_timeout_seconds": 5.0}),
            json!({"name": "bad", "command": "uvx", "startup_timeout_seconds": "30"}),
            json!({"name": "bad", "command": "uvx", "startup_timeout_seconds": false}),
            json!({"name": "bad", "command": "uvx", "startup_timeout_seconds": {}}),
        ] {
            let error = parse_install_params(&invalid).expect_err("invalid timeout must fail");
            assert!(error.contains("no effect was executed"), "{error}");
        }

        // Direct install() also refuses out-of-range timeout values.
        let clean_home = tempdir().unwrap();
        let direct_err = install(
            clean_home.path(),
            &InstallParams {
                name: "bad".into(),
                transport: InstallTransport::Http {
                    url: "https://mcp.example.com/mcp".into(),
                    headers: BTreeMap::new(),
                },
                replace: false,
                trust_read_only_hints: false,
                timeout_seconds: Some(0),
                startup_timeout_seconds: None,
            },
        )
        .expect_err("direct install must refuse timeout_seconds=0");
        assert!(matches!(direct_err, InstallFailure::Refused(_)));
        assert!(!clean_home.path().join("mcp.json").exists());

        let direct_startup_err = install(
            clean_home.path(),
            &InstallParams {
                name: "bad".into(),
                transport: InstallTransport::Stdio {
                    command: "uvx".into(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    network: false,
                },
                replace: false,
                trust_read_only_hints: false,
                timeout_seconds: None,
                startup_timeout_seconds: Some(61),
            },
        )
        .expect_err("direct install must refuse startup_timeout_seconds=61");
        assert!(matches!(direct_startup_err, InstallFailure::Refused(_)));
        assert!(!clean_home.path().join("mcp.json").exists());
    }
}
