//! Canonical wire types shared by the daemon and terminal clients.
//!
//! These types intentionally preserve opaque IDs and unknown event payloads.
//! The protocol is an open-world boundary: a newer daemon may add fields or
//! event names without making an older client discard the rest of the frame.

use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

// Wire-contract identifiers are generated from the single contract source
// (`release/versions.conf`) by build.rs. They are independent of the package
// version, and the same source feeds the generated `kepik.version/1` manifest.
mod contract {
    include!(concat!(env!("OUT_DIR"), "/contract.rs"));
}

pub mod command;
mod reply_parts;
pub use reply_parts::{ReplyParts, MAX_REPLY_BYTES, REPLY_PART_BYTES};
pub mod search;
mod subagent_name;
pub mod subagents;

/// The one prefix that registers every quality journal kind. The journal,
/// the trace contract, and the context digest all recognise the whole family
/// by this prefix, so a new `quality_*` kind can never leak into the model
/// context or a lifecycle comparison.
pub const QUALITY_KIND_PREFIX: &str = "quality_";

/// The same wait must read the same way live and after reconnecting.
pub fn provider_retry_class(class: &str, status: Option<u16>) -> &'static str {
    match (class, status) {
        ("stall" | "timeout", _) | ("server", Some(504 | 524)) => "timeout",
        ("transport", _) => "transport",
        ("rate_limit", _) => "rate_limit",
        _ => "server",
    }
}

/// A fixed account destination. Error messages never supply navigation URLs.
pub const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/settings/usage";
pub const CHATGPT_USAGE_LIMIT: &str = "subscription_sharing_usage_limit_exceeded";

/// Display text for a turn ending with reason `budget`. Older daemons omit
/// the axis. Unknown values must never be shown as an exhausted step count.
pub fn turn_limit_label(axis: Option<&str>) -> &'static str {
    match axis {
        Some("steps") => "Step limit reached",
        Some("requests") => "Model request limit reached",
        Some("wall_time") => "Turn time limit reached",
        Some("tokens") => "Token limit reached",
        Some("progress") => "Paused after repeated steps without new evidence",
        _ => "Turn limit reached",
    }
}

/// Account or spending limits reported by a provider. Match only a structured
/// code, never free-form error text or a temporary rate limit.
pub fn is_provider_usage_limit(code: &str) -> bool {
    matches!(
        code,
        "api_key_spend_limit_exceeded"
            | "credit_balance_exhausted"
            | "openrouter_credits"
            | "insufficient_quota"
            | "organization_spend_limit_exceeded"
            | "organization_usage_limit_exceeded"
            | "project_spend_limit_exceeded"
            | CHATGPT_USAGE_LIMIT
            | "usage_limit_reached"
    )
}

pub use contract::{
    NATIVE_JOURNAL_ROLE, PROTOCOL, PROVIDER_ARTIFACT_SCHEMA_VERSION, QUEUE_FEATURE, SCHEMA_VERSION,
    STORAGE_CONTRACT,
};
pub use subagent_name::subagent_name;
pub use subagents::{
    find_lease_conflicts, normalize_lease_prefix, normalized_prefix_covers,
    normalized_prefixes_overlap, EvidenceKind, EvidenceRef, LineRange, ReportConfidence,
    SteeringSeam, SubagentProgressEvent, SubagentReportEnvelope, SubagentReportSections,
    SubagentSpawnEvent, SubagentSteerAction, SubagentSteerEvent, SwarmBudget, SwarmBudgetError,
    TerritoryAccessMode, TerritoryLease, DEFAULT_SWARM_STEP_CAP, DEFAULT_SWARM_TOKEN_CAP,
    EVENT_SUBAGENT_PROGRESS, EVENT_SUBAGENT_REPORT, EVENT_SUBAGENT_SPAWN, EVENT_SUBAGENT_STEER,
    MAX_SWARM_CHILDREN, MAX_SWARM_DEPTH, SUBAGENT_VNEXT_SCHEMA_VERSION,
};

pub type OpaqueId = Value;

#[derive(Debug, Clone, PartialEq)]
pub struct RpcRequest {
    pub req_id: Option<OpaqueId>,
    pub id: Option<OpaqueId>,
    pub method: String,
    pub params: Value,
    pub extra: Map<String, Value>,
}

impl RpcRequest {
    pub fn new(id: impl Into<OpaqueId>, method: impl Into<String>, params: Value) -> Self {
        Self {
            req_id: Some(id.into()),
            id: None,
            method: method.into(),
            params,
            extra: Map::new(),
        }
    }

    pub fn correlation_id(&self) -> Option<&OpaqueId> {
        non_null(self.req_id.as_ref()).or_else(|| non_null(self.id.as_ref()))
    }
}

