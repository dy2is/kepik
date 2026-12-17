use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const GATE_INCOMPLETE: &str = "M6 tool security gate is not complete";

/// The exact refusal text for a `spawn` call when the subagent executor is not
/// wired into this build (B4(b1)). One source, cited by the host and tests.
pub const SUBAGENT_EXECUTOR_DISABLED: &str = "subagent executor is not enabled in this build";

/// A read-only parent (scope `None`) may never spawn a writing child. This is
/// the cheap b1 refusal; the full mode cap is enforced by the child runner in
/// B4(b2).
pub const SUBAGENT_READ_ONLY_PARENT_RW_REFUSAL: &str =
    "subagent mode=rw is refused: a read-only parent cannot spawn a writing child";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolEffect {
    ReadOnly,
    WorkspaceMutation,
    Process,
    Network,
    Interaction,
    /// A child agent turn. Effectful by definition: a spawn may read and (in
    /// `rw` mode) write through the child, so it is never treated as an
    /// observation.
    SubAgent,
}

impl ToolEffect {
    pub fn is_effectful(self) -> bool {
        self != Self::ReadOnly
    }
}

/// The explicit, closed set of effect families a session may enable.
///
/// There are exactly two variants and no others: the default [`Self::None`]
/// (read-only) and [`Self::WriteEdit`] (the user-authorized second slice:
/// `write` and `edit` only). There is deliberately no `All`, no shell/process
/// variant, and no configuration string that parses into a broader scope.
/// A scope is selected by the trusted daemon boundary, never derived from
/// untrusted model output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EffectsScope {
    /// Read-only: only the `read` tool may be advertised or dispatched.
    #[default]
    None,
    /// The second slice: `read`, `write`, and `edit` only.
    WriteEdit,
    /// Project effects: rooted filesystem effects plus bounded isolated exec.
    WriteEditExec,
}

/// Explicit capability gates resolved once by the trusted product boundary.
///
/// Default = every gate OFF, so the default descriptor catalog is byte-for-byte
/// the pre-B4 catalog. `kepik-core` never reads the environment for these: the
/// daemon resolves them and hands the decision in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolGates {
    /// Advertise the model-facing `spawn` tool. The executor is a later slice;
    /// with the gate ON a spawn call is refused with a named durable receipt.
    pub subagents: bool,
}

impl EffectsScope {
    /// Only the Linux backend can confine project commands. A missing
    /// bubblewrap executable still fails closed at planning time.
    pub const fn project() -> Self {
        if cfg!(target_os = "linux") {
            Self::WriteEditExec
        } else {
            Self::WriteEdit
        }
    }

    /// Whether this scope admits the given canonical descriptor. Availability
    /// is checked separately by the caller; this answers only the scope
    /// question, so it is meaningful even for an unavailable descriptor.
    ///
    /// `spawn` is admitted in BOTH scopes: the parent's scope caps the CHILD's
    /// mode through the spawn contract, not through advertisement. The
    /// descriptor is only present when the subagents gate is ON, so this adds
    /// no capability to a gated-off registry.
    pub fn admits(self, descriptor: &ToolDescriptor) -> bool {
        let spawn = descriptor.name == "spawn" && descriptor.effect == ToolEffect::SubAgent;
        if spawn {
            return true;
        }
        match self {
            EffectsScope::None => {
                (descriptor.name == "read"
                    || matches!(descriptor.name.as_str(), "glob" | "grep" | "list_dir"))
                    && descriptor.effect == ToolEffect::ReadOnly
            }
            EffectsScope::WriteEdit | EffectsScope::WriteEditExec => {
                ((matches!(descriptor.name.as_str(), "read" | "write" | "edit")
                    && matches!(
                        descriptor.effect,
                        ToolEffect::ReadOnly | ToolEffect::WorkspaceMutation
                    ))
                    || (matches!(descriptor.name.as_str(), "glob" | "grep" | "list_dir")
                        && descriptor.effect == ToolEffect::ReadOnly))
                    || (self == EffectsScope::WriteEditExec
                        && descriptor.name == "exec"
                        && descriptor.effect == ToolEffect::Process)
            }
        }
    }

