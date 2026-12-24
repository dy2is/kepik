//! Model-facing `mcp_install` tool: add or update one Streamable HTTP MCP
//! server in `<KEPIK_HOME>/mcp.json`.
//!
//! The tool is the write half of the existing read path: [`super::mcp_http`]
//! loads `mcp.json` and the daemon hot-reloads it, so an install performed in
//! one turn makes `mcp_search` / `mcp_call` appear on the next turn. Only
//! Streamable HTTP entries are supported here; a stdio `command` entry is
//! refused with a named message rather than silently ignored.
//!
//! Every refusal is a no-effect refusal: a corrupt `mcp.json` is never
//! overwritten, a duplicate name needs an explicit `replace`, and the write
//! itself is an atomic sibling temp-file rename. Header values may be
//! credentials, so they are validated but never echoed in the result, the
//! approval preview, or the metadata.

use super::mcp_http::validate_http_url;
use super::registry::{tool_result_schema, ToolDescriptor, ToolEffect};
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

pub const MCP_INSTALL_TOOL: &str = "mcp_install";

const CONFIG_FILE: &str = "mcp.json";
const MAX_SERVER_NAME_BYTES: usize = 128;
const MAX_HEADERS: usize = 32;
const MAX_HEADER_NAME_BYTES: usize = 128;
const MAX_HEADER_VALUE_BYTES: usize = 4096;
const MAX_HEADERS_TOTAL_BYTES: usize = 16 * 1024;
const MAX_PREVIEW_FIELD_CHARS: usize = 2048;

/// Validated `mcp_install` arguments. Header values stay inside this value and
/// are written to disk; they are never formatted into model-facing text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallParams {
    pub name: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub replace: bool,
    pub trust_read_only_hints: bool,
}

/// What one successful install did. Carries header *names* only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub name: String,
    pub url: String,
    pub header_names: Vec<String>,
    pub replaced: bool,
    pub server_count: usize,
}

