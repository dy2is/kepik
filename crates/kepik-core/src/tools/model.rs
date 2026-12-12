use crate::provider::ToolCall;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const TOOL_INTENT_PROTOCOL: &str = "kepik.tool-intent.v1";
pub const TOOL_RESULT_PROTOCOL: &str = "kepik.tool-result.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Succeeded,
    #[serde(rename = "benign_no_match")]
    BenignNoMatch,
    Failed,
    Denied,
    Rejected,
    Uncertain,
    Running,
    Cached,
    Slate,
    DryRun,
    Inconclusive,
    NotStarted,
    Aborted,
    #[serde(rename = "not_executed")]
    NotExecuted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolErrorKind {
    Arguments,
    Input,
    Permission,
    Approval,
    Constraint,
    Timeout,
    Network,
    Environment,
    Protocol,
    Cancelled,
    Uncertain,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallEnvelope {
    pub protocol: String,
    pub call_id: String,
    pub session_id: String,
    pub tool: String,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_start_event: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_call_id: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ToolCallEnvelope {
    pub fn from_provider(call: &ToolCall, session_id: impl Into<String>) -> Self {
        Self {
            protocol: "kepik.tool.v1".into(),
            call_id: call.id.clone(),
            session_id: session_id.into(),
            tool: call.name.clone(),
            arguments: call.arguments.clone(),
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: Map::new(),
        }
    }

    pub fn canonical_arguments(&self) -> Value {
        canonicalize(&self.arguments, true)
    }

    pub fn fingerprint(&self) -> String {
        tool_fingerprint(&self.tool, &self.canonical_arguments())
    }

    /// Freeze the provider envelope into the stable, canonical intent recorded
    /// at the tool boundary. Transport-only extension fields are deliberately
    /// excluded; durable correlation uses the canonical fingerprint instead.
    pub fn intent(&self) -> ToolIntent {
        ToolIntent {
            protocol: TOOL_INTENT_PROTOCOL.into(),
            call_id: self.call_id.clone(),
            session_id: self.session_id.clone(),
            tool: self.tool.clone(),
            arguments: self.canonical_arguments(),
            fingerprint: self.fingerprint(),
            turn_start_event: self.turn_start_event,
            deadline_ms: self.deadline_ms,
            parent_call_id: self.parent_call_id.clone(),
        }
    }
}

/// Canonical durable identity for one requested tool operation.
///
/// Unlike `ToolCallEnvelope`, this type is closed-world: an intent is a stable
/// receipt contract rather than an extensible provider transport envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolIntent {
    pub protocol: String,
    pub call_id: String,
    pub session_id: String,
    pub tool: String,
    pub arguments: Value,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_start_event: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_call_id: Option<String>,
}

impl ToolIntent {
    pub fn has_valid_fingerprint(&self) -> bool {
        self.protocol == TOOL_INTENT_PROTOCOL
            && self.arguments == canonicalize(&self.arguments, true)
            && self.fingerprint == tool_fingerprint(&self.tool, &self.arguments)
    }

    pub fn result(
        &self,
        status: ToolStatus,
        executed: bool,
        text: impl Into<String>,
    ) -> ToolResult {
        ToolResult {
            protocol: TOOL_RESULT_PROTOCOL.into(),
            call_id: self.call_id.clone(),
            name: self.tool.clone(),
            status,
            executed,
            text: text.into(),
            receipt_id: None,
            error_kind: None,
            meta: serde_json::json!({}),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub protocol: String,
    pub call_id: String,
    #[serde(rename = "tool")]
    pub name: String,
    pub status: ToolStatus,
    pub executed: bool,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ToolErrorKind>,
    #[serde(default)]
    pub meta: Value,
}

impl ToolResult {
    pub fn new(call: &ToolCallEnvelope, status: ToolStatus, executed: bool, text: String) -> Self {
        Self {
            protocol: TOOL_RESULT_PROTOCOL.into(),
            call_id: call.call_id.clone(),
            name: call.tool.clone(),
            status,
            executed,
            text,
            receipt_id: None,
            error_kind: None,
            meta: serde_json::json!({}),
        }
    }

    pub fn rejected(
        call: &ToolCallEnvelope,
        kind: ToolErrorKind,
        reason: impl Into<String>,
    ) -> Self {
        let mut result = Self::new(call, ToolStatus::Rejected, false, reason.into());
        result.error_kind = Some(kind);
        result
    }

    pub fn failed(call: &ToolCallEnvelope, kind: ToolErrorKind, error: impl Into<String>) -> Self {
        let mut result = Self::new(call, ToolStatus::Failed, true, error.into());
        result.error_kind = Some(kind);
        result
    }
}

/// The stable identity of one intent: `tool` plus canonical arguments.
///
/// Exposed so an engine-side detector (A-03 no-progress) can compare a
/// provider's requested call against earlier ones without constructing an
/// envelope or parsing the arguments twice.
pub(crate) fn canonical_intent_fingerprint(tool: &str, arguments: &Value) -> String {
    tool_fingerprint(tool, arguments)
}

fn tool_fingerprint(tool: &str, canonical_arguments: &Value) -> String {
    let canonical = serde_json::to_vec(&canonicalize(
        &serde_json::json!({
            "tool": tool,
            "arguments": canonical_arguments,
        }),
        false,
    ))
    .expect("canonical tool arguments are serializable");
    let mut digest = Sha256::new();
    digest.update(canonical);
    format!("sha256:{:x}", digest.finalize())
}

fn canonicalize(value: &Value, strip_internal: bool) -> Value {
    match value {
        Value::Object(object) => {
            let mut sorted = Map::new();
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            for key in keys {
                if strip_internal && (key.starts_with("_kepik_") || key.starts_with("_cu_")) {
                    continue;
                }
                sorted.insert(
                    key.clone(),
                    canonicalize(
                        object.get(key).expect("key came from object"),
                        strip_internal,
                    ),
                );
            }
            Value::Object(sorted)
        }
        Value::Array(array) => Value::Array(
            array
                .iter()
                .map(|item| canonicalize(item, strip_internal))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(arguments: Value) -> ToolCallEnvelope {
        ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: "call-1".into(),
            session_id: "session-1".into(),
            tool: "edit".into(),
            arguments,
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: Map::new(),
        }
    }

    #[test]
    fn fingerprints_sort_keys_and_ignore_internal_repeat_fields() {
        let first = call(serde_json::json!({
            "new_str": "x",
            "path": "a.txt",
            "_kepik_repeat_reason": "first"
        }));
        let second = call(serde_json::json!({
            "path": "a.txt",
            "_kepik_repeat_reason": "second",
            "new_str": "x"
        }));
        assert_eq!(first.fingerprint(), second.fingerprint());
        assert_eq!(first.intent(), second.intent());
    }

    #[test]
    fn intent_round_trip_is_closed_and_maps_to_result() {
        let intent = call(serde_json::json!({"path": "a.txt"})).intent();
        assert!(intent.has_valid_fingerprint());
        let encoded = serde_json::to_value(&intent).unwrap();
        assert_eq!(
            serde_json::from_value::<ToolIntent>(encoded).unwrap(),
            intent
        );

        let result = intent.result(ToolStatus::Succeeded, true, "ok");
        assert_eq!(result.protocol, TOOL_RESULT_PROTOCOL);
        assert_eq!(result.call_id, intent.call_id);
        assert_eq!(result.name, intent.tool);
    }

    #[test]
    fn result_serializes_canonical_tool_name_and_execution_fact() {
        let call = call(serde_json::json!({"path": "a.txt"}));
        let result = ToolResult::rejected(&call, ToolErrorKind::Permission, "refused");
        let value = serde_json::to_value(result).unwrap();
        assert_eq!(value["tool"], "edit");
        assert_eq!(value["executed"], false);
        assert_eq!(value["status"], "rejected");
    }
}