    /// Name-only form of [`Self::admits`] for hosts that gate dispatch before
    /// a descriptor exists. `spawn` is deliberately not admitted here: it is
    /// gated by the subagent gate and served by the engine, never by the
    /// workspace tool host.
    pub fn admits_name(self, name: &str) -> bool {
        match self {
            EffectsScope::None => matches!(name, "read" | "glob" | "grep" | "list_dir"),
            EffectsScope::WriteEdit => matches!(
                name,
                "read" | "write" | "edit" | "glob" | "grep" | "list_dir"
            ),
            EffectsScope::WriteEditExec => matches!(
                name,
                "read" | "write" | "edit" | "glob" | "grep" | "list_dir" | "exec"
            ),
        }
    }

    /// Stable lowercase label for capability reports and diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            EffectsScope::None => "none",
            EffectsScope::WriteEdit => "write_edit",
            EffectsScope::WriteEditExec => "write_edit_exec",
        }
    }
}

impl From<bool> for EffectsScope {
    /// Legacy compatibility shim for the pre-scope `builtin_descriptors(bool)`
    /// call sites owned by already-merged lanes. BOTH boolean values map to
    /// [`EffectsScope::None`]; a boolean can never select or widen to
    /// [`EffectsScope::WriteEdit`]. Real scope selection goes through the
    /// `EffectsScope` variant directly at the trusted daemon boundary.
    fn from(_legacy_effectful_flag: bool) -> Self {
        EffectsScope::None
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub effect: ToolEffect,
    pub available: bool,
    pub approval_required: bool,
    pub reason: Option<String>,
}

impl ToolDescriptor {
    /// Provider advertisement and validation deliberately use the same value.
    /// Availability must still be checked by the host; this is not permission.
    pub fn provider_schema(&self) -> crate::provider::ToolSchema {
        crate::provider::ToolSchema {
            name: self.name.clone(),
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
        }
    }

    /// Validate only the canonical builtin schema subset below, not arbitrary
    /// JSON Schema. This is structural validation, not path/network authority.
    /// The host must call it on provider arguments before canonicalization.
    pub fn validate_arguments(&self, arguments: &Value) -> Result<(), String> {
        validate_schema(&self.input_schema, arguments)
    }