impl InstallOutcome {
    /// Model-facing summary. Header values are deliberately absent.
    pub fn model_text(&self) -> String {
        let action = if self.replaced {
            "Updated"
        } else {
            "Installed"
        };
        let headers = if self.header_names.is_empty() {
            "none".to_owned()
        } else {
            self.header_names.join(", ")
        };
        format!(
            "{action} Streamable HTTP MCP server '{}' at {}.\nHeaders: {headers} (values not shown).\n\
             The daemon watches mcp.json and hot-reloads it: mcp_search and mcp_call become \
             available on the next turn.",
            self.name, self.url
        )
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
/// surface and may carry credentials, so it is never approval-free.
pub fn mcp_install_descriptor() -> ToolDescriptor {
    ToolDescriptor {
        name: MCP_INSTALL_TOOL.to_owned(),
        description: "Install or update one Streamable HTTP MCP server in the daemon's mcp.json so its tools become callable. This is how you add MCP capability yourself: after approval, the daemon hot-reloads mcp.json and mcp_search/mcp_call appear on the next turn. HTTP(S) URLs only; stdio command entries are refused. Header values are written but never echoed. A duplicate name is refused unless replace=true, and a corrupt mcp.json is never overwritten.".to_owned(),
        input_schema: json!({
            "type": "object",
            "required": ["name", "url"],
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                    "description": "Server name used by mcp_search/mcp_call. ASCII letters, digits, '.', '_' or '-' only."
                },
                "url": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 2048,
                    "description": "Streamable HTTP endpoint, http:// or https://."
                },
                "headers": {
                    "type": "object",
                    "maxProperties": 32,
                    "additionalProperties": {"type": "string"},
                    "description": "Optional request headers (for example authorization). Values are stored, never echoed."
                },
                "replace": {
                    "type": "boolean",
                    "description": "Replace an existing entry with this name. Default false; a duplicate is refused."
                },
                "trust_read_only_hints": {
                    "type": "boolean",
                    "description": "Operator opt-in: trust this server's readOnlyHint annotations for the batch-abort rule. Default false."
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
/// an invalid URL or header can never reach the approval preview.
pub fn parse_install_params(arguments: &Value) -> Result<InstallParams, String> {
    let object = arguments.as_object().ok_or_else(|| {
        "mcp_install arguments must be a JSON object; no effect was executed".to_owned()
    })?;
    if object.contains_key("command") {
        return Err(
            "mcp_install installs Streamable HTTP MCP servers only: a stdio 'command' entry is \
             refused; no effect was executed"
                .to_owned(),
        );
    }
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "name" | "url" | "headers" | "replace" | "trust_read_only_hints"
        ) {
            return Err(format!(
                "unknown mcp_install argument '{key}'; no effect was executed"
            ));
        }
    }

    let name = object.get("name").and_then(Value::as_str).ok_or_else(|| {
        "mcp_install requires a non-empty string 'name'; no effect was executed".to_owned()
    })?;
    validate_install_name(name)?;

    let raw_url = object.get("url").and_then(Value::as_str).ok_or_else(|| {
        "mcp_install requires a non-empty string 'url'; no effect was executed".to_owned()
    })?;
    let url =
        validate_http_url(raw_url).map_err(|error| format!("{error}; no effect was executed"))?;

    let headers = match object.get("headers") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(headers)) => validate_headers(headers)?,
        Some(_) => {
            return Err(
                "mcp_install 'headers' must be a JSON object of string values; no effect was \
                 executed"
                    .to_owned(),
            )
        }
    };

    Ok(InstallParams {
        name: name.to_owned(),
        url,
        headers,
        replace: optional_bool(object, "replace")?,
        trust_read_only_hints: optional_bool(object, "trust_read_only_hints")?,
    })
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
    entry.insert("type".into(), json!("streamable-http"));
    entry.insert("url".into(), json!(params.url));
    if !params.headers.is_empty() {
        entry.insert("headers".into(), json!(params.headers));
    }
    if params.trust_read_only_hints {
        entry.insert("trustReadOnlyHints".into(), json!(true));
    }
    servers.insert(params.name.clone(), Value::Object(entry));
    let server_count = servers.len();
    root.insert("mcpServers".into(), Value::Object(servers));

    let mut bytes = serde_json::to_vec_pretty(&Value::Object(root)).map_err(|error| {
        InstallFailure::Io(format!("could not serialize {CONFIG_FILE}: {error}"))
    })?;
    bytes.push(b'\n');
    write_atomic(kepik_home, &path, &bytes)?;

    Ok(InstallOutcome {
        name: params.name.clone(),
        url: params.url.clone(),
        header_names: params.headers.keys().cloned().collect(),
        replaced,
        server_count,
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
/// pre-existing path, and the Unix mode keeps credential-bearing headers
/// private (the vault uses the same convention).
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

/// Approval preview: the exact URL and header *names* only. Values are never
/// formatted, and fields are bounded so a malformed call cannot flood the
/// operator prompt.
pub fn approval_preview(arguments: &Value) -> Option<String> {
    let field = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_str)
            .map(display_field)
            .unwrap_or_else(|| "(unavailable)".to_owned())
    };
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
    let headers = if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    };
    let flag = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    Some(format!(
        "target: <KEPIK_HOME>/{CONFIG_FILE}\nserver: {}\nurl: {}\nheaders: {headers} (values not \
         shown)\nreplace: {}\ntrust_read_only_hints: {}",
        field("name"),
        field("url"),
        flag("replace"),
        flag("trust_read_only_hints"),
    ))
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
        assert_eq!(outcome.header_names, vec!["authorization", "x-api-key"]);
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
            serde_json::to_string(&outcome.header_names).unwrap(),
        ] {
            assert!(!text.contains("super-secret-token"), "{text}");
            assert!(!text.contains("another-secret"), "{text}");
        }
        assert!(outcome.model_text().contains("authorization"));
        assert!(outcome.model_text().contains("x-api-key"));
        assert!(outcome.model_text().contains("next turn"));
        // No temp file survives a successful install.
        let leftovers: Vec<_> = std::fs::read_dir(home.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "mcp.json")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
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
    fn replace_updates_the_entry_and_keeps_siblings() {
        let home = tempdir().unwrap();
        install(home.path(), &params("docs", "https://mcp.example.com/mcp")).unwrap();
        install(
            home.path(),
            &params("other", "https://other.example.com/mcp"),
        )
        .unwrap();
        let mut replacement = params("docs", "https://mcp.example.com/v2");
        replacement.replace = true;
        replacement
            .headers
            .insert("authorization".into(), "Bearer new".into());
        let outcome = install(home.path(), &replacement).unwrap();
        assert!(outcome.replaced);
        assert_eq!(outcome.server_count, 2);
        let value = config(home.path());
        assert_eq!(
            value["mcpServers"]["docs"]["url"],
            json!("https://mcp.example.com/v2")
        );
        assert_eq!(
            value["mcpServers"]["docs"]["headers"]["authorization"],
            json!("Bearer new")
        );
        assert_eq!(
            value["mcpServers"]["other"]["url"],
            json!("https://other.example.com/mcp")
        );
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
    fn invalid_url_name_and_stdio_command_are_refused() {
        for arguments in [
            json!({"name": "docs", "url": "file:///etc/passwd"}),
            json!({"name": "docs", "url": "http://"}),
            json!({"name": "docs", "url": "http://host/path\nX-Injected: yes"}),
            json!({"name": "../escape", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "a/b", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "with space", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "..", "url": "https://mcp.example.com/mcp"}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "command": "npx"}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "unknown": true}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "headers": {"bad name": "x"}}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "headers": {"authorization": "a\nb"}}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "headers": {"authorization": 7}}),
            json!({"name": "docs", "url": "https://mcp.example.com/mcp", "replace": "yes"}),
        ] {
            let error = parse_install_params(&arguments).expect_err("must be refused");
            assert!(error.contains("no effect was executed"), "{error}");
        }
        let stdio = parse_install_params(
            &json!({"name": "docs", "url": "https://x.test/mcp", "command": "npx"}),
        )
        .unwrap_err();
        assert!(stdio.contains("Streamable HTTP"), "{stdio}");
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
            let error = install(home.path(), &params("docs", "https://mcp.example.com/mcp"))
                .expect_err("corrupt file must be refused");
            assert!(matches!(error, InstallFailure::Refused(_)), "{error:?}");
            assert!(
                error.message().contains("refusing to overwrite"),
                "{error:?}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), corrupt);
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
    fn descriptor_is_the_write_family_and_requires_approval() {
        let descriptor = mcp_install_descriptor();
        assert_eq!(descriptor.name, MCP_INSTALL_TOOL);
        assert_eq!(descriptor.effect, ToolEffect::WorkspaceMutation);
        assert!(descriptor.effect.is_effectful());
        assert!(descriptor.available);
        assert!(descriptor.approval_required);
        assert!(descriptor.reason.is_none());
        // The advertised schema refuses stdio-shaped and unknown arguments,
        // and its required set matches the executor.
        assert!(descriptor
            .validate_arguments(&json!({"name": "docs", "url": "https://x.test/mcp"}))
            .is_ok());
        assert!(descriptor
            .validate_arguments(&json!({"url": "https://x.test/mcp"}))
            .is_err());
        assert!(descriptor
            .validate_arguments(&json!({
                "name": "docs",
                "url": "https://x.test/mcp",
                "command": "npx"
            }))
            .is_err());
    }
}