impl Serialize for RpcRequest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut object = self.extra.clone();
        if let Some(req_id) = &self.req_id {
            object.insert("req_id".into(), req_id.clone());
        }
        if let Some(id) = &self.id {
            object.insert("id".into(), id.clone());
        }
        object.insert("method".into(), Value::String(self.method.clone()));
        match &self.params {
            Value::Object(params) => {
                for (key, value) in params {
                    object.insert(key.clone(), value.clone());
                }
            }
            params => {
                object.insert("params".into(), params.clone());
            }
        }
        Value::Object(object).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RpcRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let Value::Object(mut object) = Value::deserialize(deserializer)? else {
            return Err(D::Error::custom("RPC request must be a JSON object"));
        };
        let req_id = object.shift_remove("req_id");
        let id = object.shift_remove("id");
        let method = object
            .shift_remove("method")
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or_else(|| D::Error::custom("RPC request has no method"))?;
        let explicit_params = object.shift_remove("params");
        let mut params = match explicit_params {
            Some(Value::Object(params)) => params,
            Some(value) => Map::from_iter([(String::from("value"), value)]),
            None => Map::new(),
        };
        // Native requests flatten their arguments at the top level, while
        // older/alternate clients may send an explicit `params` object. When
        // both shapes are present, the explicit object is authoritative: a
        // transport-level convenience field must not silently overwrite a
        // value the caller placed inside `params`.
        for (key, value) in object {
            params.entry(key).or_insert(value);
        }
        Ok(Self {
            req_id,
            id,
            method,
            params: Value::Object(params),
            extra: Map::new(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub req_id: Option<OpaqueId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<OpaqueId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl RpcResponse {
    /// Decode an already parsed envelope without walking the result a second
    /// time. Attach can contain the entire history. Null and absent results
    /// have the same meaning as in the derived Option deserializer.
    pub fn from_value(mut value: Value) -> serde_json::Result<Self> {
        let result = value
            .as_object_mut()
            .and_then(|object| object.shift_remove("result"));
        let mut response: Self = serde_json::from_value(value)?;
        response.result = result.filter(|value| !value.is_null());
        Ok(response)
    }

    pub fn ok(request: &RpcRequest, result: Value) -> Self {
        Self {
            req_id: non_null(request.req_id.as_ref())
                .cloned()
                .or_else(|| non_null(request.id.as_ref()).cloned()),
            id: non_null(request.id.as_ref())
                .cloned()
                .or_else(|| non_null(request.req_id.as_ref()).cloned()),
            result: Some(result),
            error: None,
            extra: Map::new(),
        }
    }

    pub fn failure(
        request: &RpcRequest,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            req_id: non_null(request.req_id.as_ref())
                .cloned()
                .or_else(|| non_null(request.id.as_ref()).cloned()),
            id: non_null(request.id.as_ref())
                .cloned()
                .or_else(|| non_null(request.req_id.as_ref()).cloned()),
            result: None,
            error: Some(RpcError {
                code: code.into(),
                message: message.into(),
                data: None,
            }),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ServerFrame {
    Response { response: RpcResponse },
    Event { event: WireEvent },
    Error { event: WireEvent },
}

impl ServerFrame {
    pub fn response(response: RpcResponse) -> Self {
        Self::Response { response }
    }
}

impl Serialize for ServerFrame {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Response { response } => response.serialize(serializer),
            Self::Event { event } | Self::Error { event } => event.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ServerFrame {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let Value::Object(mut object) = Value::deserialize(deserializer)? else {
            return Err(D::Error::custom("server frame must be a JSON object"));
        };
        if let Some(frame_type) = object
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned)
        {
            if matches!(frame_type.as_str(), "event" | "error") {
                if let Some(event) = object.shift_remove("event") {
                    let event = WireEvent::try_from(event).map_err(D::Error::custom)?;
                    return Ok(if frame_type == "error" {
                        Self::Error { event }
                    } else {
                        Self::Event { event }
                    });
                }
            }
            object.shift_remove("type");
        }
        // The maintained Python daemon uses a flat error envelope for RPC
        // refusals.  Its correlation fields make it a response rather than a
        // streamed `error` event; normalize it to the typed RPC shape here so
        // clients retain the human message and can handle it like any other
        // response error.
        let is_correlated_python_error = object.get("event").and_then(Value::as_str)
            == Some("error")
            && (non_null(object.get("req_id")).is_some() || non_null(object.get("id")).is_some())
            && object.get("error").and_then(Value::as_str).is_some();
        if is_correlated_python_error {
            let message = object
                .shift_remove("error")
                .and_then(|value| value.as_str().map(str::to_owned))
                .expect("correlated Python error was checked above");
            object.shift_remove("event");
            object.insert(
                "error".into(),
                serde_json::json!({
                    "code": "python_daemon_error",
                    "message": message,
                }),
            );
            return Ok(Self::Response {
                response: RpcResponse::from_value(Value::Object(object))
                    .map_err(D::Error::custom)?,
            });
        }
        if object.get("event").and_then(Value::as_str).is_some() {
            return Ok(Self::Event {
                event: WireEvent::try_from(Value::Object(object)).map_err(D::Error::custom)?,
            });
        }
        Ok(Self::Response {
            response: RpcResponse::from_value(Value::Object(object)).map_err(D::Error::custom)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WireEvent {
    pub session_id: String,
    pub server_event_id: Option<String>,
    pub journal_n: Option<u64>,
    pub event_n: Option<u64>,
    pub turn_id: Option<String>,
    pub event: String,
    pub payload: Value,
    pub wire_revision: Option<u64>,
    pub origin_session: Option<String>,
    pub handle: Option<String>,
    pub extra: Map<String, Value>,
}

impl Serialize for WireEvent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.flat_object(self.extra.clone(), |object| {
            if let Value::Object(payload) = &self.payload {
                for (key, value) in payload {
                    object.insert(key.clone(), value.clone());
                }
            } else {
                object.insert("payload".into(), self.payload.clone());
            }
        })
        .serialize(serializer)
    }
}

impl WireEvent {
    /// Move potentially large replay bodies directly into the attachment
    /// response. Use exactly the same order and precedence as live events.
    pub fn into_value(mut self) -> Value {
        let payload = self.payload.take();
        let extra = std::mem::take(&mut self.extra);
        self.flat_object(extra, |object| match payload {
            Value::Object(fields) => object.extend(fields),
            other => {
                object.insert("payload".into(), other);
            }
        })
    }

    fn flat_object(
        &self,
        mut object: Map<String, Value>,
        add_payload: impl FnOnce(&mut Map<String, Value>),
    ) -> Value {
        object.insert("session".into(), Value::String(self.session_id.clone()));
        object.insert("event".into(), Value::String(self.event.clone()));
        add_payload(&mut object);
        if let Some(id) = &self.server_event_id {
            object.insert("event_id".into(), Value::String(id.clone()));
        }
        if let Some(n) = self.journal_n {
            object.insert("journal_n".into(), Value::from(n));
        }
        if let Some(n) = self.event_n {
            object.insert("event_n".into(), Value::from(n));
        }
        if let Some(turn_id) = &self.turn_id {
            object.insert("turn_id".into(), Value::String(turn_id.clone()));
        }
        if let Some(revision) = self.wire_revision {
            object.insert("wire_revision".into(), Value::from(revision));
        }
        if let Some(origin) = &self.origin_session {
            object.insert("origin_session".into(), Value::String(origin.clone()));
        }
        if let Some(handle) = &self.handle {
            object.insert("handle".into(), Value::String(handle.clone()));
        }
        Value::Object(object)
    }
}

impl<'de> Deserialize<'de> for WireEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Self::try_from(Value::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

impl TryFrom<Value> for WireEvent {
    type Error = &'static str;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        let Value::Object(mut object) = value else {
            return Err("wire event must be a JSON object");
        };
        let session_id = object
            .shift_remove("session")
            .or_else(|| object.shift_remove("session_id"))
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        let event = object
            .shift_remove("event")
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or("wire event has no event")?;
        let server_event_id = object
            .shift_remove("event_id")
            .or_else(|| object.shift_remove("server_event_id"))
            .and_then(|value| value.as_str().map(str::to_owned));
        let journal_n = take_u64(&mut object, "journal_n");
        let event_n = take_u64(&mut object, "event_n");
        let explicit_payload = object.shift_remove("payload");
        let has_explicit_payload = explicit_payload.is_some();
        // Flat events use `turn_id` both as typed metadata and as a payload
        // field. Leave it in the flat object to preserve its original order;
        // explicit-payload events keep the metadata field separate.
        let turn_id = if has_explicit_payload {
            object
                .shift_remove("turn_id")
                .and_then(|value| value.as_str().map(str::to_owned))
        } else {
            object
                .get("turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let wire_revision = take_u64(&mut object, "wire_revision");
        let origin_session = object
            .shift_remove("origin_session")
            .and_then(|value| value.as_str().map(str::to_owned));
        let handle = object
            .shift_remove("handle")
            .and_then(|value| value.as_str().map(str::to_owned));
        let (payload, extra) = match explicit_payload {
            Some(payload) => (payload, object),
            None => (Value::Object(object), Map::new()),
        };
        Ok(Self {
            session_id,
            server_event_id,
            journal_n,
            event_n,
            turn_id,
            event,
            payload,
            wire_revision,
            origin_session,
            handle,
            extra,
        })
    }
}

impl WireEvent {
    fn call_identity(&self, kind: &str) -> Option<String> {
        self.payload
            .get("call_id")
            .and_then(Value::as_str)
            .map(|call_id| format!("{kind}:{call_id}"))
    }

    pub fn new(
        session_id: impl Into<String>,
        journal_n: u64,
        event: impl Into<String>,
        payload: Value,
    ) -> Self {
        let session_id = session_id.into();
        Self {
            server_event_id: Some(format!("e_journal_{}_{}", session_id, journal_n)),
            session_id,
            journal_n: Some(journal_n),
            event_n: Some(journal_n),
            turn_id: payload
                .get("turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            event: event.into(),
            payload,
            wire_revision: Some(1),
            origin_session: None,
            handle: None,
            extra: Map::new(),
        }
    }

    pub fn live(
        session_id: impl Into<String>,
        event_n: u64,
        event: impl Into<String>,
        payload: Value,
    ) -> Self {
        let session_id = session_id.into();
        Self {
            server_event_id: Some(format!("e_{session_id}_{event_n}")),
            session_id,
            journal_n: None,
            event_n: Some(event_n),
            turn_id: payload
                .get("turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            event: event.into(),
            payload,
            wire_revision: Some(1),
            origin_session: None,
            handle: None,
            extra: Map::new(),
        }
    }

    pub fn identity_key(&self) -> String {
        if matches!(
            self.event.as_str(),
            "approve_request" | "ask_request" | "approve_response" | "ask_response"
        ) {
            if let Some(gate_id) = self
                .payload
                .get("gate_id")
                .or_else(|| self.payload.get("approval_id"))
                .or_else(|| self.payload.get("ask_id"))
                .and_then(Value::as_str)
            {
                let mut payload = self.payload.clone();
                if let Value::Object(fields) = &mut payload {
                    // `replayed` is added by the replay transport, not part of
                    // the gate's content or a correction to its state.
                    fields.remove("replayed");
                }
                return format!(
                    "gate:{}:{}:{}:{}",
                    self.session_id,
                    self.event,
                    gate_id,
                    canonical_json(&payload)
                );
            }
        }
        let turn_id = self
            .turn_id
            .as_deref()
            .or_else(|| self.payload.get("turn_id").and_then(Value::as_str));
        if matches!(self.event.as_str(), "assistant" | "assistant_committed") {
            let mut payload = self.payload.clone();
            if let Value::Object(fields) = &mut payload {
                fields.remove("replayed");
            }
            return format!(
                "session:{}:turn:{}:assistant:{}",
                self.session_id,
                turn_id.unwrap_or_default(),
                canonical_json(&payload)
            );
        }
        if matches!(self.event.as_str(), "user" | "user_accepted") {
            if let Some(id) = &self.server_event_id {
                return format!("event:{id}");
            }
            if let Some(sequence) = self.journal_n.or(self.event_n) {
                let mut payload = self.payload.clone();
                if let Value::Object(fields) = &mut payload {
                    fields.remove("replayed");
                }
                return format!(
                    "session:{}:user:{}:{}",
                    self.session_id,
                    sequence,
                    canonical_json(&payload)
                );
            }
        }
        if let Some(turn_id) = turn_id {
            let semantic = match self.event.as_str() {
                "turn_start" => Some("turn_start".into()),
                "user" | "user_accepted" => Some("user".into()),
                "turn_end" => Some("turn_end".into()),
                "action" | "tool" => self.call_identity("action"),
                "tool_result" | "result" => self.call_identity("tool_result"),
                _ => None,
            };
            if let Some(semantic) = semantic {
                return format!("session:{}:turn:{turn_id}:{semantic}", self.session_id);
            }
        }
        if let Some(id) = &self.server_event_id {
            return format!("event:{id}");
        }
        format!(
            "provisional:{}:{}:{}:{}",
            self.session_id,
            self.journal_n.or(self.event_n).unwrap_or_default(),
            self.event,
            canonical_json(&self.payload)
        )
    }
}

fn canonical_json(value: &Value) -> String {
    fn canonicalize(value: &Value) -> Value {
        match value {
            Value::Object(object) => {
                let mut keys = object.keys().collect::<Vec<_>>();
                keys.sort_unstable();
                Value::Object(
                    keys.into_iter()
                        .map(|key| (key.clone(), canonicalize(&object[key])))
                        .collect(),
                )
            }
            Value::Array(values) => Value::Array(values.iter().map(canonicalize).collect()),
            value => value.clone(),
        }
    }

    serde_json::to_string(&canonicalize(value)).unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonVersion {
    pub protocol: String,
    pub schema_version: u16,
    pub running_version: String,
    pub repo_version: String,
    pub features: Vec<String>,
    pub stale: bool,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    pub cwd: String,
    pub title: String,
    pub model: String,
    pub owner: Option<String>,
    pub view_only: bool,
    pub running: bool,
    pub last_event_n: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session: SessionSummary,
    #[serde(default)]
    pub recovery_required: bool,
    pub replay: Vec<WireEvent>,
    #[serde(default)]
    pub live_tail: Vec<WireEvent>,
    pub queue: Vec<Value>,
    pub pending_gates: Vec<Value>,
    #[serde(default)]
    pub attached_clients: usize,
    pub attach_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<Value>,
    /// F6a4 — the provider attempt that is current at attach time, derived from
    /// the SAME durable prefix as `replay`: `request_id`, `turn_id`, `model`,
    /// plus the reported input and the frozen window when that attempt
    /// completed with a report. A client that reconnects with a cursor above
    /// the request row still learns which attempt is current instead of
    /// showing whatever its stale projection held. Older daemons omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateKind {
    Approval,
    Ask,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingGate {
    pub gate_id: String,
    pub session_id: String,
    #[serde(rename = "gate_kind")]
    pub kind: GateKind,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub multiple: bool,
}

/// Bounded inline raw data is only a convenience for small, already-approved
/// payloads.  Larger or sensitive provider bytes must use `ProtectedRef`.
pub const MAX_PROVIDER_ARTIFACT_RAW_BYTES: usize = 64 * 1024;

/// A provider artifact's stable identity.  Provider and route names remain
/// strings so that a newer adapter can be read without an older client
/// guessing a new enum variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderArtifactIdentity {
    pub artifact_id: String,
    pub provider: String,
    pub route: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

/// The binding facts that must remain stable for exact continuation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderArtifactBinding {
    pub prefix_digest: String,
    pub model_family: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_schema_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_ordinal: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mismatch: Option<ProviderArtifactBindingMismatch>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

/// A recorded mismatch is data, not an inferred success or an automatic
/// rebinding decision.  `field` identifies the binding component whose digest
/// or value was compared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderArtifactBindingMismatch {
    pub field: String,
    pub expected_digest: String,
    pub observed_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderArtifactLifecycle {
    Observed,
    Committed,
    Error,
    Cancelled,
    NotRetained,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderArtifactReplayDisposition {
    Exact,
    BestEffort,
    Never,
}

/// The storage contract for opaque provider bytes.  `BoundedRaw` is explicit
/// about exposing inline data and is size-checked during deserialization;
/// `ProtectedRef` keeps the bytes outside ordinary journal/UI projections.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "storage", rename_all = "snake_case")]
pub enum ProviderArtifactRaw {
    ProtectedRef {
        reference: String,
        digest: String,
        byte_len: u64,
        #[serde(flatten)]
        extra: std::collections::BTreeMap<String, Value>,
    },
    #[serde(rename = "bounded_raw")]
    BoundedRaw {
        encoding: ProviderArtifactRawEncoding,
        #[serde(
            deserialize_with = "deserialize_bounded_artifact_raw",
            serialize_with = "serialize_bounded_artifact_raw"
        )]
        data: String,
        byte_len: u64,
        digest: String,
        #[serde(flatten)]
        extra: std::collections::BTreeMap<String, Value>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderArtifactRawEncoding {
    Utf8,
    Base64,
}

fn serialize_bounded_artifact_raw<S>(data: &String, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    data.serialize(serializer)
}

fn deserialize_bounded_artifact_raw<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let data = String::deserialize(deserializer)?;
    if data.len() > MAX_PROVIDER_ARTIFACT_RAW_BYTES {
        return Err(D::Error::custom(format!(
            "inline provider artifact raw data exceeds {} bytes",
            MAX_PROVIDER_ARTIFACT_RAW_BYTES
        )));
    }
    Ok(data)
}

/// The first `omitted` images of an image-only submission were left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct InputImageOmission {
    pub omitted: u64,
    pub total: u64,
}

impl InputImageOmission {
    pub fn new(omitted: u64, total: u64) -> Option<Self> {
        (omitted > 0 && omitted <= total).then_some(Self { omitted, total })
    }

    pub fn parse(value: &Value) -> Option<Self> {
        Self::new(
            value.get("omitted")?.as_u64()?,
            value.get("total")?.as_u64()?,
        )
    }
}

/// Provider-reported usage of one completed request. `input_tokens` is the
/// full prompt count on inclusive routes (OpenAI and Gemini). On Anthropic
/// it is the uncached count; the two disjoint cache counters are additive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub input_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
}

impl ContextUsage {
    pub fn total_input_tokens(&self) -> u128 {
        u128::from(self.input_tokens)
            + u128::from(self.cache_read_input_tokens.unwrap_or(0))
            + u128::from(self.cache_creation_input_tokens.unwrap_or(0))
    }
}

/// Fixed, normalized usage dimensions.  Provider-specific dimensions remain
/// in `extra`; an unbounded dimension map would make accounting and replay
/// ambiguous.  Missing dimensions are represented as `None`, never fabricated
/// as zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderFinishStatus {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reason: Option<String>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderIncompleteStatus {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderErrorStatus {
    pub class: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCancellationStatus {
    pub reason: String,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

/// Terminal stream outcome is intentionally separate from artifact lifecycle:
/// an artifact may be observed while the enclosing response is incomplete,
/// and a `not_retained` artifact may accompany a recorded error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderTerminalStatus {
    Completed {
        finish: ProviderFinishStatus,
        #[serde(flatten)]
        extra: std::collections::BTreeMap<String, Value>,
    },
    Incomplete {
        incomplete: ProviderIncompleteStatus,
        #[serde(flatten)]
        extra: std::collections::BTreeMap<String, Value>,
    },
    Error {
        error: ProviderErrorStatus,
        #[serde(flatten)]
        extra: std::collections::BTreeMap<String, Value>,
    },
    Cancelled {
        cancellation: ProviderCancellationStatus,
        #[serde(flatten)]
        extra: std::collections::BTreeMap<String, Value>,
    },
}

/// Versioned schema-only provider artifact envelope.  This type records
/// retention and replay facts without granting ordinary consumers access to
/// protected bytes or claiming that an artifact can be safely rebound.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderArtifact {
    pub schema_version: u16,
    pub identity: ProviderArtifactIdentity,
    pub lifecycle: ProviderArtifactLifecycle,
    pub replay: ProviderArtifactReplayDisposition,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<ProviderArtifactBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<ProviderArtifactRaw>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<NormalizedUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<ProviderTerminalStatus>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

fn non_null(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn take_u64(object: &mut Map<String, Value>, key: &str) -> Option<u64> {
    object.shift_remove(key).and_then(|value| value.as_u64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_image_omission_requires_a_positive_bounded_prefix() {
        use serde_json::json;
        for (omitted, total) in [(1, 1), (2, 4)] {
            let counts = InputImageOmission::new(omitted, total).unwrap();
            let value = json!({"omitted":omitted, "total":total});
            assert_eq!(json!(counts), value);
            assert_eq!(InputImageOmission::parse(&value), Some(counts));
        }
        for invalid in [
            Value::Null,
            json!({"omitted":1}),
            json!({"omitted":0,"total":4}),
            json!({"omitted":5,"total":4}),
            json!({"omitted":"2","total":4}),
            json!({"omitted":2,"total":4.0}),
            json!({"omitted":-1,"total":4}),
        ] {
            assert_eq!(InputImageOmission::parse(&invalid), None);
        }
    }

    #[test]
    fn provider_artifact_json_is_deterministic_and_unknown_fields_round_trip() {
        let artifact = ProviderArtifact {
            schema_version: PROVIDER_ARTIFACT_SCHEMA_VERSION,
            identity: ProviderArtifactIdentity {
                artifact_id: "artifact-1".into(),
                provider: "openai".into(),
                route: "responses".into(),
                model: "model-x".into(),
                request_id: Some("req-1".into()),
                response_id: Some("resp-1".into()),
                extra: std::collections::BTreeMap::from([(
                    "future_identity".into(),
                    serde_json::json!({"b": 2, "a": 1}),
                )]),
            },
            lifecycle: ProviderArtifactLifecycle::Committed,
            replay: ProviderArtifactReplayDisposition::Exact,
            digest: "sha256:abc".into(),
            binding: Some(ProviderArtifactBinding {
                prefix_digest: "sha256:prefix".into(),
                model_family: "family-x".into(),
                tool_schema_digest: Some("sha256:tools".into()),
                call_id: Some("call-1".into()),
                block_ordinal: Some(2),
                binding_digest: Some("sha256:binding".into()),
                mismatch: None,
                extra: std::collections::BTreeMap::new(),
            }),
            raw: Some(ProviderArtifactRaw::BoundedRaw {
                encoding: ProviderArtifactRawEncoding::Utf8,
                data: "opaque".into(),
                byte_len: 6,
                digest: "sha256:abc".into(),
                extra: std::collections::BTreeMap::new(),
            }),
            usage: Some(NormalizedUsage {
                input_tokens: Some(11),
                output_tokens: Some(7),
                reasoning_tokens: None,
                thought_tokens: None,
                cache_read_tokens: Some(3),
                cache_write_tokens: None,
                cache_creation_tokens: None,
                total_tokens: Some(18),
                extra: std::collections::BTreeMap::new(),
            }),
            terminal: Some(ProviderTerminalStatus::Completed {
                finish: ProviderFinishStatus {
                    reason: "stop".into(),
                    provider_reason: Some("completed".into()),
                    extra: std::collections::BTreeMap::new(),
                },
                extra: std::collections::BTreeMap::new(),
            }),
            extra: std::collections::BTreeMap::from([(
                "future_envelope".into(),
                serde_json::json!({"kept": true}),
            )]),
        };
        let first = serde_json::to_string(&artifact).unwrap();
        let second =
            serde_json::to_string(&serde_json::from_str::<ProviderArtifact>(&first).unwrap())
                .unwrap();
        assert_eq!(first, second);
        assert!(first.contains("future_identity"));
        assert!(first.contains("future_envelope"));
    }

    #[test]
    fn provider_artifact_lifecycle_is_distinct_from_terminal_status() {
        let observed = ProviderArtifactLifecycle::Observed;
        let terminal = ProviderTerminalStatus::Incomplete {
            incomplete: ProviderIncompleteStatus {
                reason: "stream_ended".into(),
                detail: None,
                extra: std::collections::BTreeMap::new(),
            },
            extra: std::collections::BTreeMap::new(),
        };
        assert_eq!(
            serde_json::to_value(observed).unwrap(),
            serde_json::json!("observed")
        );
        assert_eq!(
            serde_json::to_value(terminal).unwrap()["status"],
            "incomplete"
        );
    }

    #[test]
    fn provider_artifact_binding_mismatch_and_digest_are_preserved() {
        let mismatch = ProviderArtifactBindingMismatch {
            field: "prefix_digest".into(),
            expected_digest: "sha256:expected".into(),
            observed_digest: "sha256:observed".into(),
            detail: Some("history changed".into()),
            extra: std::collections::BTreeMap::new(),
        };
        let encoded = serde_json::to_value(&mismatch).unwrap();
        assert_eq!(encoded["expected_digest"], "sha256:expected");
        assert_eq!(encoded["observed_digest"], "sha256:observed");
        let binding: ProviderArtifactBinding = serde_json::from_value(serde_json::json!({
            "prefix_digest": "sha256:prefix",
            "model_family": "family-x",
            "binding_digest": "sha256:binding",
            "mismatch": encoded
        }))
        .unwrap();
        assert_eq!(binding.mismatch.unwrap().field, "prefix_digest");
    }

    #[test]
    fn provider_artifact_inline_raw_is_bounded_and_protected_raw_is_explicit() {
        let oversized = serde_json::json!({
            "storage": "bounded_raw",
            "encoding": "utf8",
            "data": "x".repeat(MAX_PROVIDER_ARTIFACT_RAW_BYTES + 1),
            "byte_len": MAX_PROVIDER_ARTIFACT_RAW_BYTES + 1,
            "digest": "sha256:too-large"
        });
        assert!(serde_json::from_value::<ProviderArtifactRaw>(oversized).is_err());
        let protected: ProviderArtifactRaw = serde_json::from_value(serde_json::json!({
            "storage": "protected_ref",
            "reference": "artifact://session/1",
            "digest": "sha256:opaque",
            "byte_len": 90000
        }))
        .unwrap();
        assert!(matches!(
            protected,
            ProviderArtifactRaw::ProtectedRef { .. }
        ));
    }

    #[test]
    fn request_accepts_req_id_and_legacy_id_without_changing_json_types() {
        let request: RpcRequest = serde_json::from_value(serde_json::json!({
            "id": 7,
            "method": "version",
            "params": {}
        }))
        .unwrap();
        assert_eq!(request.correlation_id(), Some(&serde_json::json!(7)));
        let encoded = serde_json::to_value(request).unwrap();
        assert_eq!(encoded["id"], 7);
        assert_eq!(encoded["method"], "version");
        assert!(encoded.get("params").is_none());
    }

    #[test]
    fn top_level_arguments_and_null_req_id_fall_back_to_legacy_id() {
        let request: RpcRequest = serde_json::from_value(serde_json::json!({
            "req_id": null,
            "id": "legacy-7",
            "method": "attach",
            "session": "s1",
            "since_event_n": 9,
            "future": {"kept": true}
        }))
        .unwrap();
        assert_eq!(
            request.correlation_id(),
            Some(&serde_json::json!("legacy-7"))
        );
        assert_eq!(request.params["session"], "s1");
        assert_eq!(request.params["future"]["kept"], true);
        let response = RpcResponse::ok(&request, serde_json::json!({"attached": true}));
        let encoded = serde_json::to_value(response).unwrap();
        assert_eq!(encoded["req_id"], "legacy-7");
        assert_eq!(encoded["id"], "legacy-7");
    }

    #[test]
    fn requests_serialize_params_as_top_level_fields() {
        let request = RpcRequest::new(
            1,
            "chat",
            serde_json::json!({"session": "s1", "text": "hello"}),
        );
        let encoded = serde_json::to_value(request).unwrap();
        assert_eq!(encoded["session"], "s1");
        assert_eq!(encoded["text"], "hello");
        assert!(encoded.get("params").is_none());
    }

    #[test]
    fn parsed_reply_keeps_owned_history_and_derived_envelope_rules() {
        let reply = serde_json::json!({
            "req_id": 41, "id": "legacy", "unknown": [2],
            "result": {"replay": [{"text": "a".repeat(8192)}]}
        });
        let ptr = reply["result"]["replay"].as_array().unwrap().as_ptr();
        let expected = serde_json::from_value::<RpcResponse>(reply.clone()).unwrap();
        let actual = RpcResponse::from_value(reply).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(
            actual.result.unwrap()["replay"]
                .as_array()
                .unwrap()
                .as_ptr(),
            ptr
        );
        for source in [
            serde_json::json!({}),
            serde_json::json!({"result": null}),
            serde_json::json!({"result": false, "extra": 7}),
            serde_json::json!({"error":{"code":"denied","message":"no"}}),
            serde_json::json!({"result": [1], "error":{"code":"busy","message":"wait"}}),
            serde_json::json!({"result": {"ok": true}, "error": 2}),
            serde_json::json!(["bad"]),
        ] {
            let derived = serde_json::from_value::<RpcResponse>(source.clone());
            assert_eq!(
                RpcResponse::from_value(source).map_err(|e| e.to_string()),
                derived.map_err(|e| e.to_string())
            );
        }
    }

    #[test]
    fn consuming_wire_values_preserves_nested_and_flat_payload_ownership() {
        for explicit in [false, true] {
            let mut source = serde_json::json!({
                "event":"text", "session_id":"fixture", "turn_id":"t", "other":[1],
            });
            if explicit {
                source["payload"] = serde_json::json!({"parts":["fragment"]});
            }
            let ptr = source["other"].as_array().unwrap().as_ptr();
            let wire = WireEvent::try_from(source).unwrap();
            let fields = if explicit {
                &wire.extra
            } else {
                wire.payload.as_object().unwrap()
            };
            assert_eq!(fields["other"].as_array().unwrap().as_ptr(), ptr);
            assert_eq!(wire.turn_id.as_deref(), Some("t"));
            assert_eq!(wire.payload.get("turn_id").is_none(), explicit);
            if explicit {
                assert_eq!(wire.payload["parts"][0], "fragment");
            }
        }
        assert!(WireEvent::try_from(serde_json::json!(null)).is_err());
        assert!(WireEvent::try_from(serde_json::json!({"event":5})).is_err());
    }

    #[test]
    fn correlated_python_flat_error_is_an_rpc_response() {
        let frame: ServerFrame = serde_json::from_value(serde_json::json!({
            "event": "error",
            "error": "cannot open session: unknown id 'missing'",
            "req_id": 7,
            "id": 7,
        }))
        .unwrap();
        let ServerFrame::Response { response } = frame else {
            panic!("correlated Python error must not become an unsolicited event");
        };
        assert_eq!(response.req_id, Some(serde_json::json!(7)));
        assert_eq!(response.id, Some(serde_json::json!(7)));
        assert_eq!(response.result, None);
        let error = response.error.unwrap();
        assert_eq!(error.code, "python_daemon_error");
        assert_eq!(error.message, "cannot open session: unknown id 'missing'");
    }

    #[test]
    fn uncorrelated_python_flat_error_remains_an_event() {
        let frame: ServerFrame = serde_json::from_value(serde_json::json!({
            "event": "error",
            "error": "turn failed",
        }))
        .unwrap();
        assert!(
            matches!(frame, ServerFrame::Event { event } if event.event == "error" && event.payload["error"] == "turn failed")
        );
    }

    #[test]
    fn server_frames_are_unwrapped_and_old_tagged_frames_remain_readable() {
        let response = ServerFrame::response(RpcResponse {
            req_id: Some(serde_json::json!(1)),
            id: Some(serde_json::json!(1)),
            result: Some(serde_json::json!({"ok": true})),
            error: None,
            extra: Map::new(),
        });
        let encoded = serde_json::to_value(response).unwrap();
        assert!(encoded.get("type").is_none());
        assert_eq!(encoded["result"]["ok"], true);

        let old: ServerFrame = serde_json::from_value(serde_json::json!({
            "type": "event",
            "event": {
                "session_id": "s1",
                "event": "text",
                "payload": {"text": "hello"}
            }
        }))
        .unwrap();
        assert!(matches!(old, ServerFrame::Event { .. }));
    }

    #[test]
    fn push_frames_are_flat_unwrapped_and_have_session_alias() {
        let frame = ServerFrame::Event {
            event: WireEvent::live("s1", 3, "text", serde_json::json!({"text": "hello"})),
        };
        let encoded = serde_json::to_value(frame).unwrap();
        assert!(encoded.get("type").is_none());
        assert_eq!(encoded["event"], "text");
        assert_eq!(encoded["session"], "s1");
        assert_eq!(encoded["text"], "hello");
        assert!(encoded.get("payload").is_none());
    }

    #[test]
    fn unknown_wire_event_fields_survive_round_trip() {
        let source = serde_json::json!({
            "session_id": "s",
            "server_event_id": "e_1",
            "event": "future_event",
            "payload": {"value": 1},
            "future_field": {"kept": true}
        });
        let event: WireEvent = serde_json::from_value(source).unwrap();
        assert_eq!(event.extra["future_field"]["kept"], true);
        let encoded = serde_json::to_value(event).unwrap();
        assert_eq!(encoded["future_field"]["kept"], true);
    }

    #[test]
    fn wire_identity_pairs_replay_actions_and_live_tools_by_call_id() {
        let replay = WireEvent::new(
            "s",
            10,
            "action",
            serde_json::json!({
                "turn_id": "t1",
                "call_id": "call-1",
                "tool": "read",
                "arguments": {"path": "a"}
            }),
        );
        let mut live = WireEvent::live(
            "s",
            99,
            "tool",
            serde_json::json!({
                "arguments": {"path": "a"},
                "call_id": "call-1",
                "tool": "read",
                "turn_id": "t1"
            }),
        );
        live.payload["replayed"] = Value::Bool(true);
        assert_eq!(replay.identity_key(), live.identity_key());
        assert_eq!(replay.identity_key(), "session:s:turn:t1:action:call-1");
    }

    #[test]
    fn wire_identity_pairs_replay_results_and_live_results_without_collapsing_calls() {
        let replay = WireEvent::new(
            "s",
            11,
            "tool_result",
            serde_json::json!({
                "turn_id": "t1",
                "call_id": "call-1",
                "tool": "read",
                "status": "succeeded",
                "text": "ok"
            }),
        );
        let mut live = WireEvent::live(
            "s",
            100,
            "result",
            serde_json::json!({
                "text": "ok",
                "status": "succeeded",
                "tool": "read",
                "call_id": "call-1",
                "turn_id": "t1"
            }),
        );
        live.payload["replayed"] = Value::Bool(true);
        assert_eq!(replay.identity_key(), live.identity_key());
        assert_eq!(
            replay.identity_key(),
            "session:s:turn:t1:tool_result:call-1"
        );

        let other_call = WireEvent::live(
            "s",
            101,
            "result",
            serde_json::json!({"turn_id":"t1","call_id":"call-2","status":"succeeded"}),
        );
        assert_ne!(replay.identity_key(), other_call.identity_key());

        let same_call_action = WireEvent::new(
            "s",
            12,
            "action",
            serde_json::json!({"turn_id":"t1","call_id":"call-1"}),
        );
        assert_ne!(replay.identity_key(), same_call_action.identity_key());
    }

    #[test]
    fn wire_identity_keeps_call_events_provisional_without_a_turn_id() {
        let replay = WireEvent::new("s", 10, "action", serde_json::json!({"call_id":"call-1"}));
        let live = WireEvent::live("s", 99, "tool", serde_json::json!({"call_id":"call-1"}));
        assert_ne!(replay.identity_key(), live.identity_key());
    }

    #[test]
    fn wire_identity_uses_stable_gate_and_transport_queue_keys() {
        let gate = serde_json::json!({"gate_id":"ap-1","description":"edit"});
        let replay = WireEvent::new("s", 10, "approve_request", gate.clone());
        let live = WireEvent::live("s", 99, "approve_request", gate);
        assert_eq!(replay.identity_key(), live.identity_key());

        let queue = serde_json::json!({"qid":"q-1","queue":[{"qid":"q-1"}]});
        let replay = WireEvent::new("s", 11, "queue_state", queue.clone());
        let live = WireEvent::live("s", 100, "queue_state", queue);
        assert_ne!(replay.identity_key(), live.identity_key());
    }

    #[test]
    fn gate_identity_dedupes_transport_duplicates_but_keeps_corrections() {
        let replay = WireEvent::new(
            "s",
            1,
            "approve_request",
            serde_json::json!({"gate_id":"ap-1","description":"old"}),
        );
        let mut live = WireEvent::live(
            "s",
            99,
            "approve_request",
            serde_json::json!({"description":"old","gate_id":"ap-1"}),
        );
        live.payload["replayed"] = Value::Bool(true);
        assert_eq!(replay.identity_key(), live.identity_key());

        let correction = WireEvent::live(
            "s",
            100,
            "approve_request",
            serde_json::json!({"gate_id":"ap-1","description":"new"}),
        );
        assert_ne!(replay.identity_key(), correction.identity_key());
        assert_ne!(
            replay.identity_key(),
            WireEvent::live(
                "other-session",
                101,
                "approve_request",
                serde_json::json!({"gate_id":"ap-1","description":"old"}),
            )
            .identity_key()
        );
    }

    #[test]
    fn assistant_batches_with_distinct_payloads_have_distinct_session_scoped_identities() {
        let first = WireEvent::new(
            "s",
            1,
            "assistant",
            serde_json::json!({"turn_id":"t1","request_id":"r1","text":"first"}),
        );
        let mut same_batch_replay = WireEvent::live(
            "s",
            99,
            "assistant_committed",
            serde_json::json!({"turn_id":"t1","request_id":"r1","text":"first"}),
        );
        same_batch_replay.payload["replayed"] = Value::Bool(true);
        let second = WireEvent::new(
            "s",
            2,
            "assistant",
            serde_json::json!({"turn_id":"t1","request_id":"r2","text":"second"}),
        );
        let same_batch_other_session = WireEvent::new(
            "other-session",
            1,
            "assistant",
            serde_json::json!({"turn_id":"t1","request_id":"r1","text":"first"}),
        );
        assert_eq!(first.identity_key(), same_batch_replay.identity_key());
        assert_ne!(first.identity_key(), second.identity_key());
        assert_ne!(
            first.identity_key(),
            same_batch_other_session.identity_key()
        );
    }

    #[test]
    fn user_identity_keeps_distinct_sequence_ids_with_same_turn_and_text() {
        let mut first = WireEvent::new(
            "s",
            1,
            "user",
            serde_json::json!({"turn_id": "t1", "text": "hello"}),
        );
        first.server_event_id = None;
        let mut second = first.clone();
        second.journal_n = Some(2);
        second.event_n = Some(2);
        assert_ne!(first.identity_key(), second.identity_key());
    }

    #[test]
    fn user_identity_dedupes_reordered_replay_with_server_event_id() {
        let mut replay = WireEvent::new(
            "s",
            1,
            "user",
            serde_json::json!({"text": "hello", "turn_id": "t1"}),
        );
        replay.server_event_id = Some("e-s-1".into());
        let mut live = WireEvent::live(
            "s",
            99,
            "user_accepted",
            serde_json::json!({"turn_id": "t1", "text": "hello", "replayed": true}),
        );
        live.server_event_id = Some("e-s-1".into());
        assert_eq!(replay.identity_key(), live.identity_key());
    }

    #[test]
    fn turn_semantic_identity_is_scoped_to_session() {
        let first = WireEvent::new("s", 1, "turn_start", serde_json::json!({"turn_id":"t1"}));
        let same_turn_replay =
            WireEvent::live("s", 99, "turn_start", serde_json::json!({"turn_id":"t1"}));
        let other_session = WireEvent::new(
            "other-session",
            1,
            "turn_start",
            serde_json::json!({"turn_id":"t1"}),
        );
        assert_eq!(first.identity_key(), same_turn_replay.identity_key());
        assert_ne!(first.identity_key(), other_session.identity_key());
    }
}