    pub fn validate_result(&self, result: &super::model::ToolResult) -> Result<(), String> {
        if result.name != self.name {
            return Err("result tool does not match descriptor".into());
        }
        validate_schema(
            &self.output_schema,
            &serde_json::to_value(result).map_err(|_| "result is not serializable")?,
        )
    }
}

/// Canonical replacement for the engine's local read schema. Engine adoption
/// is a separate integration step; this function does not enable any tool.
pub fn read_tool_schema() -> crate::provider::ToolSchema {
    builtin_descriptor("read")
        .expect("read is a builtin descriptor")
        .provider_schema()
}

pub fn validate_builtin_arguments(name: &str, arguments: &Value) -> Result<(), String> {
    builtin_descriptor(name)
        .ok_or_else(|| "tool is not registered".to_owned())?
        .validate_arguments(arguments)
}

/// Return the one canonical descriptor source for provider advertisement,
/// capability reporting, and boundary validation.
///
/// Availability is a pure function of the explicit [`EffectsScope`]: `read` is
/// always available, `write` and `edit` are available only in
/// [`EffectsScope::WriteEdit`], and every other family stays unavailable in
/// every scope. There is no configuration string or scope variant that widens
/// beyond that closed set.
pub fn builtin_descriptors(scope: impl Into<EffectsScope>) -> Vec<ToolDescriptor> {
    builtin_descriptors_with(scope, ToolGates::default())
}

/// Gated form of [`builtin_descriptors`]. The only difference is that the
/// model-facing `spawn` descriptor is appended when `gates.subagents` is ON;
/// with the gate OFF the returned catalog is exactly `builtin_descriptors`.
pub fn builtin_descriptors_with(
    scope: impl Into<EffectsScope>,
    gates: ToolGates,
) -> Vec<ToolDescriptor> {
    let scope = scope.into();
    let write_edit = matches!(scope, EffectsScope::WriteEdit | EffectsScope::WriteEditExec);
    let exec = scope == EffectsScope::WriteEditExec;
    let mut descriptors = vec![
        descriptor(
            "read",
            "Read numbered UTF-8 lines inside the workspace. Use offset and a small limit to inspect a region when long output is shortened.",
            object_schema(
                &["path"],
                json!({
                    "path": bounded_string(1, 4096, "Workspace-relative file path."),
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 8388608,
                        "description": "First line to return (1-based, default 1)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20000,
                        "description": "Maximum number of lines."
                    }
                }),
            ),
            tool_result_schema(),
            ToolEffect::ReadOnly,
            true,
            false,
            None,
        ),
        descriptor(
            "glob",
            "Find workspace files by glob pattern (`*`, `**`, `?`) without modifying anything.",
            object_schema(
                &["pattern"],
                json!({
                    "pattern": bounded_string(1, 1024, "Rooted-relative glob pattern; ** spans directories. Matched against the path relative to the search directory; a pattern without / also matches the basename at any depth. Absolute and .. patterns are refused; at most 64 components."),
                    "path": bounded_string(1, 4096, "Rooted-relative search directory; the workspace root when omitted."),
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum number of matches reported."
                    }
                }),
            ),
            tool_result_schema(),
            ToolEffect::ReadOnly,
            true,
            false,
            None,
        ),
        descriptor(
            "grep",
            "Search a regular expression across workspace text files without modifying anything.",
            object_schema(
                &["pattern"],
                json!({
                    "pattern": bounded_string(1, 1024, "Regular expression matched against each line."),
                    "path": bounded_string(1, 4096, "Rooted-relative search directory; the workspace root when omitted."),
                    "glob": bounded_string(1, 1024, "Optional include filter using glob syntax; matched against the path relative to the search directory, and a filter without / also matches the basename at any depth. Absolute and .. filters are refused; at most 64 components."),
                    "case_insensitive": {"type": "boolean"},
                    "max_matches": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum number of matching lines reported."
                    }
                }),
            ),
            tool_result_schema(),
            ToolEffect::ReadOnly,
            true,
            false,
            None,
        ),
        descriptor(
            "list_dir",
            "List one directory level inside the workspace without modifying anything.",
            object_schema(
                &[],
                json!({
                    "path": bounded_string(1, 4096, "Rooted-relative directory; the workspace root when omitted.")
                }),
            ),
            tool_result_schema(),
            ToolEffect::ReadOnly,
            true,
            false,
            None,
        ),
        descriptor(
            "edit",
            "Replace one exact, unique text span in a workspace file. Include surrounding text if old_str is ambiguous.",
            object_schema(
                &["path", "old_str", "new_str"],
                json!({
                    "path": bounded_string(1, 4096, "Workspace-relative file path."),
                    "old_str": bounded_string(1, 8 * 1024 * 1024, "Exact non-empty text to match once, including whitespace."),
                    "new_str": bounded_string(0, 8 * 1024 * 1024, "Replacement content.")
                }),
            ),
            tool_result_schema(),
            ToolEffect::WorkspaceMutation,
            write_edit,
            true,
            (!write_edit).then(|| GATE_INCOMPLETE.to_owned()),
        ),
        descriptor(
            "write",
            "Write content with an exact precondition inside a granted capability root.",
            object_schema(
                &["path", "content"],
                json!({
                    "path": bounded_string(1, 4096, "Workspace-relative file path."),
                    "content": bounded_string(0, 8 * 1024 * 1024, "Complete replacement content."),
                    "expected": bounded_string(0, 8 * 1024 * 1024, "Exact current content precondition.")
                }),
            ),
            tool_result_schema(),
            ToolEffect::WorkspaceMutation,
            write_edit,
            true,
            (!write_edit).then(|| GATE_INCOMPLETE.to_owned()),
        ),
        descriptor(
            "exec",
            "Run a supervised process under an explicit sandbox capability.",
            object_schema(
                &["cmd"],
                json!({
                    "cmd": bounded_string(1, 256 * 1024, "Shell command to supervise."),
                    "net": {"type": "boolean"},
                    "background": {"type": "boolean"},
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": 300000},
                    "cited_paths": {
                        "type": "array",
                        "items": bounded_string(1, 4096, "Workspace-relative path to observe."),
                        "maxItems": 32
                    }
                }),
            ),
            tool_result_schema(),
            ToolEffect::Process,
            exec,
            true,
            (!exec).then(|| "bounded exec is available only in project effects".into()),
        ),
        descriptor(
            "proc",
            "Inspect or stop a session-owned supervised process handle.",
            object_schema(
                &["handle", "op"],
                json!({
                    "handle": bounded_string(1, 256, "Session-owned process handle."),
                    "op": {"type": "string", "enum": ["status", "logs", "kill"]},
                    "max_chars": {"type": "integer", "minimum": 1, "maximum": 100000}
                }),
            ),
            tool_result_schema(),
            ToolEffect::Process,
            false,
            false,
            Some("process handle control is not enabled in the daemon runtime".into()),
        ),
        descriptor(
            "fetch",
            "Fetch public web content as untrusted observation data.",
            object_schema(
                &["url"],
                json!({
                    "url": bounded_string(1, 8192, "Absolute HTTP or HTTPS URL.")
                }),
            ),
            tool_result_schema(),
            ToolEffect::Network,
            false,
            false,
            Some("web tool is not implemented in this runtime".into()),
        ),
    ];
    if gates.subagents {
        descriptors.push(descriptor(
            "spawn",
            "Delegate one bounded objective to a child agent turn. The parent's effect scope caps the child: a read-only parent may request mode=ro only. For a short answer, specify its length in deliverable. Limit work with steps_cap.",
            object_schema(
                &["objective"],
                json!({
                    "objective": bounded_string(1, 8192, "What the child must accomplish."),
                    "task": bounded_string(1, 8192, "Legacy v1 alias for objective; objective wins when both are present."),
                    "deliverable": bounded_string(0, 4096, "What the child must return; defaults to the final report answering the task."),
                    "mode": {
                        "type": "string",
                        "enum": ["ro", "rw"],
                        "description": "ro = read-only child; rw = writing child (requires a writing parent)."
                    },
                    "constraints": {
                        "type": "array",
                        "items": bounded_string(1, 4096, "One constraint line."),
                        "maxItems": 64
                    },
                    "steps_cap": {"type": "integer", "minimum": 1, "maximum": 1000},
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": 300000}
                }),
            ),
            tool_result_schema(),
            ToolEffect::SubAgent,
            true,
            false,
            None,
        ));
    }
    descriptors
}

pub fn builtin_descriptor(name: &str) -> Option<ToolDescriptor> {
    builtin_descriptors(EffectsScope::None)
        .into_iter()
        .find(|descriptor| descriptor.name == name)
}

fn object_schema(required: &[&str], properties: Value) -> Value {
    json!({
        "type": "object",
        "required": required,
        "properties": properties,
        "additionalProperties": false
    })
}

fn bounded_string(min_length: usize, max_length: usize, description: &str) -> Value {
    json!({
        "type": "string",
        "minLength": min_length,
        "maxLength": max_length,
        "description": description
    })
}

/// One result contract for every builtin tool: the same closed status and
/// error vocabulary that the receipt/result protocol already enforces.
pub(crate) fn tool_result_schema() -> Value {
    json!({
        "type": "object",
        "required": ["protocol", "call_id", "tool", "status", "executed", "text", "meta"],
        "properties": {
            "protocol": {"const": "kepik.tool-result.v1"},
            "call_id": {"type": "string", "minLength": 1},
            "tool": {"type": "string", "minLength": 1},
            "status": {
                "type": "string",
                "enum": [
                    "succeeded", "benign_no_match", "failed", "denied", "rejected",
                    "uncertain", "running", "cached", "slate", "dry_run",
                    "inconclusive", "not_started", "aborted", "not_executed"
                ]
            },
            "executed": {"type": "boolean"},
            "text": {"type": "string"},
            "receipt_id": {"type": "string", "minLength": 1},
            "error_kind": {
                "type": "string",
                "enum": [
                    "arguments", "input", "permission", "approval", "constraint", "timeout",
                    "network", "environment", "protocol", "cancelled", "uncertain", "unknown"
                ]
            },
            "meta": {}
        },
        "additionalProperties": false
    })
}

fn validate_schema(schema: &Value, value: &Value) -> Result<(), String> {
    if let Some(constant) = schema.get("const") {
        if value != constant {
            return Err(format!("value must equal {constant}"));
        }
    }
    if let Some(variants) = schema.get("enum").and_then(Value::as_array) {
        if !variants.contains(value) {
            return Err(format!("value {value} is not an allowed enum variant"));
        }
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => {
            let object = value
                .as_object()
                .ok_or_else(|| "expected a JSON object".to_owned())?;
            let properties = schema
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for required in schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let required = required.as_str().unwrap_or_default();
                if !object.contains_key(required) {
                    return Err(format!("missing required argument '{required}'"));
                }
            }
            if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                for key in object.keys() {
                    if !properties.contains_key(key) {
                        return Err(format!("unknown argument '{key}'"));
                    }
                }
            }
            for (key, child) in object {
                if let Some(property_schema) = properties.get(key) {
                    validate_schema(property_schema, child)?;
                }
            }
            Ok(())
        }
        Some("array") => {
            let array = value
                .as_array()
                .ok_or_else(|| "expected a JSON array".to_owned())?;
            if let Some(maximum) = schema.get("maxItems").and_then(Value::as_u64) {
                if array.len() as u64 > maximum {
                    return Err(format!("array exceeds maxItems {maximum}"));
                }
            }
            if let Some(items) = schema.get("items") {
                for item in array {
                    validate_schema(items, item)?;
                }
            }
            Ok(())
        }
        Some("string") => {
            let text = value
                .as_str()
                .ok_or_else(|| "expected a string".to_owned())?;
            let length = text.chars().count() as u64;
            if let Some(minimum) = schema.get("minLength").and_then(Value::as_u64) {
                if length < minimum {
                    return Err(format!("string shorter than minLength {minimum}"));
                }
            }
            if let Some(maximum) = schema.get("maxLength").and_then(Value::as_u64) {
                if length > maximum {
                    return Err(format!("string exceeds maxLength {maximum}"));
                }
            }
            Ok(())
        }
        Some("integer") => {
            let number = value
                .as_u64()
                .ok_or_else(|| "expected a non-negative integer".to_owned())?;
            if let Some(minimum) = schema.get("minimum").and_then(Value::as_u64) {
                if number < minimum {
                    return Err(format!("integer below minimum {minimum}"));
                }
            }
            if let Some(maximum) = schema.get("maximum").and_then(Value::as_u64) {
                if number > maximum {
                    return Err(format!("integer exceeds maximum {maximum}"));
                }
            }
            Ok(())
        }
        Some("boolean") => value
            .is_boolean()
            .then_some(())
            .ok_or_else(|| "expected a boolean".to_owned()),
        Some(other) => Err(format!("unsupported canonical schema type '{other}'")),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
fn descriptor(
    name: &str,
    description: &str,
    input_schema: Value,
    output_schema: Value,
    effect: ToolEffect,
    available: bool,
    approval_required: bool,
    reason: Option<String>,
) -> ToolDescriptor {
    ToolDescriptor {
        name: name.into(),
        description: description.into(),
        input_schema,
        output_schema,
        effect,
        available,
        approval_required,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_scope_is_deterministic_and_quarantines_every_effect() {
        let first = builtin_descriptors(EffectsScope::None);
        let second = builtin_descriptors(EffectsScope::None);
        assert_eq!(first, second);
        // The legacy boolean call sites still compile and never widen scope.
        assert_eq!(first, builtin_descriptors(false));
        assert_eq!(first, builtin_descriptors(true));
        assert!(first.iter().all(|tool| {
            tool.effect == ToolEffect::ReadOnly || (!tool.available && tool.reason.is_some())
        }));
        assert!(first
            .iter()
            .any(|tool| tool.name == "read" && tool.available));
        // Slice 1.1: the read-only discovery family rides with `read` in the
        // default scope; it is available and carries no approval.
        assert_eq!(
            first
                .iter()
                .filter(|tool| matches!(tool.name.as_str(), "glob" | "grep" | "list_dir"))
                .map(|tool| (tool.name.as_str(), tool.available, tool.approval_required))
                .collect::<Vec<_>>(),
            [
                ("glob", true, false),
                ("grep", true, false),
                ("list_dir", true, false)
            ],
            "the discovery family must be available and approval-free in the default scope"
        );
    }

    #[test]
    fn spawn_descriptor_is_absent_by_default_and_exactly_one_when_gated_on() {
        let off = builtin_descriptors_with(EffectsScope::None, ToolGates::default());
        assert_eq!(off, builtin_descriptors(EffectsScope::None));
        assert!(off.iter().all(|descriptor| descriptor.name != "spawn"));

        let gates = ToolGates { subagents: true };
        for scope in [EffectsScope::None, EffectsScope::WriteEdit] {
            let descriptors = builtin_descriptors_with(scope, gates);
            let spawns: Vec<_> = descriptors
                .iter()
                .filter(|descriptor| descriptor.name == "spawn")
                .collect();
            assert_eq!(spawns.len(), 1, "scope {scope:?}");
            let spawn = spawns[0];
            assert!(spawn.available, "scope {scope:?}");
            assert_eq!(spawn.effect, ToolEffect::SubAgent, "scope {scope:?}");
            assert!(spawn.effect.is_effectful(), "spawn must be effectful");
            assert!(
                scope.admits(spawn),
                "spawn must be admitted in scope {scope:?}"
            );

            let required = spawn.input_schema["required"]
                .as_array()
                .expect("required array");
            assert!(
                required
                    .iter()
                    .any(|name| name == "objective" || name == "task"),
                "spawn must require objective (or task): {required:?}"
            );
            let modes = spawn.input_schema["properties"]["mode"]["enum"]
                .as_array()
                .expect("mode enum");
            assert!(modes.contains(&json!("ro")) && modes.contains(&json!("rw")));

            spawn
                .validate_arguments(&json!({"objective": "inspect the fixture", "mode": "ro"}))
                .expect("ro spawn arguments validate");
            spawn
                .validate_arguments(&json!({"objective": "write the fixture", "mode": "rw"}))
                .expect("rw spawn arguments validate");
            assert!(spawn
                .validate_arguments(&json!({"objective": "x", "mode": "escalate"}))
                .is_err());
            assert!(spawn.validate_arguments(&json!({"mode": "ro"})).is_err());
        }
    }

    #[test]
    fn write_edit_scope_enables_exactly_write_and_edit() {
        let descriptors = builtin_descriptors(EffectsScope::WriteEdit);
        let available: Vec<&str> = descriptors
            .iter()
            .filter(|tool| tool.available)
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(
            available,
            ["read", "glob", "grep", "list_dir", "edit", "write"]
        );
        // Process and network families stay unavailable in every scope.
        for name in ["exec", "proc", "fetch"] {
            let descriptor = builtin_descriptor(name).expect("registered");
            assert!(!descriptor.available, "{name} became available");
            assert!(
                descriptor.reason.is_some(),
                "{name} lacks a quarantine reason"
            );
        }
    }
}
