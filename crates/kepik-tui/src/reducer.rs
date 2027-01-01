use crate::agent_text;
use crate::capability::GlyphTier;
use crate::motion::MotionPolicy;
use crate::state::{
    bounded_tool_output, ComposerEffectsPosture, ComposerEffort, ComposerInputs, ComposerMetadata,
    EntryKind, InputFact, LedgerEntry, RenderLine,
};
use crate::state::{
    ContextObservation, ContextRequest, DeepThinkCandidateView, DeepThinkCritiqueView,
    DeepThinkDepth, DeepThinkNullspaceEntry, DeepThinkPhase, DeepThinkProbeVerdict,
    DeepThinkProbeView, DeepThinkProvenanceRef, DeepThinkScratchRef, ReviewSnapshot,
    SwarmAgentView, SwarmLeaseView, SwarmReportView, SwarmSteerView, TaskItem, WorkingNote,
    DIFF_TEXT_MAX, DT_ID_MAX, DT_MAX_CANDIDATES, DT_MAX_CRITIQUES, DT_MAX_NULLSPACE, DT_MAX_PROBES,
    DT_MAX_PROVENANCE, DT_MAX_SCRATCH_REFS, DT_PATH_MAX, DT_POINTER_MAX, DT_TAG_MAX, DT_TEXT_MAX,
    LATEST_ERROR_MAX, RECEIPT_ID_MAX, REVIEW_ERROR_MAX, REVIEW_NEXT_STEP_MAX, REVIEW_REASON_MAX,
    REVIEW_VERDICT_MAX, STOP_REASON_MAX, SWARM_ANSWER_MAX, SWARM_HANDLE_MAX, SWARM_MAX_AGENTS,
    SWARM_MAX_LEASES, SWARM_MAX_OPEN_QUESTIONS, SWARM_MAX_STEERS_PER_AGENT, SWARM_MODEL_MAX,
    SWARM_PATH_MAX, SWARM_STATUS_MAX, SWARM_TEXT_MAX, TODO_ID_MAX, TODO_MAX_ITEMS, TODO_STATUS_MAX,
    TODO_TEXT_MAX, WORKING_NOTES_MAX, WORKING_NOTE_TEXT_MAX,
};
use crate::tool_card::{timed_card_lines, CardContext};
use crate::tool_grouping::{classify_status, Outcome, ToolTiming, UNCERTAIN_TIMEOUT};
use crate::{GenerationState, Theme, ViewState};
use kepik_types::{
    GateKind, PendingGate, SubagentProgressEvent, SubagentReportEnvelope, SubagentSpawnEvent,
    SubagentSteerEvent, TerritoryLease, WireEvent, EVENT_SUBAGENT_PROGRESS, EVENT_SUBAGENT_REPORT,
    EVENT_SUBAGENT_SPAWN, EVENT_SUBAGENT_STEER, MAX_SWARM_DEPTH,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io;
use std::time::Instant;

/// Wire event name emitted by `kepik-daemon` when a territory lease is released.
const EVENT_SUBAGENT_LEASE_RELEASED: &str = "subagent_lease_released";
/// Wire event name emitted by `kepik-daemon` when a sub-agent terminates.
const EVENT_SUBAGENT_TERMINAL: &str = "subagent_terminal";
/// Longest engine announcement the transcript keeps (characters).
const NOTE_TEXT_MAX: usize = 240;
/// The engine's own terminal child row, projected onto the live wire under the
/// journal's kind name. Unlike `subagent_terminal` it is not a vNext RPC
/// envelope: the engine owns the handle and wrote the durable row itself.
const EVENT_SUBAGENT_FINISH: &str = "subagent_finish";

/// DeepThink vNext wire event names handled without warning fallback.
const EVENT_DT_ROUTE: &str = "dt_route";
const EVENT_DT_PHASE: &str = "dt_phase";
const EVENT_DT_CANDIDATE: &str = "dt_candidate";
const EVENT_DT_PROBE: &str = "dt_probe";
const EVENT_DT_CRITIQUE: &str = "dt_critique";
const EVENT_DT_SCORE: &str = "dt_score";
const EVENT_DT_SCRATCH: &str = "dt_scratch";
const EVENT_DT_NULLSPACE: &str = "dt_nullspace";
const EVENT_DT_BUDGET: &str = "dt_budget";
const EVENT_DT_VERIFY: &str = "dt_verify";
const EVENT_DT_LEMMA: &str = "dt_lemma";
const EVENT_DT_DIVERSIFY: &str = "dt_diversify";
const EVENT_DT_REVISE: &str = "dt_revise";

/// Canonical full-payload digest, kept fixed-size so retaining an overlap
/// fingerprint never retains the raw (possibly huge) tool output itself.
fn payload_fingerprint(value: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(canonical_payload(value).as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Python gate frames use a numeric `id`, while Rust frames use a string
/// `gate_id`/`approval_id`/`ask_id`. Normalize both forms for the projection.
fn gate_id_from_payload(payload: &Value) -> Option<String> {
    for key in ["gate_id", "approval_id", "ask_id", "id"] {
        let Some(value) = payload.get(key) else {
            continue;
        };
        if let Some(id) = value.as_str() {
            return Some(id.to_owned());
        }
        if let Some(id) = value.as_u64() {
            return Some(id.to_string());
        }
    }
    None
}

/// The transcript record id a pending gate projects to. Rank 8's resolution
/// ghost reads the PROJECTED record through this id — never the local action
/// — so the exit can only show an outcome the daemon confirmed.
pub(crate) fn gate_entry_id(kind: &GateKind, gate_id: &str) -> String {
    let kind = match kind {
        GateKind::Approval => "approval",
        GateKind::Ask => "ask",
    };
    format!("gate:{kind}:{gate_id}")
}

/// `queue_revision` is the queue-specific name; `revision` is its legacy
/// alias. A present malformed value is not an absent legacy revision.
fn queue_revision(payload: &Value) -> io::Result<Option<u64>> {
    payload
        .get("queue_revision")
        .or_else(|| payload.get("revision"))
        .map(|value| {
            value.as_u64().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "queue revision must be a non-negative integer",
                )
            })
        })
        .transpose()
}

/// A client receipt is only projection identity for an unsequenced legacy
/// frame. Native daemon identity always wins, even when an extension happens
/// to carry the private receipt field.
fn client_receipt(event: &WireEvent) -> Option<&str> {
    if event.server_event_id.is_none() && event.journal_n.is_none() && event.event_n.is_none() {
        event
            .extra
            .get("_kepik_client_receipt")
            .and_then(Value::as_str)
    } else {
        None
    }
}

/// Identity used only by this in-memory projection. This never becomes a
/// journal cursor or a server event identifier.
fn projection_identity(event: &WireEvent) -> String {
    // Two durable segments can have exactly the same text on either side
    // of a tool. Their journal positions, not their words, distinguish them.
    if event.event == "assistant"
        && event.turn_id.is_some()
        && event.payload["request_id"].is_null()
        && event.payload["response_id"].is_null()
    {
        if let Some(n) = event.journal_n {
            return format!("assistant-journal:{}:{n}", event.session_id);
        }
    }
    // A group reuses its last fragment's live ID. It must not be dropped as
    // that fragment, because it can hold others the socket never delivered.
    if let Some(n) = event.journal_n.filter(|_| is_thinking_spool(event)) {
        return format!("thinking-journal:{}:{n}", event.session_id);
    }
    if event.event == "meta"
        && event.journal_n.is_none()
        && event.payload.get("model").and_then(Value::as_str).is_some()
    {
        if let Some(boundary) = event
            .payload
            .get("context_boundary_n")
            .and_then(Value::as_u64)
        {
            // A reconnect can reuse the live transport ID. Keep model
            // confirmation identity durable and separate from journal replay,
            // whose meta row has no composer facts.
            return format!("model-selection:{}:{boundary}", event.session_id);
        }
    }
    if event.event == "compact" {
        // A compact receipt is keyed by transport identity/sequence only.
        // Summary and facts are deliberately excluded from identity, so model
        // prose cannot create a second ledger row or revise a receipt.
        return client_receipt(event)
            .map(str::to_owned)
            .or_else(|| {
                event
                    .server_event_id
                    .as_ref()
                    .map(|id| format!("event:{id}"))
            })
            .or_else(|| {
                event
                    .journal_n
                    .or(event.event_n)
                    .map(|n| format!("compact:{}:{n}", event.session_id))
            })
            .unwrap_or_else(|| format!("compact:{}:unsequenced", event.session_id));
    }
    client_receipt(event)
        .map(str::to_owned)
        .or_else(|| durable_user_identity(event))
        .or_else(|| {
            if matches!(event.event.as_str(), "provider_request" | "provider_done") {
                event
                    .payload
                    .get("request_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(|id| format!("context:{}:{}:{}", event.session_id, event.event, id))
            } else {
                None
            }
        })
        .unwrap_or_else(|| event.identity_key())
}

/// Whether a `thinking` payload may be shown, and if so whether it is the
/// model's own reasoning (`true`) or a summary the provider wrote (`false`).
/// Anything else stays hidden: old journal rows carry unqualified reasoning.
pub(crate) fn visible_reasoning(payload: &Value) -> Option<bool> {
    match payload.get("summary").and_then(Value::as_bool)? {
        true => Some(false),
        false => (payload.get("reasoning").and_then(Value::as_str) == Some("raw")).then_some(true),
    }
}

/// Reasoning has no end frame of its own. Any of these closes it.
fn ends_reasoning(event: &WireEvent) -> bool {
    match event.event.as_str() {
        "text" | "assistant_delta" | "assistant" | "assistant_committed" => event.payload["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "action" | "tool" | "tool_result" | "result" | "approve_request" | "ask_request"
        | "provider_request" | "provider_done" | "provider_retry" | "provider_error"
        | "provider_cancelled" | "error" | "turn_start" | "turn_suspend" | "turn_end" => true,
        _ => false,
    }
}

/// A journal copy can group several live reasoning fragments of one response.
fn is_thinking_spool(event: &WireEvent) -> bool {
    event.event == "thinking"
        && event.journal_n.is_some()
        && event.payload["response_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
}

/// Native live counters can overlap after a daemon restart. Only the
/// generated fallback ID belongs to that counter. Keep durable user,
/// request, call, gate and other semantic identities intact.
fn uses_transport_counter(event: &WireEvent, identity: &str) -> bool {
    let Some(suffix) = identity
        .strip_prefix("event:e_")
        .and_then(|id| id.strip_prefix(event.session_id.as_str()))
        .and_then(|id| id.strip_prefix('_'))
    else {
        return false;
    };
    event
        .event_n
        .is_some_and(|n| suffix.parse::<u64>() == Ok(n))
}

/// Durable journal identity for accepted prompts. The live `user` frame names
/// its journal row in-band with `accepted_event_n`, while a replayed copy of
/// that same row is keyed `e_journal_{session}_{n}`. Keying both deliveries by
/// the journal identity makes a reconnect replay dedupe against the live
/// bubble instead of painting a second one for one accepted prompt. Frames
/// that already carry the durable identity (a journal-shaped `event_id` or a
/// `journal_n`) already key correctly and fall through to the shared rules.
fn durable_user_identity(event: &WireEvent) -> Option<String> {
    if !matches!(event.event.as_str(), "user" | "user_accepted") {
        return None;
    }
    if let Some(n) = event.journal_n {
        return Some(format!("event:e_journal_{}_{}", event.session_id, n));
    }
    if event
        .server_event_id
        .as_deref()
        .is_some_and(|id| id.starts_with("e_journal_"))
    {
        // identity_key() already prefers this durable id.
        return None;
    }
    event
        .payload
        .get("accepted_event_n")
        .and_then(Value::as_u64)
        .map(|n| format!("event:e_journal_{}_{}", event.session_id, n))
}

/// A process can time out after it starts, or fail before launch. The
/// structured cause distinguishes these from an operator refusing a call.
fn tool_result_status(payload: &Value) -> &str {
    let status = payload["status"].as_str().unwrap_or("unknown outcome");
    let executed = payload["executed"].as_bool();
    let tool = payload.get("tool").or_else(|| payload.get("name"));
    if tool.and_then(Value::as_str) == Some("exec") {
        match (status, executed, payload["error_kind"].as_str()) {
            ("rejected", Some(false), Some("cancelled")) => return "cancelled",
            ("rejected", Some(false), Some("environment")) => return "not executed",
            ("aborted", Some(true), Some("timeout")) => return "timeout",
            ("uncertain", Some(true), Some("timeout")) => return UNCERTAIN_TIMEOUT,
            _ => {}
        }
    }
    if executed == Some(false)
        && classify_status(Some(status)) != Outcome::Refused
        && !matches!(status, "slate" | "cached")
    {
        "not executed"
    } else {
        status
    }
}

/// Delivery overlap fingerprint for compact receipts deliberately ignores all
/// prose and extension fields. A replay/live copy at one journal position is
/// the same receipt even if its summary or facts differ.
fn delivery_fingerprint(event: &WireEvent) -> String {
    if event.event == "compact" {
        "compact".to_owned()
    } else {
        payload_fingerprint(&event.payload)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct UsageProjection {
    input: Option<u64>,
    output: Option<u64>,
    requests: Option<u64>,
}

impl UsageProjection {
    fn apply(self, view: &mut ViewState) {
        if let Some(value) = self.input {
            view.usage_in = Some(value);
        }
        if let Some(value) = self.output {
            view.usage_out = Some(value);
        }
        if let Some(value) = self.requests {
            view.usage_requests = Some(value);
        }
    }
}

fn parse_usage_value(value: &Value) -> io::Result<UsageProjection> {
    let object = value
        .as_object()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "usage must be an object"))?;
    let field = |name: &str| -> io::Result<Option<u64>> {
        object
            .get(name)
            .map(|value| {
                value.as_u64().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("usage {name} must be a non-negative integer"),
                    )
                })
            })
            .transpose()
    };
    Ok(UsageProjection {
        input: field("in")?,
        output: field("out")?,
        requests: field("requests")?,
    })
}

/// Parse an optional daemon usage field. An omitted field is deliberately
/// different from an empty or malformed value: omitted dimensions preserve
/// the existing projection, while present dimensions must be exact u64s.
fn parse_optional_usage(
    object: &serde_json::Map<String, Value>,
) -> io::Result<Option<UsageProjection>> {
    object.get("usage").map(parse_usage_value).transpose()
}

fn parse_attach_usage(result: &Value) -> io::Result<Option<UsageProjection>> {
    let object = result.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "attach result must be an object",
        )
    })?;
    // Python daemons put fields at the top level while newer daemons may nest
    // them under session. A present top-level field always wins and is typed.
    if let Some(usage) = parse_optional_usage(object)? {
        return Ok(Some(usage));
    }
    match object.get("session") {
        Some(Value::Object(session)) => parse_optional_usage(session),
        Some(_) | None => Ok(None),
    }
}

fn parse_event_usage(payload: &Value) -> io::Result<Option<UsageProjection>> {
    let Some(object) = payload.as_object() else {
        return Ok(None);
    };
    parse_optional_usage(object)
}

/// Parse the native daemon provider-usage event. Native provider fields are
/// optional (`null` means that provider did not report that dimension), but a
/// present non-null value must be an exact non-negative u64. `total_tokens` is
/// validated for wire integrity but is not projected because ViewState keeps
/// input/output dimensions only. Raw provider usage is deliberately opaque.
/// F6a4 — the identity a `provider_request` frame names. A frame that cannot
/// name its request is unusable: it can neither clear a current observation nor
/// be matched by the completion that belongs to it.
fn parse_context_request(event: &WireEvent) -> io::Result<ContextRequest> {
    let request_id = event
        .payload
        .get("request_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "provider_request has no request_id",
            )
        })?;
    let turn_id = event.turn_id.clone().or_else(|| {
        event
            .payload
            .get("turn_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    Ok(ContextRequest {
        request_id: request_id.to_owned(),
        turn_id,
        model: event
            .payload
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned),
        context_n: event
            .payload
            .get("context_n")
            .and_then(Value::as_u64)
            .or(event.journal_n)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "provider_request has no context ordering",
                )
            })?,
    })
}

/// F6a4 — a completion's request-scoped observation. Every present field must
/// be an exact non-negative integer and a present window must be positive, so
/// a frame carrying a malformed fact is refused as a whole rather than partly
/// believed. An ABSENT window is different: it means no trustworthy window
/// exists for this request, which renders `?` and is never estimated.
fn parse_context_observation(payload: &Value) -> io::Result<ContextObservation> {
    let usage = payload
        .get("context_usage")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "provider_done has no context_usage object",
            )
        })?;
    let counter = |name: &str| -> io::Result<Option<u64>> {
        match usage.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value.as_u64().map(Some).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("context_usage {name} must be a non-negative integer"),
                )
            }),
        }
    };
    let input_tokens = counter("input_tokens")?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "context_usage has no input_tokens",
        )
    })?;
    let context_window = match payload.get("context_window") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_u64().filter(|window| *window > 0).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "context_window must be a positive integer",
            )
        })?),
    };
    Ok(ContextObservation {
        input_tokens,
        cache_read_input_tokens: counter("cache_read_input_tokens")?,
        cache_creation_input_tokens: counter("cache_creation_input_tokens")?,
        output_tokens: counter("output_tokens")?,
        context_window,
    })
}

/// F6a4 — the daemon's attach-time projection of the current request, applied
/// after replay so a reconnect whose replay suffix starts below the request row
/// still shows the request that is actually current. An absent field means an
/// older daemon and changes nothing.
fn parse_attach_context(
    result: &Value,
) -> io::Result<Option<(ContextRequest, Option<ContextObservation>)>> {
    let Some(context) = result.get("context") else {
        return Ok(None);
    };
    if context.is_null() {
        // A daemon that has attached successfully but has no current request
        // is authoritative: clear any stale local observation. This is
        // distinct from an omitted field, which means an older daemon and
        // preserves compatibility.
        return Ok(Some((
            ContextRequest {
                request_id: String::new(),
                turn_id: None,
                model: None,
                context_n: 0,
            },
            None,
        )));
    }
    let object = context.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "attach context must be an object",
        )
    })?;
    let request_id = object
        .get("request_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "attach context has no request_id",
            )
        })?;
    let observation = if context.get("context_usage").is_some() {
        Some(parse_context_observation(context)?)
    } else {
        None
    };
    Ok(Some((
        ContextRequest {
            request_id: request_id.to_owned(),
            turn_id: object
                .get("turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            model: object
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned),
            context_n: object
                .get("context_n")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "attach context has no context_n",
                    )
                })?,
        },
        observation,
    )))
}

/// F6a4 — whether a completion names the attempt the projection currently
/// holds: the same request, the same turn, and the same model. With no current
/// request there is nothing that proves the completion is current, so it is
/// refused instead of being attributed to whatever the view happens to show.
fn context_completion_is_current(current: Option<&ContextRequest>, event: &WireEvent) -> bool {
    let Some(current) = current else {
        return false;
    };
    let context_n = event.payload.get("context_n").and_then(Value::as_u64);
    if context_n != Some(current.context_n) {
        return false;
    }
    let request_id = event.payload.get("request_id").and_then(Value::as_str);
    if request_id != Some(current.request_id.as_str()) {
        return false;
    }
    let turn_id = event
        .turn_id
        .as_deref()
        .or_else(|| event.payload.get("turn_id").and_then(Value::as_str));
    if turn_id != current.turn_id.as_deref() {
        return false;
    }
    if event.payload.get("model").and_then(Value::as_str) != current.model.as_deref() {
        return false;
    }
    true
}

fn parse_usage_event(payload: &Value) -> io::Result<UsageProjection> {
    let object = payload.as_object().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "usage event must be an object")
    })?;
    let field = |name: &str| -> io::Result<Option<u64>> {
        match object.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("usage event {name} must be a non-negative integer or null"),
                    )
                })
                .map(Some),
        }
    };
    let input = field("prompt_tokens")?;
    let output = field("completion_tokens")?;
    let _total_tokens = field("total_tokens")?;
    let requests = field("requests")?;
    Ok(UsageProjection {
        input,
        output,
        requests,
    })
}

/// Journal metadata is not an ownership or liveness snapshot. Native sessions
/// carry cwd/parent/model; Python-created and forked sessions may have a null
/// model. A cwd string is projected alongside it for the TUI's slim lane and
/// Info surface; absent fields remain absent and no local cwd is substituted.
fn parse_meta_model(payload: &Value) -> io::Result<(Option<String>, Option<String>)> {
    let object = payload.as_object().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "meta payload must be an object")
    })?;
    if object.get("cwd").is_some_and(|value| !value.is_string()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "meta cwd must be a string",
        ));
    }
    for name in ["parent", "model"] {
        if object
            .get(name)
            .is_some_and(|value| !value.is_null() && !value.is_string())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("meta {name} must be a string or null"),
            ));
        }
    }
    Ok((
        object
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned),
        object.get("cwd").and_then(Value::as_str).map(str::to_owned),
    ))
}

fn parse_effects_posture(raw: &str) -> Option<ComposerEffectsPosture> {
    match raw {
        "off" => Some(ComposerEffectsPosture::Off),
        "staged" => Some(ComposerEffectsPosture::Staged),
        "project" => Some(ComposerEffectsPosture::Project),
        "machine" => Some(ComposerEffectsPosture::Machine),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApprovalScope {
    pub key: Option<String>,
    pub label: Option<String>,
}

fn parse_gate_scope(value: &Value) -> Option<ApprovalScope> {
    let key = value
        .get("scope_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let label = value
        .get("scope_label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    (key.is_some() || label.is_some()).then_some(ApprovalScope { key, label })
}

/// Auxiliary metadata never changes the authoritative model or rejects its
/// enclosing frame. Only exact discrete effort names are renderable.
pub(crate) fn parse_composer_metadata(payload: &Value, model: &str) -> Option<ComposerMetadata> {
    let composer = payload.get("composer")?.as_object()?;
    if composer.get("model")?.as_str()? != model
        || model.trim().is_empty()
        || model.trim() == "default"
        || model.chars().any(char::is_control)
    {
        return None;
    }
    let model_revision = composer.get("model_revision")?.as_u64()?;
    let effects_posture = parse_effects_posture(composer.get("effects_posture")?.as_str()?)?;
    let planned_effort = composer
        .get("planned_effort")
        .and_then(Value::as_str)
        .and_then(ComposerEffort::from_wire);
    Some(ComposerMetadata {
        model_revision,
        effects_posture,
        planned_effort,
        inputs: composer.get("inputs").and_then(parse_composer_inputs),
    })
}

pub(crate) fn parse_composer_inputs(inputs: &Value) -> Option<ComposerInputs> {
    let inputs = inputs.as_object()?;
    let fact = |key: &str| {
        let fact = inputs.get(key);
        let field = |name: &str| fact.and_then(|fact| fact.get(name));
        InputFact {
            accepted: field("value").and_then(Value::as_bool),
            by_person: field("source").and_then(Value::as_str) == Some("person"),
            sendable: field("sendable").and_then(Value::as_bool) == Some(true),
        }
    };
    Some(ComposerInputs {
        images: fact("vision"),
        video: fact("video"),
        audio: fact("audio"),
        files: fact("file"),
    })
}

/// These are the non-terminal phases actually sent by the native daemon.
/// Completion/failure still require turn_end/error, never a phase inference.
fn parse_phase(payload: &Value) -> io::Result<GenerationState> {
    let object = payload.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "phase payload must be an object",
        )
    })?;
    let phase = object
        .get("phase")
        .and_then(Value::as_str)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "phase must be a string"))?;
    match phase {
        "starting" | "finalizing" => Ok(GenerationState::Waiting),
        "streaming" => Ok(GenerationState::Generating),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported daemon phase: {phase}"),
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CompactProjection {
    covers: Option<u64>,
    upto_n: Option<u64>,
}

/// Validate only the durable numeric coverage fields. Summary text and facts
/// are intentionally not read: they are untrusted model prose, not a TUI
/// receipt. A malformed present field rejects the whole compact frame before
/// identity bookkeeping, preserving atomicity and allowing a corrected frame.
fn parse_compact(payload: &Value) -> io::Result<CompactProjection> {
    let object = payload.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "compact payload must be an object",
        )
    })?;
    let field = |name: &str| -> io::Result<Option<u64>> {
        object
            .get(name)
            .map(|value| {
                value.as_u64().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("compact {name} must be a non-negative integer"),
                    )
                })
            })
            .transpose()
    };
    let covers = field("covers")?;
    let upto_n = field("upto_n")?;
    if covers.is_some() != upto_n.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "compact covers and upto_n must both be present or both absent",
        ));
    }
    Ok(CompactProjection { covers, upto_n })
}

/// Sanitize a daemon-owned stop reason for compact terminal presentation. The
/// value remains opaque to the TUI: control characters are replaced and no
/// generation or local error state is used to infer a reason.
fn sanitize_stop_reason(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                '\u{fffd}'
            } else {
                character
            }
        })
        .take(STOP_REASON_MAX)
        .collect()
}

/// Keep only the bounded, sanitized text supplied by an actual daemon error
/// event. This projection deliberately does not infer failures from local
/// generation state or diagnostics.
fn sanitize_latest_error(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                '\u{fffd}'
            } else {
                character
            }
        })
        .take(LATEST_ERROR_MAX)
        .collect()
}

/// Diffs are opaque daemon text. Keep LF line boundaries, replace other
/// controls, and bound retained characters
/// before event identity bookkeeping so malformed frames cannot mutate state.
fn sanitize_tool_diff(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() && character != '\n' {
                '\u{fffd}'
            } else {
                character
            }
        })
        .take(DIFF_TEXT_MAX)
        .collect()
}

/// Receipt IDs are opaque daemon metadata. A present field must be a non-empty
/// string when non-null; native optional fields use null for absence. Controls
/// are replaced and the display value is bounded before any identity/mutation.
fn parse_optional_receipt_id(payload: &Value) -> io::Result<Option<String>> {
    let Some(object) = payload.as_object() else {
        return Ok(None);
    };
    let Some(value) = object.get("receipt_id").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let value = value.as_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "receipt_id must be a non-empty string",
        )
    })?;
    if value.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "receipt_id must be a non-empty string",
        ));
    }
    Ok(Some(
        value
            .chars()
            .map(|character| {
                if character.is_control() {
                    '\u{fffd}'
                } else {
                    character
                }
            })
            .take(RECEIPT_ID_MAX)
            .collect(),
    ))
}

/// Parse a tool result diff from the explicit top-level field or exact
/// `meta.diff` extension. Arbitrary metadata is never projected. A malformed
/// present candidate rejects the result before identity or view mutation.
fn parse_optional_tool_diff(payload: &Value) -> io::Result<Option<String>> {
    let Some(object) = payload.as_object() else {
        return Ok(None);
    };
    let value = if let Some(value) = object.get("diff") {
        Some(value)
    } else {
        object
            .get("meta")
            .and_then(Value::as_object)
            .and_then(|meta| meta.get("diff"))
    };
    value
        .map(|value| {
            value.as_str().map(sanitize_tool_diff).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "tool result diff must be a string",
                )
            })
        })
        .transpose()
}

/// Parse the current Python terminal event shape. `stop_reason`, when present,
/// always wins and must be an exact string; its legacy `reason` alias is
/// considered only when `stop_reason` is absent. An absent value deliberately
/// preserves the existing stop-reason projection.
fn parse_turn_end_stop_reason(payload: &Value) -> io::Result<Option<String>> {
    let Some(object) = payload.as_object() else {
        return Ok(None);
    };
    if let Some(value) = object.get("stop_reason") {
        let value = value.as_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "turn_end stop_reason must be a string",
            )
        })?;
        return Ok(Some(sanitize_stop_reason(value)));
    }
    // `reason` is the legacy alias. It is advisory for this projection: a
    // malformed alias is ignored rather than making an otherwise valid
    // terminal event unusable. A malformed modern stop_reason above is fatal.
    Ok(object
        .get("reason")
        .and_then(Value::as_str)
        .map(sanitize_stop_reason))
}

fn sanitize_task_text(value: &str, limit: usize) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                '\u{fffd}'
            } else {
                character
            }
        })
        .take(limit)
        .collect()
}

fn sanitize_task_field(value: &str, limit: usize) -> String {
    sanitize_task_text(value, limit)
}

struct TodoSnapshot {
    tasks: Vec<TaskItem>,
    notes: Option<Vec<WorkingNote>>,
}

fn parse_working_notes(value: &Value) -> io::Result<Vec<WorkingNote>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid working notes");
    let items = value
        .as_array()
        .filter(|v| v.len() <= WORKING_NOTES_MAX)
        .ok_or_else(invalid)?;
    items
        .iter()
        .map(|item| {
            let text = item["text"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(invalid)?;
            let label = match item.get("kind") {
                None => "Note",
                Some(Value::String(kind)) => match kind.as_str() {
                    "decision" => "Decision",
                    "finding" => "Finding",
                    "hypothesis" => "Hypothesis",
                    "constraint" => "Constraint",
                    "pitfall" => "Pitfall",
                    _ => "Note",
                },
                Some(_) => return Err(invalid()),
            };
            Ok(WorkingNote {
                label,
                text: sanitize_task_text(text, WORKING_NOTE_TEXT_MAX),
            })
        })
        .collect()
}

/// Parse one complete daemon TODO snapshot before mutating the view. Python
/// history and native live events both use `{items:[...]}`; attach/state uses
/// the resulting `todo:[...]` array. Optional fields are accepted only when
/// they are strings, so malformed rows cannot be partly projected.
fn parse_todo_event(payload: &Value) -> io::Result<TodoSnapshot> {
    let object = payload.as_object().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "todo payload must be an object")
    })?;
    let items = object.get("items").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "todo payload must contain items",
        )
    })?;
    let items = items
        .as_array()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "todo items must be an array"))?;
    Ok(TodoSnapshot {
        tasks: parse_todo_items(items)?,
        notes: object.get("notes").map(parse_working_notes).transpose()?,
    })
}

fn parse_todo_items(items: &[Value]) -> io::Result<Vec<TaskItem>> {
    let mut parsed = Vec::with_capacity(items.len().min(TODO_MAX_ITEMS));
    for (index, value) in items.iter().enumerate() {
        let object = value.as_object().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("todo item {index} must be an object"),
            )
        })?;
        let text = object.get("text").and_then(Value::as_str).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("todo item {index} text must be a string"),
            )
        })?;
        let status = object
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("todo item {index} status must be a string"),
                )
            })?;
        if text.is_empty() || status.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("todo item {index} text and status must be non-empty"),
            ));
        }
        let optional_string = |name: &str| -> io::Result<Option<String>> {
            object
                .get(name)
                .map(|value| {
                    value.as_str().map(str::to_owned).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("todo item {index} {name} must be a string"),
                        )
                    })
                })
                .transpose()
        };
        let id = optional_string("id")?.map(|value| sanitize_task_field(&value, TODO_ID_MAX));
        let done_when =
            optional_string("done_when")?.map(|value| sanitize_task_field(&value, TODO_TEXT_MAX));
        let verification = optional_string("verified")?
            .or(optional_string("verification")?)
            .map(|value| sanitize_task_field(&value, TODO_TEXT_MAX));
        if parsed.len() == TODO_MAX_ITEMS {
            continue;
        }
        parsed.push(TaskItem {
            id,
            text: sanitize_task_text(text, TODO_TEXT_MAX),
            status: sanitize_task_field(status, TODO_STATUS_MAX),
            done_when,
            verification,
        });
    }
    Ok(parsed)
}

fn sanitize_review_text(value: &str, limit: usize) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                '\u{fffd}'
            } else {
                character
            }
        })
        .take(limit)
        .collect()
}

/// Parse a complete daemon completion-review object. Required fields are
/// deliberately exact strings; parsing happens before any ViewState mutation.
fn parse_review(value: &Value) -> io::Result<ReviewSnapshot> {
    let object = value
        .as_object()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "review must be an object"))?;
    let string_field = |name: &str, limit: usize| -> io::Result<String> {
        let value = object.get(name).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, format!("review missing {name}"))
        })?;
        let value = value.as_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("review {name} must be a string"),
            )
        })?;
        Ok(sanitize_review_text(value, limit))
    };
    let review_error = object
        .get("review_error")
        .map(|value| {
            value
                .as_str()
                .map(|value| sanitize_review_text(value, REVIEW_ERROR_MAX))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "review review_error must be a string",
                    )
                })
        })
        .transpose()?;
    Ok(ReviewSnapshot {
        verdict: string_field("verdict", REVIEW_VERDICT_MAX)?,
        reason: string_field("reason", REVIEW_REASON_MAX)?,
        next_step: string_field("next_step", REVIEW_NEXT_STEP_MAX)?,
        review_error,
    })
}

fn parse_optional_review(result: &Value) -> io::Result<Option<ReviewSnapshot>> {
    let object = result.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "attach result must be an object",
        )
    })?;
    if let Some(review) = object.get("review") {
        return parse_review(review).map(Some);
    }
    match object.get("session") {
        Some(Value::Object(session)) => session.get("review").map(parse_review).transpose(),
        Some(_) | None => Ok(None),
    }
}

fn parse_attach_todo(result: &Value) -> io::Result<Option<Vec<TaskItem>>> {
    let object = result.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "attach result must be an object",
        )
    })?;
    let value = object.get("todo").or_else(|| {
        object
            .get("session")
            .and_then(Value::as_object)
            .and_then(|session| session.get("todo"))
    });
    value
        .map(|value| {
            value
                .as_array()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "attach todo must be an array")
                })
                .and_then(|items| parse_todo_items(items))
        })
        .transpose()
}

fn sanitize_swarm_text(value: &str, limit: usize) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                '\u{fffd}'
            } else {
                character
            }
        })
        .take(limit)
        .collect()
}

/// Re-hydrate flat [`WireEvent`] envelope fields (`session_id`, `handle`) that
/// `WireEvent::deserialize` hoists out of flat JSON frames so typed Sub-Agents
/// vNext payloads decode losslessly after a WebSocket round-trip.
fn hydrated_subagent_payload(event: &WireEvent) -> Value {
    let mut payload = event.payload.clone();
    if let Some(object) = payload.as_object_mut() {
        object
            .entry("session_id")
            .or_insert_with(|| Value::String(event.session_id.clone()));
        if let Some(handle) = &event.handle {
            object
                .entry("handle")
                .or_insert_with(|| Value::String(handle.clone()));
        }
    }
    payload
}

/// The engine's own child-spawn facts, from the live `source: "engine"` frame or
/// the durable `subagent_spawn` row it projects. The shape is the engine's, not
/// the daemon's vNext RPC envelope: it carries the resolved caps and mode, and
/// never a vNext lease or budget.
#[derive(Debug, Clone, PartialEq)]
struct ChildSpawnRow {
    handle: String,
    name: Option<String>,
    child_session_id: Option<String>,
    task: String,
    objective: Option<String>,
    deliverable: Option<String>,
    model: Option<String>,
    mode: Option<String>,
    step_cap: Option<u32>,
    token_cap: Option<u64>,
}

/// The engine's own terminal child facts.
#[derive(Debug, Clone, PartialEq)]
struct ChildFinishRow {
    handle: String,
    status: String,
    error: Option<String>,
}

#[derive(Debug, Clone)]
enum ParsedSubagentFrame {
    Spawn(SubagentSpawnEvent),
    /// An engine-owned child spawn (B4(b4) wire projection).
    ChildSpawn(ChildSpawnRow),
    /// An engine-owned child's one terminal `subagent_finish` row.
    ChildFinish(ChildFinishRow),
    Progress(SubagentProgressEvent),
    Steer(SubagentSteerEvent),
    Report(SubagentReportEnvelope),
    LeaseReleased {
        handle: String,
        lease: TerritoryLease,
        reason: String,
    },
    Terminal {
        handle: String,
        status: String,
        reason: Option<String>,
    },
}

/// A `subagent_spawn` frame is the engine's own row exactly when it carries the
/// engine's resolved numeric `max_steps` and no vNext `lease`/`budget`. The
/// daemon's vNext envelope carries both and never `max_steps`; the engine's row
/// carries `max_steps` and neither. A frame matching neither shape takes the
/// vNext path, which refuses it with a diagnostic — a truncated envelope is
/// never silently read as an engine child.
fn is_child_spawn_row(payload: &Value) -> bool {
    payload.get("max_steps").is_some_and(Value::is_number)
        && payload.get("lease").is_none()
        && payload.get("budget").is_none()
}

/// `child_session_id` is read from the RAW payload, never the hydrated one: the
/// hydrator fills an absent `session_id` with the attached (parent) session, and
/// naming the parent as the child's journal would be a false pointer.
fn parse_child_spawn_row(payload: &Value, raw: &Value) -> io::Result<ChildSpawnRow> {
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
    };
    let handle = text("handle").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "subagent_spawn requires a non-empty handle",
        )
    })?;
    let step_cap = match payload.get("max_steps") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "subagent_spawn max_steps must be a non-negative integer",
            )
        })?),
    };
    Ok(ChildSpawnRow {
        handle,
        name: text("name"),
        child_session_id: raw
            .get("session_id")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned),
        task: text("task").unwrap_or_default(),
        objective: text("objective"),
        deliverable: text("deliverable"),
        model: text("model"),
        mode: text("mode"),
        // The engine's own cap is a u32; a value that does not fit is malformed
        // rather than silently saturated.
        step_cap: step_cap
            .map(|steps| {
                u32::try_from(steps).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "subagent_spawn max_steps exceeds the step-cap range",
                    )
                })
            })
            .transpose()?,
        token_cap: payload.get("max_tokens").and_then(Value::as_u64),
    })
}

/// The neutral word for a terminal row that did not name an outcome. It is not
/// a claim of success or failure: the row exists, so the child ended, and that
/// is all this client can say. An absent `status` is a legacy row written
/// before the runner recorded the word; a PRESENT but blank one is malformed
/// and refused.
const CHILD_FINISHED_UNSTATED: &str = "finished";

fn parse_child_finish_row(payload: &Value) -> io::Result<ChildFinishRow> {
    let handle = payload
        .get("handle")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "subagent_finish requires a non-empty handle",
            )
        })?
        .to_owned();
    let status = match payload.get("status") {
        None | Some(Value::Null) => CHILD_FINISHED_UNSTATED.to_owned(),
        Some(value) => value
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "subagent_finish status must be a non-empty string",
                )
            })?
            .to_owned(),
    };
    Ok(ChildFinishRow {
        handle,
        status,
        error: payload
            .get("error")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned),
    })
}

fn parse_subagent_frame(event: &WireEvent) -> io::Result<Option<ParsedSubagentFrame>> {
    let hydrated = hydrated_subagent_payload(event);
    match event.event.as_str() {
        EVENT_SUBAGENT_SPAWN if is_child_spawn_row(&hydrated) => Ok(Some(
            ParsedSubagentFrame::ChildSpawn(parse_child_spawn_row(&hydrated, &event.payload)?),
        )),
        EVENT_SUBAGENT_SPAWN => {
            let spawn: SubagentSpawnEvent = serde_json::from_value(hydrated).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid {EVENT_SUBAGENT_SPAWN} payload: {error}"),
                )
            })?;
            spawn.validate().map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid {EVENT_SUBAGENT_SPAWN} budget: {error}"),
                )
            })?;
            if spawn.handle.trim().is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "subagent_spawn requires a non-empty handle",
                ));
            }
            Ok(Some(ParsedSubagentFrame::Spawn(spawn)))
        }
        EVENT_SUBAGENT_PROGRESS => {
            let progress: SubagentProgressEvent =
                serde_json::from_value(hydrated).map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid {EVENT_SUBAGENT_PROGRESS} payload: {error}"),
                    )
                })?;
            if progress.handle.trim().is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "subagent_progress requires a non-empty handle",
                ));
            }
            Ok(Some(ParsedSubagentFrame::Progress(progress)))
        }
        EVENT_SUBAGENT_STEER => {
            let steer: SubagentSteerEvent = serde_json::from_value(hydrated).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid {EVENT_SUBAGENT_STEER} payload: {error}"),
                )
            })?;
            if steer.handle.trim().is_empty() || steer.steering_id.trim().is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "subagent_steer requires non-empty handle and steering_id",
                ));
            }
            Ok(Some(ParsedSubagentFrame::Steer(steer)))
        }
        EVENT_SUBAGENT_REPORT => {
            let report: SubagentReportEnvelope =
                serde_json::from_value(hydrated).map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid {EVENT_SUBAGENT_REPORT} payload: {error}"),
                    )
                })?;
            if report.handle.trim().is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "subagent_report requires a non-empty handle",
                ));
            }
            Ok(Some(ParsedSubagentFrame::Report(report)))
        }
        EVENT_SUBAGENT_LEASE_RELEASED => {
            let handle = hydrated
                .get("handle")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "subagent_lease_released requires a non-empty handle",
                    )
                })?
                .to_owned();
            let lease_value = hydrated.get("lease").cloned().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "subagent_lease_released requires lease",
                )
            })?;
            let lease: TerritoryLease = serde_json::from_value(lease_value).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid {EVENT_SUBAGENT_LEASE_RELEASED} lease: {error}"),
                )
            })?;
            let reason = hydrated
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("released")
                .to_owned();
            Ok(Some(ParsedSubagentFrame::LeaseReleased {
                handle,
                lease,
                reason,
            }))
        }
        EVENT_SUBAGENT_TERMINAL => {
            let handle = hydrated
                .get("handle")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "subagent_terminal requires a non-empty handle",
                    )
                })?
                .to_owned();
            let status = hydrated
                .get("status")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "subagent_terminal requires a non-empty status",
                    )
                })?
                .to_owned();
            let reason = hydrated
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Ok(Some(ParsedSubagentFrame::Terminal {
                handle,
                status,
                reason,
            }))
        }
        EVENT_SUBAGENT_FINISH => Ok(Some(ParsedSubagentFrame::ChildFinish(
            parse_child_finish_row(&hydrated)?,
        ))),
        _ => Ok(None),
    }
}

fn project_lease(handle: &str, lease: &TerritoryLease) -> SwarmLeaseView {
    let prefix = if lease.prefix.trim().is_empty() {
        ".".to_owned()
    } else {
        sanitize_swarm_text(&lease.prefix, SWARM_PATH_MAX)
    };
    let paths = lease
        .paths
        .iter()
        .take(8)
        .map(|path| sanitize_swarm_text(path, SWARM_PATH_MAX))
        .collect();
    SwarmLeaseView {
        handle: sanitize_swarm_text(handle, SWARM_HANDLE_MAX),
        prefix,
        paths,
        access_mode: lease.access_mode,
        issued_seq: lease.issued_seq,
        active: !lease.revoked,
        release_reason: lease.revoked.then(|| "revoked".to_owned()),
    }
}

fn upsert_swarm_lease(agent: &mut SwarmAgentView, lease: SwarmLeaseView) {
    if let Some(existing) = agent
        .leases
        .iter_mut()
        .find(|existing| existing.prefix == lease.prefix && existing.issued_seq == lease.issued_seq)
    {
        *existing = lease;
        return;
    }
    if agent.leases.len() >= SWARM_MAX_LEASES {
        // Evict the oldest inactive lease first; keep active leases truthful.
        if let Some(pos) = agent.leases.iter().position(|existing| !existing.active) {
            agent.leases.remove(pos);
        } else {
            return;
        }
    }
    agent.leases.push(lease);
}

fn ensure_swarm_agent<'a>(
    swarm: &'a mut crate::state::SwarmView,
    handle: &str,
) -> Option<&'a mut SwarmAgentView> {
    let sanitized_handle = sanitize_swarm_text(handle, SWARM_HANDLE_MAX);
    if let Some(index) = swarm
        .agents
        .iter()
        .position(|agent| agent.handle == sanitized_handle)
    {
        return swarm.agents.get_mut(index);
    }
    if swarm.agents.len() >= SWARM_MAX_AGENTS {
        if let Some(pos) = swarm.agents.iter().position(|agent| agent.terminal) {
            swarm.agents.remove(pos);
            swarm.omitted_agents = swarm.omitted_agents.saturating_add(1);
        } else {
            swarm.omitted_agents = swarm.omitted_agents.saturating_add(1);
            return None;
        }
    }
    swarm.agents.push(SwarmAgentView {
        handle: sanitized_handle,
        name: None,
        parent_handle: None,
        depth: 1,
        task: String::new(),
        objective: None,
        deliverable: None,
        model: String::new(),
        status: "running".to_owned(),
        terminal: false,
        terminal_reason: None,
        step_n: 0,
        step_cap: None,
        tokens_used: 0,
        token_cap: None,
        max_depth: None,
        max_children: None,
        mode: None,
        child_session_id: None,
        active_tool: None,
        message: None,
        blackboard_hits: None,
        leases: Vec::new(),
        steers: Vec::new(),
        report: None,
    });
    swarm.agents.last_mut()
}

fn apply_subagent_frame(frame: ParsedSubagentFrame, view: &mut ViewState) {
    match frame {
        ParsedSubagentFrame::Spawn(spawn) => {
            view.swarm.total_spawns = view.swarm.total_spawns.saturating_add(1);
            let handle = sanitize_swarm_text(&spawn.handle, SWARM_HANDLE_MAX);
            let lease_view = project_lease(&handle, &spawn.lease);
            if let Some(agent) = ensure_swarm_agent(&mut view.swarm, &handle) {
                agent.parent_handle = spawn
                    .parent_handle
                    .as_deref()
                    .filter(|parent| !parent.trim().is_empty())
                    .map(|parent| sanitize_swarm_text(parent, SWARM_HANDLE_MAX));
                agent.depth = spawn.depth.min(MAX_SWARM_DEPTH);
                agent.task = sanitize_swarm_text(&spawn.task, SWARM_TEXT_MAX);
                agent.objective = spawn
                    .objective
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX));
                agent.deliverable = spawn
                    .deliverable
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX));
                agent.model = sanitize_swarm_text(&spawn.model, SWARM_MODEL_MAX);
                agent.status = "running".to_owned();
                agent.terminal = false;
                agent.terminal_reason = None;
                agent.step_cap = Some(spawn.budget.step_cap());
                agent.token_cap = Some(spawn.budget.token_cap());
                agent.max_depth = Some(spawn.budget.max_depth());
                agent.max_children = Some(spawn.budget.max_children());
                upsert_swarm_lease(agent, lease_view);
            }
        }
        // B4(b4): an engine-owned child. The engine wrote the durable row and
        // owns the handle; there is no vNext lease or budget in this frame, so
        // only the facts the engine stated are projected. The resolved caps are
        // the child turn's own budget, and `mode` is the resolved access mode.
        ParsedSubagentFrame::ChildSpawn(spawn) => {
            view.swarm.total_spawns = view.swarm.total_spawns.saturating_add(1);
            let handle = sanitize_swarm_text(&spawn.handle, SWARM_HANDLE_MAX);
            if let Some(agent) = ensure_swarm_agent(&mut view.swarm, &handle) {
                // A live frame and the replayed durable row describe the same
                // child, so every field here is a replace, never an append.
                agent.name = spawn
                    .name
                    .as_deref()
                    .map(|value| sanitize_swarm_text(value, SWARM_HANDLE_MAX));
                agent.task = sanitize_swarm_text(&spawn.task, SWARM_TEXT_MAX);
                agent.objective = spawn
                    .objective
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX));
                agent.deliverable = spawn
                    .deliverable
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX));
                if let Some(model) = spawn.model.as_deref() {
                    agent.model = sanitize_swarm_text(model, SWARM_MODEL_MAX);
                }
                agent.mode = spawn
                    .mode
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_STATUS_MAX));
                agent.child_session_id = spawn
                    .child_session_id
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_HANDLE_MAX));
                agent.step_cap = spawn.step_cap;
                agent.token_cap = spawn.token_cap;
                agent.status = "running".to_owned();
                agent.terminal = false;
                agent.terminal_reason = None;
            }
        }
        // The engine's one terminal row for a child. `status` is the engine's
        // own word (`completed` | `failed` | `aborted`); an `error` is the
        // named cause of a non-completed terminal.
        ParsedSubagentFrame::ChildFinish(finish) => {
            let handle = sanitize_swarm_text(&finish.handle, SWARM_HANDLE_MAX);
            let status = sanitize_swarm_text(&finish.status, SWARM_STATUS_MAX);
            let error = finish
                .error
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX));
            if let Some(agent) = ensure_swarm_agent(&mut view.swarm, &handle) {
                agent.status = status;
                agent.terminal = true;
                agent.terminal_reason = error;
                agent.active_tool = None;
            }
        }
        ParsedSubagentFrame::Progress(progress) => {
            let handle = sanitize_swarm_text(&progress.handle, SWARM_HANDLE_MAX);
            if let Some(agent) = ensure_swarm_agent(&mut view.swarm, &handle) {
                agent.step_n = progress.step_n;
                agent.tokens_used = progress.tokens_used;
                let status = sanitize_swarm_text(&progress.status, SWARM_STATUS_MAX);
                if !status.trim().is_empty() {
                    agent.status = status;
                }
                agent.message = progress
                    .message
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX));
                agent.active_tool = progress
                    .active_tool
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_STATUS_MAX));
                if let Some(hits) = progress.blackboard_hits {
                    agent.blackboard_hits = Some(hits);
                }
            }
        }
        ParsedSubagentFrame::Steer(steer) => {
            view.swarm.total_steers = view.swarm.total_steers.saturating_add(1);
            let handle = sanitize_swarm_text(&steer.handle, SWARM_HANDLE_MAX);
            if let Some(agent) = ensure_swarm_agent(&mut view.swarm, &handle) {
                let record = SwarmSteerView {
                    steering_id: sanitize_swarm_text(&steer.steering_id, SWARM_HANDLE_MAX),
                    action: steer.action,
                    seam: steer.seam,
                    instruction: steer
                        .instruction
                        .as_deref()
                        .filter(|value| !value.trim().is_empty())
                        .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX)),
                    journal_seq: steer.journal_seq,
                };
                if let Some(existing) = agent
                    .steers
                    .iter_mut()
                    .find(|existing| existing.steering_id == record.steering_id)
                {
                    *existing = record;
                } else {
                    if agent.steers.len() >= SWARM_MAX_STEERS_PER_AGENT {
                        agent.steers.remove(0);
                    }
                    agent.steers.push(record);
                }
            }
        }
        ParsedSubagentFrame::Report(report) => {
            view.swarm.total_reports = view.swarm.total_reports.saturating_add(1);
            let handle = sanitize_swarm_text(&report.handle, SWARM_HANDLE_MAX);
            let (ref_verified, ref_unverified) = report.evidence_tally();
            let verified_count = report.verified_count.max(ref_verified);
            let unverified_count = report.unverified_count.max(ref_unverified);
            let open_questions = report
                .sections
                .open_questions
                .iter()
                .take(SWARM_MAX_OPEN_QUESTIONS)
                .map(|question| sanitize_swarm_text(question, SWARM_TEXT_MAX))
                .collect();
            let report_view = SwarmReportView {
                answer: sanitize_swarm_text(&report.sections.answer, SWARM_ANSWER_MAX),
                confidence: report.sections.confidence,
                confidence_note: report
                    .sections
                    .confidence_note
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX)),
                verified_count,
                unverified_count,
                evidence_ref_count: report.evidence_refs.len(),
                report_ok: report.report_ok,
                report_path: report
                    .report_path
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_PATH_MAX)),
                error: report
                    .error
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX)),
                open_questions,
            };
            if let Some(agent) = ensure_swarm_agent(&mut view.swarm, &handle) {
                agent.status = if report_view.report_ok {
                    "completed".to_owned()
                } else {
                    "failed".to_owned()
                };
                agent.terminal = true;
                agent.active_tool = None;
                agent.report = Some(report_view);
            }
            view.swarm.clear_active_leases(&handle, "completed");
        }
        ParsedSubagentFrame::LeaseReleased {
            handle,
            lease,
            reason,
        } => {
            let handle = sanitize_swarm_text(&handle, SWARM_HANDLE_MAX);
            let reason = sanitize_swarm_text(&reason, SWARM_STATUS_MAX);
            let released_prefix = if lease.prefix.trim().is_empty() {
                ".".to_owned()
            } else {
                sanitize_swarm_text(&lease.prefix, SWARM_PATH_MAX)
            };
            if let Some(agent) = view.swarm.agent_mut(&handle) {
                let mut matched = false;
                for existing in &mut agent.leases {
                    if existing.prefix == released_prefix
                        && (existing.issued_seq == lease.issued_seq || lease.issued_seq == 0)
                    {
                        existing.active = false;
                        existing.release_reason = Some(reason.clone());
                        matched = true;
                    }
                }
                if !matched {
                    let mut lease_view = project_lease(&handle, &lease);
                    lease_view.active = false;
                    lease_view.release_reason = Some(reason);
                    upsert_swarm_lease(agent, lease_view);
                }
            }
        }
        ParsedSubagentFrame::Terminal {
            handle,
            status,
            reason,
        } => {
            let handle = sanitize_swarm_text(&handle, SWARM_HANDLE_MAX);
            let status = sanitize_swarm_text(&status, SWARM_STATUS_MAX);
            let reason_clean = reason
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .map(|value| sanitize_swarm_text(value, SWARM_TEXT_MAX));
            if let Some(agent) = ensure_swarm_agent(&mut view.swarm, &handle) {
                agent.status = status.clone();
                agent.terminal = true;
                agent.terminal_reason = reason_clean.clone();
                agent.active_tool = None;
            }
            let release_reason = reason_clean.unwrap_or(status);
            view.swarm.clear_active_leases(&handle, &release_reason);
        }
    }
    view.sync_inspector_swarm();
}

// ── DeepThink vNext projection ──────────────────────────────────────────────

fn sanitize_dt_text(value: &str, max: usize) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn dt_str(object: &serde_json::Map<String, Value>, keys: &[&str], max: usize) -> Option<String> {
    for key in keys {
        if let Some(text) = object.get(*key).and_then(Value::as_str) {
            let clean = sanitize_dt_text(text, max);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn dt_u64(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            if let Some(number) = value.as_u64() {
                return Some(number);
            }
            if let Some(number) = value.as_i64().filter(|n| *n >= 0) {
                return Some(number as u64);
            }
        }
    }
    None
}

fn dt_u32(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<u32> {
    dt_u64(object, keys).and_then(|value| u32::try_from(value).ok())
}

fn dt_bool(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<bool> {
    for key in keys {
        if let Some(flag) = object.get(*key).and_then(Value::as_bool) {
            return Some(flag);
        }
    }
    None
}

/// Extract `[E:sha256:...]` provenance pointers embedded in arbitrary text.
fn extract_provenance_pointers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("[E:sha256:") {
        let candidate = &rest[start..];
        let Some(end) = candidate.find(']') else {
            break;
        };
        let pointer = sanitize_dt_text(&candidate[..=end], DT_POINTER_MAX);
        if pointer.len() > "[E:sha256:]".len() && !out.contains(&pointer) {
            out.push(pointer);
        }
        rest = &candidate[end + 1..];
    }
    out
}

fn collect_provenance_from_value(
    value: &Value,
    default_source: Option<&str>,
    verified: bool,
    out: &mut Vec<DeepThinkProvenanceRef>,
) {
    match value {
        Value::String(text) => {
            let trimmed = sanitize_dt_text(text, DT_POINTER_MAX);
            if trimmed.starts_with("[E:sha256:") && trimmed.ends_with(']') {
                out.push(DeepThinkProvenanceRef {
                    pointer: trimmed,
                    source: default_source.map(|s| sanitize_dt_text(s, DT_PATH_MAX)),
                    verified,
                });
            } else {
                for pointer in extract_provenance_pointers(&trimmed) {
                    out.push(DeepThinkProvenanceRef {
                        pointer,
                        source: default_source.map(|s| sanitize_dt_text(s, DT_PATH_MAX)),
                        verified,
                    });
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter().take(DT_MAX_PROVENANCE) {
                collect_provenance_from_value(item, default_source, verified, out);
            }
        }
        Value::Object(map) => {
            let ptr = dt_str(map, &["pointer", "provenance", "ref", "id"], DT_POINTER_MAX).or_else(
                || {
                    dt_str(map, &["sha256", "digest", "hash"], DT_POINTER_MAX).map(|hash| {
                        if hash.starts_with("[E:") {
                            hash
                        } else {
                            format!("[E:sha256:{hash}]")
                        }
                    })
                },
            );
            if let Some(pointer) = ptr {
                let source = dt_str(map, &["source", "path", "uri", "file"], DT_PATH_MAX)
                    .or_else(|| default_source.map(|s| sanitize_dt_text(s, DT_PATH_MAX)));
                let item_verified = dt_bool(map, &["verified", "ok"]).unwrap_or(verified);
                out.push(DeepThinkProvenanceRef {
                    pointer,
                    source,
                    verified: item_verified,
                });
            }
        }
        _ => {}
    }
}

fn extract_object_provenance(
    object: &serde_json::Map<String, Value>,
    default_source: Option<&str>,
    default_verified: bool,
) -> Vec<DeepThinkProvenanceRef> {
    let mut out = Vec::new();
    for key in [
        "provenance",
        "provenance_refs",
        "citations",
        "evidence",
        "evidence_refs",
    ] {
        if let Some(value) = object.get(key) {
            collect_provenance_from_value(value, default_source, default_verified, &mut out);
        }
    }
    for key in [
        "claim",
        "summary",
        "why",
        "log",
        "note",
        "statement",
        "text",
    ] {
        if let Some(text) = object.get(key).and_then(Value::as_str) {
            for pointer in extract_provenance_pointers(text) {
                out.push(DeepThinkProvenanceRef {
                    pointer,
                    source: default_source.map(|s| sanitize_dt_text(s, DT_PATH_MAX)),
                    verified: default_verified,
                });
            }
        }
    }
    out
}

fn is_deepthink_event(kind: &str) -> bool {
    matches!(
        kind,
        EVENT_DT_ROUTE
            | EVENT_DT_PHASE
            | EVENT_DT_CANDIDATE
            | EVENT_DT_PROBE
            | EVENT_DT_CRITIQUE
            | EVENT_DT_SCORE
            | EVENT_DT_SCRATCH
            | EVENT_DT_NULLSPACE
            | EVENT_DT_BUDGET
            | EVENT_DT_VERIFY
            | EVENT_DT_LEMMA
            | EVENT_DT_DIVERSIFY
            | EVENT_DT_REVISE
    )
}

#[derive(Debug, Clone)]
enum ParsedDeepThinkFrame {
    Route {
        run_id: Option<String>,
        depth: Option<DeepThinkDepth>,
        domain: Option<String>,
        effort: Option<String>,
        stakes: Option<String>,
        probes_allowed: Option<u64>,
        seconds_allowed: Option<u64>,
    },
    Phase {
        run_id: Option<String>,
        phase: Option<DeepThinkPhase>,
        depth: Option<DeepThinkDepth>,
        probes_allowed: Option<u64>,
        seconds_allowed: Option<u64>,
        quota_note: Option<String>,
    },
    Candidate {
        run_id: Option<String>,
        candidate: DeepThinkCandidateView,
        provenance: Vec<DeepThinkProvenanceRef>,
    },
    Probe {
        run_id: Option<String>,
        probe: DeepThinkProbeView,
        provenance: Vec<DeepThinkProvenanceRef>,
    },
    Critique {
        run_id: Option<String>,
        critique: DeepThinkCritiqueView,
        provenance: Vec<DeepThinkProvenanceRef>,
    },
    Score {
        run_id: Option<String>,
        converged: Option<bool>,
        survivors: Option<u64>,
        killed_by_probe: Option<u64>,
        summary: Option<String>,
        provenance: Vec<DeepThinkProvenanceRef>,
    },
    Scratch {
        run_id: Option<String>,
        scratch: DeepThinkScratchRef,
        provenance: Vec<DeepThinkProvenanceRef>,
    },
    Nullspace {
        run_id: Option<String>,
        entry: DeepThinkNullspaceEntry,
    },
    Budget {
        run_id: Option<String>,
        probes_used: Option<u64>,
        probes_allowed: Option<u64>,
        seconds_elapsed: Option<u64>,
        seconds_allowed: Option<u64>,
        tokens_used: Option<u64>,
        token_cap: Option<u64>,
        independent_sources: Option<u32>,
        total_sources: Option<u32>,
        quota_note: Option<String>,
    },
    Auxiliary {
        run_id: Option<String>,
        phase: Option<DeepThinkPhase>,
        provenance: Vec<DeepThinkProvenanceRef>,
        independent_sources: Option<u32>,
        total_sources: Option<u32>,
    },
}

fn parse_deepthink_frame(event: &WireEvent) -> io::Result<Option<ParsedDeepThinkFrame>> {
    if !is_deepthink_event(event.event.as_str()) {
        return Ok(None);
    }
    let object = event.payload.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} payload must be a JSON object", event.event),
        )
    })?;
    let run_id = dt_str(object, &["run", "run_id"], DT_ID_MAX);
    let parse_depth_field = |map: &serde_json::Map<String, Value>| -> Option<DeepThinkDepth> {
        for key in ["depth", "regime", "budget_class", "budget", "effort"] {
            if let Some(raw) = map.get(key).and_then(Value::as_str) {
                if let Some(depth) = DeepThinkDepth::parse(raw) {
                    return Some(depth);
                }
            }
            if let Some(num) = map.get(key).and_then(Value::as_u64) {
                let tag = format!("D{num}");
                if let Some(depth) = DeepThinkDepth::parse(&tag) {
                    return Some(depth);
                }
            }
        }
        None
    };

    match event.event.as_str() {
        EVENT_DT_ROUTE => Ok(Some(ParsedDeepThinkFrame::Route {
            run_id,
            depth: parse_depth_field(object),
            domain: dt_str(object, &["domain"], DT_TAG_MAX),
            effort: dt_str(object, &["effort"], DT_TAG_MAX),
            stakes: dt_str(object, &["stakes"], DT_TAG_MAX),
            probes_allowed: dt_u64(object, &["probes_allowed"]),
            seconds_allowed: dt_u64(object, &["seconds_allowed"]),
        })),
        EVENT_DT_PHASE => {
            let phase = object
                .get("phase")
                .and_then(Value::as_str)
                .and_then(DeepThinkPhase::parse);
            Ok(Some(ParsedDeepThinkFrame::Phase {
                run_id,
                phase,
                depth: parse_depth_field(object),
                probes_allowed: dt_u64(object, &["probes_allowed"]),
                seconds_allowed: dt_u64(object, &["seconds_allowed"]),
                quota_note: dt_str(object, &["quota_note"], DT_TEXT_MAX),
            }))
        }
        EVENT_DT_CANDIDATE => {
            let cid =
                dt_str(object, &["cid", "hypothesis_id", "id"], DT_ID_MAX).unwrap_or_else(|| {
                    format!("cand-{}", event.event_n.or(event.journal_n).unwrap_or(0))
                });
            let claim = dt_str(
                object,
                &["claim", "hypothesis", "summary", "text"],
                DT_TEXT_MAX,
            )
            .unwrap_or_else(|| cid.clone());
            let status = dt_str(object, &["status", "state"], DT_TAG_MAX)
                .unwrap_or_else(|| "proposed".to_owned());
            let lower = status.to_ascii_lowercase();
            let dead = dt_bool(object, &["dead", "falsified", "killed"]).unwrap_or_else(|| {
                matches!(
                    lower.as_str(),
                    "dead" | "falsified" | "killed" | "refuted" | "disqualified" | "rejected"
                ) || claim.starts_with("DEAD:")
            });
            let falsifier = dt_str(object, &["falsifier", "predicts"], DT_TEXT_MAX);
            let reason = dt_str(object, &["why", "reason"], DT_TEXT_MAX);
            let provenance = extract_object_provenance(object, Some(&cid), !dead);
            Ok(Some(ParsedDeepThinkFrame::Candidate {
                run_id,
                candidate: DeepThinkCandidateView {
                    cid,
                    claim,
                    status,
                    falsifier,
                    dead,
                    reason,
                },
                provenance,
            }))
        }
        EVENT_DT_PROBE => {
            let cid = dt_str(object, &["cid", "hypothesis", "hypothesis_id"], DT_ID_MAX);
            let probe_id =
                dt_str(object, &["probe_id", "id", "fp"], DT_ID_MAX).unwrap_or_else(|| {
                    cid.clone().unwrap_or_else(|| {
                        format!("probe-{}", event.event_n.or(event.journal_n).unwrap_or(0))
                    })
                });
            let verdict =
                if let Some(raw) = dt_str(object, &["verdict", "status", "outcome"], DT_TAG_MAX) {
                    DeepThinkProbeVerdict::parse(&raw)
                } else if let Some(accepted) = dt_bool(object, &["accepted"]) {
                    if accepted {
                        DeepThinkProbeVerdict::Pass
                    } else {
                        DeepThinkProbeVerdict::Falsified
                    }
                } else {
                    DeepThinkProbeVerdict::InDoubt
                };
            let summary = dt_str(
                object,
                &["summary", "why", "log", "claim", "fp", "attempt"],
                DT_TEXT_MAX,
            )
            .unwrap_or_else(|| format!("probe {}", probe_id));
            let mut provenance = extract_object_provenance(
                object,
                cid.as_deref().or(Some(probe_id.as_str())),
                verdict == DeepThinkProbeVerdict::Pass,
            );
            if let Some(digest) =
                dt_str(object, &["code_digest", "sha256", "digest"], DT_POINTER_MAX)
            {
                let ptr = if digest.starts_with("[E:") {
                    digest
                } else {
                    format!("[E:sha256:{digest}]")
                };
                if !provenance.iter().any(|p| p.pointer == ptr) {
                    provenance.push(DeepThinkProvenanceRef {
                        pointer: ptr,
                        source: cid.clone().or_else(|| Some(probe_id.clone())),
                        verified: verdict == DeepThinkProbeVerdict::Pass,
                    });
                }
            }
            let primary_prov = provenance.first().map(|p| p.pointer.clone());
            let independent_sources = dt_u32(
                object,
                &[
                    "independent_sources",
                    "minhash_independent",
                    "unique_sources",
                ],
            );
            let total_sources = dt_u32(object, &["total_sources", "sources_total", "source_count"]);
            Ok(Some(ParsedDeepThinkFrame::Probe {
                run_id,
                probe: DeepThinkProbeView {
                    probe_id,
                    cid,
                    verdict,
                    summary,
                    provenance: primary_prov,
                    independent_sources,
                    total_sources,
                },
                provenance,
            }))
        }
        EVENT_DT_CRITIQUE => {
            let critique_id =
                dt_str(object, &["critique_id", "id"], DT_ID_MAX).unwrap_or_else(|| {
                    format!("crit-{}", event.event_n.or(event.journal_n).unwrap_or(0))
                });
            let target_cid = dt_str(object, &["cid", "target", "hypothesis"], DT_ID_MAX);
            let severity = dt_str(object, &["severity", "verdict", "status"], DT_TAG_MAX);
            let note = dt_str(
                object,
                &["note", "critique", "reason", "why", "text", "flaw"],
                DT_TEXT_MAX,
            )
            .unwrap_or_else(|| "critique recorded".to_owned());
            let kills_branch = dt_bool(
                object,
                &["kills_branch", "falsified", "dead", "disqualified"],
            )
            .unwrap_or_else(|| {
                severity
                    .as_deref()
                    .map(|s| s.to_ascii_lowercase())
                    .is_some_and(|s| {
                        matches!(s.as_str(), "fatal" | "dead" | "falsified" | "disqualified")
                    })
                    || note.starts_with("DEAD:")
            });
            let provenance = extract_object_provenance(object, target_cid.as_deref(), false);
            Ok(Some(ParsedDeepThinkFrame::Critique {
                run_id,
                critique: DeepThinkCritiqueView {
                    critique_id,
                    target_cid,
                    severity,
                    note,
                    kills_branch,
                },
                provenance,
            }))
        }
        EVENT_DT_SCORE => {
            let converged = dt_bool(object, &["converged", "ok", "passed"]);
            let survivors = dt_u64(object, &["survivors"]);
            let killed_by_probe = dt_u64(object, &["killed_by_probe", "killed", "falsified"]);
            let summary = dt_str(
                object,
                &["summary", "verdict", "reason", "note"],
                DT_TEXT_MAX,
            );
            let provenance = extract_object_provenance(object, Some("synthesis"), true);
            Ok(Some(ParsedDeepThinkFrame::Score {
                run_id,
                converged,
                survivors,
                killed_by_probe,
                summary,
                provenance,
            }))
        }
        EVENT_DT_SCRATCH => {
            let path = dt_str(object, &["path", "rel_path", "file", "ref"], DT_PATH_MAX)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "dt_scratch requires a non-empty path",
                    )
                })?;
            let digest = dt_str(
                object,
                &["digest", "blake2b", "sha256", "cas_hash"],
                DT_POINTER_MAX,
            );
            let bytes = dt_u64(object, &["bytes", "size"]);
            let note = dt_str(object, &["note", "summary", "purpose"], DT_TEXT_MAX);
            let mut provenance = extract_object_provenance(object, Some(&path), true);
            if let Some(sha) = dt_str(object, &["sha256"], DT_POINTER_MAX) {
                let ptr = if sha.starts_with("[E:") {
                    sha
                } else {
                    format!("[E:sha256:{sha}]")
                };
                if !provenance.iter().any(|p| p.pointer == ptr) {
                    provenance.push(DeepThinkProvenanceRef {
                        pointer: ptr,
                        source: Some(path.clone()),
                        verified: true,
                    });
                }
            }
            Ok(Some(ParsedDeepThinkFrame::Scratch {
                run_id,
                scratch: DeepThinkScratchRef {
                    path,
                    digest,
                    bytes,
                    note,
                },
                provenance,
            }))
        }
        EVENT_DT_NULLSPACE => {
            let tag = dt_str(object, &["tag", "label", "kind", "id"], DT_TAG_MAX)
                .unwrap_or_else(|| "omitted".to_owned());
            let branch = dt_str(object, &["branch", "cid", "scope"], DT_ID_MAX);
            let reason = dt_str(
                object,
                &["reason", "omission", "why", "note", "text"],
                DT_TEXT_MAX,
            )
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "dt_nullspace requires a non-empty reason or omission text",
                )
            })?;
            Ok(Some(ParsedDeepThinkFrame::Nullspace {
                run_id,
                entry: DeepThinkNullspaceEntry {
                    tag,
                    branch,
                    reason,
                },
            }))
        }
        EVENT_DT_BUDGET => Ok(Some(ParsedDeepThinkFrame::Budget {
            run_id,
            probes_used: dt_u64(object, &["probes_used"]),
            probes_allowed: dt_u64(object, &["probes_allowed"]),
            seconds_elapsed: dt_u64(object, &["seconds_elapsed", "elapsed_s"]),
            seconds_allowed: dt_u64(object, &["seconds_allowed"]),
            tokens_used: dt_u64(object, &["tokens_used"]),
            token_cap: dt_u64(object, &["token_cap", "tokens_allowed"]),
            independent_sources: dt_u32(
                object,
                &[
                    "independent_sources",
                    "minhash_independent",
                    "unique_sources",
                ],
            ),
            total_sources: dt_u32(object, &["total_sources", "sources_total", "source_count"]),
            quota_note: dt_str(object, &["quota_note", "reason", "note"], DT_TEXT_MAX),
        })),
        EVENT_DT_VERIFY | EVENT_DT_LEMMA | EVENT_DT_DIVERSIFY | EVENT_DT_REVISE => {
            let implied_phase = match event.event.as_str() {
                EVENT_DT_VERIFY => Some(DeepThinkPhase::Research),
                EVENT_DT_DIVERSIFY => Some(DeepThinkPhase::Imagine),
                EVENT_DT_REVISE => Some(DeepThinkPhase::Synthesize),
                _ => None,
            };
            let provenance = extract_object_provenance(object, Some(event.event.as_str()), true);
            let independent_sources = dt_u32(
                object,
                &[
                    "independent_sources",
                    "minhash_independent",
                    "unique_sources",
                ],
            );
            let total_sources = dt_u32(object, &["total_sources", "sources_total", "source_count"]);
            Ok(Some(ParsedDeepThinkFrame::Auxiliary {
                run_id,
                phase: implied_phase,
                provenance,
                independent_sources,
                total_sources,
            }))
        }
        _ => Ok(None),
    }
}

fn push_bounded<T>(vec: &mut Vec<T>, item: T, cap: usize, omitted: &mut usize) {
    if vec.len() >= cap {
        vec.remove(0);
        *omitted = omitted.saturating_add(1);
    }
    vec.push(item);
}

fn upsert_provenance(view: &mut crate::state::DeepThinkView, items: Vec<DeepThinkProvenanceRef>) {
    for item in items {
        if let Some(existing) = view
            .provenance
            .iter_mut()
            .find(|existing| existing.pointer == item.pointer)
        {
            if item.source.is_some() {
                existing.source = item.source;
            }
            existing.verified = existing.verified || item.verified;
        } else {
            push_bounded(
                &mut view.provenance,
                item,
                DT_MAX_PROVENANCE,
                &mut view.omitted_items,
            );
        }
    }
}

fn apply_deepthink_frame(
    frame: ParsedDeepThinkFrame,
    identity: &str,
    view: &mut ViewState,
    theme: &Theme,
) {
    view.deepthink.total_events = view.deepthink.total_events.saturating_add(1);
    match frame {
        ParsedDeepThinkFrame::Route {
            run_id,
            depth,
            domain,
            effort,
            stakes,
            probes_allowed,
            seconds_allowed,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            if let Some(depth) = depth {
                view.deepthink.depth = Some(depth);
            }
            if let Some(domain) = domain {
                view.deepthink.domain = Some(domain);
            }
            if let Some(effort) = effort {
                view.deepthink.effort = Some(effort);
            }
            if let Some(stakes) = stakes {
                view.deepthink.stakes = Some(stakes);
            }
            if let Some(allowed) = probes_allowed {
                view.deepthink.budget.probes_allowed = Some(allowed);
            }
            if let Some(allowed) = seconds_allowed {
                view.deepthink.budget.seconds_allowed = Some(allowed);
            }
            if view.deepthink.phase.is_none() {
                view.deepthink.phase = Some(DeepThinkPhase::Frame);
            }
            view.deepthink.closed = false;
        }
        ParsedDeepThinkFrame::Phase {
            run_id,
            phase,
            depth,
            probes_allowed,
            seconds_allowed,
            quota_note,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            if let Some(phase) = phase {
                view.deepthink.phase = Some(phase);
            }
            if let Some(depth) = depth {
                view.deepthink.depth = Some(depth);
            }
            if let Some(allowed) = probes_allowed {
                view.deepthink.budget.probes_allowed = Some(allowed);
            }
            if let Some(allowed) = seconds_allowed {
                view.deepthink.budget.seconds_allowed = Some(allowed);
            }
            if let Some(note) = quota_note {
                view.deepthink.budget.quota_note = Some(note);
            }
        }
        ParsedDeepThinkFrame::Candidate {
            run_id,
            candidate,
            provenance,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            if view.deepthink.phase.is_none() {
                view.deepthink.phase = Some(DeepThinkPhase::Imagine);
            }
            upsert_provenance(&mut view.deepthink, provenance);
            if let Some(existing) = view
                .deepthink
                .candidates
                .iter_mut()
                .find(|existing| existing.cid == candidate.cid)
            {
                *existing = candidate;
            } else {
                push_bounded(
                    &mut view.deepthink.candidates,
                    candidate,
                    DT_MAX_CANDIDATES,
                    &mut view.deepthink.omitted_items,
                );
            }
        }
        ParsedDeepThinkFrame::Probe {
            run_id,
            probe,
            provenance,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            view.deepthink.phase = Some(DeepThinkPhase::Falsify);
            view.deepthink.budget.probes_used = view.deepthink.budget.probes_used.saturating_add(1);
            if let (Some(ind), Some(tot)) = (probe.independent_sources, probe.total_sources) {
                view.deepthink.budget.independent_sources = Some(ind);
                view.deepthink.budget.total_sources = Some(tot);
            }
            upsert_provenance(&mut view.deepthink, provenance);

            // Propagate falsification to matching candidate branch.
            if probe.verdict == DeepThinkProbeVerdict::Falsified {
                if let Some(cid) = probe.cid.as_deref() {
                    if let Some(cand) = view
                        .deepthink
                        .candidates
                        .iter_mut()
                        .find(|cand| cand.cid == cid)
                    {
                        cand.dead = true;
                        cand.status = "falsified".to_owned();
                        cand.reason = Some(probe.summary.clone());
                    }
                }
            }

            // Paint a clean semantic M3E activity card (never `!` unknown warning).
            let mut label = format!("dt_probe {}", probe.probe_id);
            if let (Some(ind), Some(tot)) = (probe.independent_sources, probe.total_sources) {
                label.push_str(&format!(" [sources:{ind}/{tot}]"));
            }
            let mut body = probe.summary.clone();
            if let Some(ptr) = probe.provenance.as_deref() {
                if !body.contains(ptr) {
                    body.push_str("  ");
                    body.push_str(ptr);
                }
            }
            let status = probe.verdict.as_str();
            let entry_id = format!("dt-probe:{}:{identity}", probe.probe_id);
            if let Some(existing) = view
                .deepthink
                .probes
                .iter_mut()
                .find(|existing| existing.probe_id == probe.probe_id)
            {
                *existing = probe;
            } else {
                push_bounded(
                    &mut view.deepthink.probes,
                    probe,
                    DT_MAX_PROBES,
                    &mut view.deepthink.omitted_items,
                );
            }
            view.push_activity_with_projection(
                entry_id, '>', body, status, None, None, None, theme,
            );
            if let Some(entry) = view
                .entries
                .iter_mut()
                .rev()
                .find(|entry| entry.id.starts_with("dt-probe:"))
            {
                entry.label = Some(label);
            }
            view.recompute_layout(theme);
        }
        ParsedDeepThinkFrame::Critique {
            run_id,
            critique,
            provenance,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            upsert_provenance(&mut view.deepthink, provenance);
            if critique.kills_branch {
                if let Some(cid) = critique.target_cid.as_deref() {
                    if let Some(cand) = view
                        .deepthink
                        .candidates
                        .iter_mut()
                        .find(|cand| cand.cid == cid)
                    {
                        cand.dead = true;
                        cand.status = "disqualified".to_owned();
                        cand.reason = Some(critique.note.clone());
                    }
                }
            }
            push_bounded(
                &mut view.deepthink.critiques,
                critique,
                DT_MAX_CRITIQUES,
                &mut view.deepthink.omitted_items,
            );
        }
        ParsedDeepThinkFrame::Score {
            run_id,
            converged,
            survivors,
            killed_by_probe,
            summary,
            provenance,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            view.deepthink.phase = Some(DeepThinkPhase::Synthesize);
            view.deepthink.closed = true;
            if converged.is_some() {
                view.deepthink.converged = converged;
            }
            if survivors.is_some() {
                view.deepthink.survivors = survivors;
            }
            if killed_by_probe.is_some() {
                view.deepthink.killed_by_probe = killed_by_probe;
            }
            if summary.is_some() {
                view.deepthink.score_summary = summary;
            }
            upsert_provenance(&mut view.deepthink, provenance);
        }
        ParsedDeepThinkFrame::Scratch {
            run_id,
            scratch,
            provenance,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            upsert_provenance(&mut view.deepthink, provenance);
            let label = format!("dt_scratch {}", scratch.path);
            let mut body_parts = Vec::new();
            if let Some(digest) = scratch.digest.as_deref() {
                body_parts.push(format!("cas {digest}"));
            }
            if let Some(bytes) = scratch.bytes {
                body_parts.push(format!("{bytes} B"));
            }
            if let Some(note) = scratch.note.as_deref() {
                body_parts.push(note.to_owned());
            }
            let body = if body_parts.is_empty() {
                scratch.path.clone()
            } else {
                body_parts.join(" · ")
            };
            let entry_id = format!("dt-scratch:{identity}");
            if let Some(existing) = view
                .deepthink
                .scratch_refs
                .iter_mut()
                .find(|existing| existing.path == scratch.path)
            {
                *existing = scratch;
            } else {
                push_bounded(
                    &mut view.deepthink.scratch_refs,
                    scratch,
                    DT_MAX_SCRATCH_REFS,
                    &mut view.deepthink.omitted_items,
                );
            }
            view.push_activity_with_projection(
                entry_id.clone(),
                '>',
                body,
                "snapshot",
                None,
                None,
                None,
                theme,
            );
            if let Some(entry) = view.entries.iter_mut().rev().find(|e| e.id == entry_id) {
                entry.label = Some(label);
            }
            view.recompute_layout(theme);
        }
        ParsedDeepThinkFrame::Nullspace { run_id, entry } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            if !view.deepthink.nullspace.iter().any(|existing| {
                existing.tag == entry.tag
                    && existing.branch == entry.branch
                    && existing.reason == entry.reason
            }) {
                push_bounded(
                    &mut view.deepthink.nullspace,
                    entry,
                    DT_MAX_NULLSPACE,
                    &mut view.deepthink.omitted_items,
                );
            }
        }
        ParsedDeepThinkFrame::Budget {
            run_id,
            probes_used,
            probes_allowed,
            seconds_elapsed,
            seconds_allowed,
            tokens_used,
            token_cap,
            independent_sources,
            total_sources,
            quota_note,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            if let Some(used) = probes_used {
                view.deepthink.budget.probes_used = used;
            }
            if let Some(allowed) = probes_allowed {
                view.deepthink.budget.probes_allowed = Some(allowed);
            }
            if let Some(elapsed) = seconds_elapsed {
                view.deepthink.budget.seconds_elapsed = Some(elapsed);
            }
            if let Some(allowed) = seconds_allowed {
                view.deepthink.budget.seconds_allowed = Some(allowed);
            }
            if let Some(tokens) = tokens_used {
                view.deepthink.budget.tokens_used = Some(tokens);
            }
            if let Some(cap) = token_cap {
                view.deepthink.budget.token_cap = Some(cap);
            }
            if let Some(ind) = independent_sources {
                view.deepthink.budget.independent_sources = Some(ind);
            }
            if let Some(tot) = total_sources {
                view.deepthink.budget.total_sources = Some(tot);
            }
            if let Some(note) = quota_note {
                view.deepthink.budget.quota_note = Some(note);
            }
        }
        ParsedDeepThinkFrame::Auxiliary {
            run_id,
            phase,
            provenance,
            independent_sources,
            total_sources,
        } => {
            if let Some(run_id) = run_id {
                view.deepthink.run_id = Some(run_id);
            }
            if let Some(phase) = phase {
                view.deepthink.phase = Some(phase);
            }
            if let Some(ind) = independent_sources {
                view.deepthink.budget.independent_sources = Some(ind);
            }
            if let Some(tot) = total_sources {
                view.deepthink.budget.total_sources = Some(tot);
            }
            upsert_provenance(&mut view.deepthink, provenance);
        }
    }
    view.sync_inspector_deepthink();
}

/// Presentation inputs for one timed tool card. All cards in a frame can
/// share the same monotonic sample. Width excludes the transcript gutter.
#[doc(hidden)]
pub struct ToolCardFrame<'a> {
    pub theme: &'a Theme,
    pub glyph: GlyphTier,
    pub width: usize,
    pub expanded: bool,
    pub now: Instant,
    pub ambient_motion: bool,
    pub deterministic: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ToolCardSample {
    pub seconds: u64,
    pub phase: Option<usize>,
    pub next_change: Option<Instant>,
}

enum ModelConfirmation {
    Ack,
    Meta {
        context_boundary: Option<u64>,
        composer_aware: bool,
    },
}

/// One in-doubt `write`/`edit` the daemon requires an operator decision for
/// before it accepts `recover` (`applied` | `not_applied` | `unknown`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InDoubtCall {
    pub call_id: String,
    pub tool: String,
}

/// Reasoning of one response, with the prefix the journal has confirmed.
#[derive(Debug, Default)]
struct ThinkingStream {
    text: String,
    confirmed: usize,
    /// Last socket frame covered by a journal group.
    through: Option<u64>,
}

#[derive(Debug, Default)]
pub struct ProjectionReducer {
    seen: HashSet<String>,
    assistant_text: String,
    assistant_open: bool,
    /// Last socket delta incorporated into the open response. A spooled
    /// group carries its final socket position as well as a journal cursor.
    assistant_delta_n: Option<u64>,
    /// Whether this turn has materialized an assistant response.  This is
    /// separate from `assistant_open`: a committed/complete stream is still
    /// the response that an authoritative `turn_end.reply` must reconcile.
    assistant_seen_in_turn: bool,
    assistant_entry_id: Option<String>,
    /// Bounds the cumulative live commit to the current turn's speech.
    turn_entry_start: usize,
    /// Prose of this turn removed by `/clear`. The live commit repeats it.
    cleared_prose: String,
    thinking_streams: HashMap<String, ThinkingStream>,
    /// Live notes of this turn whose journal copy has not been seen yet.
    live_notes: Vec<String>,
    /// Older streams may lack provider request IDs. Each tool boundary
    /// still separates the next answer from its earlier announcement.
    after_tool: Option<String>,
    /// Full live tails can repeat even when the next replay suffix is empty.
    /// Older text is either durable or belongs to a superseded request.
    text_spool_floor: Option<u64>,
    turn_terminal: bool,
    /// A terminal error seals the stream before the daemon sends turn_end.
    /// Only turn_end carries the stop reason for the one-shot notification.
    turn_end_seen: bool,
    /// Receipt-scoped response identity for unsequenced legacy streams. This is
    /// local projection state only; it is never emitted as a daemon ID.
    local_response_anchor: Option<String>,
    current_turn_id: Option<String>,
    /// Highest live transport position accepted for a turn boundary. Replay
    /// journal positions belong to a separate sequence domain and never seed it.
    turn_start_event_n: Option<u64>,
    current_user_text: Option<String>,
    /// Original journal row, latest steering position and ledger index.
    /// Only the first provider dispatch after acceptance can annotate it.
    pending_image_input: Option<(u64, u64, usize)>,
    /// F6a4 — the provider attempt whose observation would be current. It is
    /// cleared at a turn/model boundary so its old fact cannot bleed forward.
    context_request: Option<ContextRequest>,
    /// A matching completion seals the attempt even without token counters.
    context_done: bool,
    /// Durable ordering fence for provider attempts. Unlike `context_request`,
    /// this survives clearing the visible fact. `context_boundary_watermark`
    /// records turn/model/attach boundaries and rejects requests started before
    /// them; the request watermark rejects older provider attempts even after
    /// their current identity was cleared. This is never a transcript cursor or
    /// transport event number.
    context_watermark: Option<u64>,
    context_boundary_watermark: Option<u64>,
    /// The speech sealed by the first call of each batch, when present.
    tool_calls: HashMap<String, Option<String>>,
    /// Presentation observations for this session's ledger, not wire facts.
    tool_timings: HashMap<String, ToolTiming>,
    /// Refusal memory for this turn (spec 6.2): once a call resolved to a
    /// refused daemon word, every later frame for the same call in the same
    /// turn passes the stored word, so a neutral receipt can never clobber
    /// the denial. Cleared with the call set at the next turn boundary.
    refused_words: HashMap<String, String>,
    /// Running children by handle, with the call that launched each one.
    launched: HashMap<String, String>,
    /// Revisions are keyed separately from event identity so a daemon can send
    /// an in-place correction without creating a second visible row.
    seen_revisions: HashMap<String, u64>,
    /// Old daemons used different synthetic IDs for replay and live copies.
    /// Keep their sequence position as a conservative overlap fallback.
    delivery_positions: HashMap<String, (String, u64)>,
    /// Live notifications without a turn (e.g. permissions, queue state)
    /// are valid only until the next successful attach snapshot.
    connection_deliveries: HashMap<String, String>,
    pub queue_revision: Option<u64>,
    pub connection_label: String,
    pub session_id: Option<String>,
    /// Attach metadata is daemon truth. `None` means an older daemon did not
    /// send that field; it must not be replaced with a local default.
    pub model: Option<String>,
    /// Highest known durable model selection, even when it has no valid
    /// composer projection. Legacy acknowledgements may be unrevisioned.
    composer_model_revision: Option<u64>,
    /// Versioned peers must corroborate otherwise unorderable acknowledgements
    /// with a live boundary; legacy peers still use their original ack path.
    composer_aware: bool,
    /// Zero-based model selection rows strictly below this count belong to
    /// the attach snapshot's past, not to subsequent confirmation messages.
    composer_attach_prefix: Option<u64>,
    pub owner: Option<Value>,
    pub view_only: Option<bool>,
    pub diagnostics: Vec<String>,
    pub pending_gate: Option<PendingGate>,
    pub pending_gate_scope: Option<ApprovalScope>,
    /// Local projection generation, not a daemon or journal revision. Identical
    /// gate upserts preserve it; replacing/completing the pending gate changes it.
    pending_gate_generation: u64,
    pub queue: Vec<Value>,
    pub recovery_required: bool,
    /// In-doubt workspace mutations from the attach recovery summary. The
    /// daemon refuses `recover` until each carries a decision; the TUI names
    /// them so the operator can supply one. Empty when the daemon's summary
    /// predates the field or nothing is in doubt.
    pub recovery_in_doubt: Vec<InDoubtCall>,
    /// True after the daemon reported this client dropped part of the live
    /// stream (a session-scoped `resync_required` marker). The projection may
    /// be missing events until an authoritative attach replays the gap; the
    /// session actor itself keeps running. Cleared by `apply_attach_result`
    /// and consumed by the app loop.
    pub resync_required: bool,
    /// Whether the most recent turn_end or gate event should emit BEL (`\x07`).
    /// Set by the reducer when conditions are met; consumed by the app loop.
    pub should_emit_bell_on_turn_end: bool,
    pub should_emit_bell_on_gate: bool,
    /// M3 Expressive rank 9: presentation-edge signal for the turn-completion
    /// toast. Set on ANY live terminal turn_end edge (all outcomes, never
    /// replay) so the toast announces failure too while the bell stays
    /// clean-only. The app loop consumes it to spawn the presentation-only
    /// TurnToast from the current stop_reason; it never enters the wire.
    pub turn_toast_pending: bool,
    /// M3 Expressive rank 9 (truthfulness follow-up): the authoritative
    /// confirmed-clean fact for the toast's accent pulse — computed identically
    /// to the bell condition (`!failed && classifier Ok`) on the SAME live
    /// terminal edge, so the pulse can never celebrate a turn the wire marked
    /// failed even when the legacy stop_reason alone classifies Ok.
    /// Presentation-only; never on the wire. Refreshed on every live terminal
    /// edge; replay never toasts and never sets this.
    pub turn_toast_clean: bool,
    /// True when replaying historical events (Python history or attach replay).
    /// During replay, gate requests create transcript entries only; pending gates
    /// are reconciled from the attach result's pending_gates after replay completes.
    in_replay_mode: bool,
}

/// The daemon's recovery summary names every in-flight effect; only an
/// `uncertain` `write`/`edit` needs an operator decision. The tool set is the
/// same two strings the daemon's settlement predicate owns; the daemon
/// re-validates every decision it receives, so this projection is a prompt,
/// never an authority. `None` means the summary predates the field.
fn parse_in_doubt_calls(recovery: Option<&Value>) -> Option<Vec<InDoubtCall>> {
    let effects = recovery?.get("in_flight_effects")?.as_array()?;
    Some(
        effects
            .iter()
            .filter_map(|effect| {
                let tool = effect.get("tool").and_then(Value::as_str)?;
                let disposition = effect.get("disposition").and_then(Value::as_str)?;
                if disposition != "uncertain" || !matches!(tool, "write" | "edit") {
                    return None;
                }
                Some(InDoubtCall {
                    call_id: effect.get("call_id").and_then(Value::as_str)?.to_owned(),
                    tool: tool.to_owned(),
                })
            })
            .collect(),
    )
}

impl ProjectionReducer {
    /// Apply attach/reconnect snapshot fields that are not journal replay
    /// events. Durable transcript state still comes from `replay`/`live_tail`;
    /// pending gates and queue snapshots are current daemon state.
    pub fn restore_snapshot(
        &mut self,
        pending_gates: &[Value],
        queue: &[Value],
        view: &mut ViewState,
        theme: &Theme,
    ) -> io::Result<()> {
        let gates = pending_gates
            .iter()
            .cloned()
            .map(serde_json::from_value::<PendingGate>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let gate_scopes = pending_gates
            .iter()
            .map(parse_gate_scope)
            .collect::<Vec<_>>();
        // This compatibility helper predates revisioned attach results.  Its
        // typed input is an explicit complete snapshot, with legacy arrival
        // order only while no versioned queue snapshot is known.
        self.apply_queue_snapshot(queue.to_vec(), None, view);
        self.reconcile_gates_with_scopes(&gates, &gate_scopes, view, theme);
        Ok(())
    }

    /// The same attach-result path is used at startup and after reconnect.
    /// Parse the whole snapshot before touching the view. Accepted empty arrays
    /// clear stale state; absent fields preserve the replay-derived state. Queue
    /// snapshots must also pass the daemon revision check.
    pub fn apply_attach_result(
        &mut self,
        result: &Value,
        view: &mut ViewState,
        theme: &Theme,
    ) -> io::Result<Option<u64>> {
        let history = ["replay", "live_tail"].map(|field| result.get(field).cloned());
        self.apply_attach_fields(result, history, view, theme)
    }

    /// The live client owns the response. Move the two potentially large
    /// arrays into the same validated projection as the borrowed API.
    pub(crate) fn apply_owned_attach_result(
        &mut self,
        mut result: Value,
        view: &mut ViewState,
        theme: &Theme,
    ) -> io::Result<Option<u64>> {
        let history = ["replay", "live_tail"].map(|field| result.get_mut(field).map(Value::take));
        self.apply_attach_fields(&result, history, view, theme)
    }

    fn apply_attach_fields(
        &mut self,
        result: &Value,
        history: [Option<Value>; 2],
        view: &mut ViewState,
        theme: &Theme,
    ) -> io::Result<Option<u64>> {
        if !result.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "attach result must be an object",
            ));
        }
        let parse_array = |field: &str| -> io::Result<Option<Vec<Value>>> {
            result
                .get(field)
                .map(|value| {
                    value.as_array().cloned().ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("attach {field} must be an array"),
                        )
                    })
                })
                .transpose()
        };
        let parse_bool = |field: &str| -> io::Result<Option<bool>> {
            result
                .get(field)
                .map(|value| {
                    value.as_bool().ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("attach {field} must be a boolean"),
                        )
                    })
                })
                .transpose()
        };
        // Parse every attach field that can affect the projection before
        // applying replay or replacing snapshots. This keeps malformed
        // metadata or TODO rows from partially mutating daemon-truth state.
        let metadata = parse_attach_metadata(result)?;
        let usage = parse_attach_usage(result)?;
        let todo = parse_attach_todo(result)?;
        let working_notes = result
            .get("working_notes")
            .or_else(|| result.get("session")?.get("working_notes"))
            .map(parse_working_notes)
            .transpose()?;
        let review = parse_optional_review(result)?;
        // `attach_revision` is the count of rows in the durable prefix from
        // which replay and context were built. Validate it before mutating the
        // projection; it fences context attempts and old model confirmations,
        // but is not a replay cursor or a substitute for `journal_n`.
        let attach_revision = result
            .get("attach_revision")
            .map(|value| {
                value.as_u64().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "attach_revision must be a non-negative integer",
                    )
                })
            })
            .transpose()?;
        let composer = metadata
            .model
            .as_deref()
            .and_then(|model| parse_composer_metadata(result, model))
            .filter(|composer| attach_revision.is_none_or(|n| composer.model_revision < n));
        // F6a4 — the daemon's projection of the attempt that is current AT
        // ATTACH TIME. Replay can start below the request row, so this is the
        // only fact that restores the meter after such a reconnect; it is
        // parsed here (before any mutation) and applied after replay.
        let context = match parse_attach_context(result) {
            Ok(context) => context,
            Err(error) => {
                // A context-only observation must never make the transcript
                // inaccessible. Treat malformed attach context as unknown,
                // clear any stale local meter, and retain a bounded diagnostic.
                self.diagnostics
                    .push(format!("attach context ignored: {error}"));
                Some((
                    ContextRequest {
                        request_id: String::new(),
                        turn_id: None,
                        model: None,
                        context_n: 0,
                    },
                    None,
                ))
            }
        };
        let mut events = Vec::new();
        let mut replay_len = 0;
        let mut floor = self.text_spool_floor;
        for (field, array) in ["replay", "live_tail"].into_iter().zip(history) {
            let Some(array) = array else {
                continue;
            };
            let Value::Array(values) = array else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("attach {field} must be an array"),
                ));
            };
            events.reserve(values.len());
            for value in values {
                let event = WireEvent::try_from(value)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                if field == "replay"
                    && (matches!(event.event.as_str(), "assistant" | "action")
                        || (event.event == "provider_request"
                            && parse_context_request(&event).is_ok()))
                {
                    floor = floor.max(event.journal_n);
                }
                // The open turn's spool starts before the replay cursor.
                // A new request also supersedes any failed stream's text.
                if field == "live_tail"
                    && event.event == "text"
                    && event.journal_n.zip(floor).is_some_and(|(n, end)| n <= end)
                {
                    continue;
                }
                events.push(event);
            }
            if field == "replay" {
                replay_len = events.len();
            }
        }
        let raw_gates = parse_array("pending_gates")?;
        let gate_scopes = raw_gates
            .as_ref()
            .map(|values| values.iter().map(parse_gate_scope).collect::<Vec<_>>());
        let gates = raw_gates
            .map(|values| {
                values
                    .into_iter()
                    .map(serde_json::from_value::<PendingGate>)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            })
            .transpose()?;
        let queue = parse_array("queue")?;
        let recovery_required = parse_bool("recovery_required")?;
        let recovery_in_doubt = parse_in_doubt_calls(result.get("recovery"));
        let running = parse_bool("running")?;
        let queue_revision = queue_revision(result)?;
        let cursor = events.iter().filter_map(|event| event.journal_n).max();
        // A full replay may overlap several completed live turns. Older
        // anonymous assistant/action rows must not reopen those turns on
        // top of the current one. A reconnect suffix has no such prefix.
        let start = events[..replay_len]
            .iter()
            .position(|event| {
                event.event == "turn_start"
                    && event.journal_n.is_some()
                    && event.turn_id.is_some()
                    && event.turn_id == self.current_turn_id
                    && self.session_id.as_ref() == Some(&event.session_id)
            })
            .unwrap_or(0);
        self.reconcile_open_tail(&mut events[replay_len..], floor);
        if metadata.owner_present {
            self.owner = metadata.owner.clone();
            view.owner = metadata.owner.as_ref().and_then(owner_display);
        }
        if let Some(view_only) = metadata.view_only {
            self.view_only = Some(view_only);
            view.view_only = Some(view_only);
        }
        if let Some(usage) = usage {
            usage.apply(view);
        }
        // The new connection's live transport counter starts a fresh epoch.
        // Journal positions replayed below are a different sequence domain, so
        // the live turn-boundary fence must start empty after an (re)attach.
        // Retire only connection-local notifications. Durable identities and
        // open-turn stream IDs still suppress overlapping replay/live rows.
        for (identity, position) in self.connection_deliveries.drain() {
            self.seen.remove(&identity);
            self.seen_revisions.remove(&identity);
            self.delivery_positions.remove(&position);
        }
        self.turn_start_event_n = None;
        self.composer_model_revision = None;
        self.composer_aware = false;
        self.composer_attach_prefix = None;
        view.composer = None;
        // Release source bodies as they are reduced, before layout builds the rows.
        self.reduce_replay_items(events.into_iter().skip(start), view, theme);
        self.text_spool_floor = floor;
        // The complete plan at attach time supersedes older replay rows.
        // Absent sections preserve replay for older daemons.
        if let Some(todo) = todo {
            view.replace_tasks(todo);
        }
        if let Some(notes) = working_notes {
            view.working_notes = notes;
        }
        // The current attach model wins over older journal meta in its replay.
        if let Some(model) = metadata.model {
            self.model = Some(model.clone());
            view.model = Some(model);
        }
        // A fresh attach is authoritative even if the daemon changed or no
        // longer emits composer metadata. Never borrow it from replay.
        self.composer_model_revision = composer.map(|composer| composer.model_revision);
        self.composer_aware = composer.is_some();
        self.composer_attach_prefix = attach_revision;
        view.composer = composer;
        // F6a4 — the attach-time view of the current attempt wins over replay:
        // it is the only fact that can restore the meter when the replay suffix
        // starts below the request row. An absent `context` field (older
        // daemons) leaves the replay-derived projection untouched.
        if let Some((request, observation)) = context {
            if request.request_id.is_empty() {
                // A response whose prefix predates a newly seen live request
                // cannot clear it. This also handles the attach/live-tail race:
                // the real suffix stays current when the prefix had no request.
                let newer_live_request = self.context_request.as_ref().is_some_and(|current| {
                    attach_revision.is_some_and(|revision| current.context_n >= revision)
                        || self
                            .context_watermark
                            .is_some_and(|watermark| watermark > current.context_n)
                        || self
                            .context_boundary_watermark
                            .is_some_and(|boundary| boundary >= current.context_n)
                });
                if !newer_live_request {
                    self.clear_context_observation(view);
                }
                if let Some(revision) = attach_revision {
                    self.context_boundary_watermark = Some(
                        self.context_boundary_watermark
                            .unwrap_or_default()
                            .max(revision.saturating_sub(1)),
                    );
                    self.context_watermark =
                        Some(self.context_watermark.unwrap_or_default().max(revision));
                }
            } else {
                let newer_live_request = self
                    .context_request
                    .as_ref()
                    .is_some_and(|current| current.context_n >= request.context_n);
                if !newer_live_request && self.context_is_newer_than_watermark(&request) {
                    self.context_watermark = Some(
                        self.context_watermark
                            .unwrap_or_default()
                            .max(request.context_n),
                    );
                    self.context_request = Some(request);
                    self.context_done = observation.is_some();
                    view.context_observation = observation;
                }
            }
        } else {
            // Even an older daemon's snapshot has a durable prefix. It cannot
            // supply a current request identity, but its prefix still fences a
            // late old live request from being mistaken for a new one.
            self.advance_context_watermark_from_attach(attach_revision);
        }
        // Attach's review is the daemon's latest journal projection. Apply it
        // after replay/live_tail so a complete state response wins over any
        // older event included in the same response.
        if let Some(review) = review {
            view.review = Some(review);
        }
        if let Some(gates) = gates {
            let scopes = gate_scopes.unwrap_or_default();
            self.reconcile_gates_with_scopes(&gates, &scopes, view, theme);
        }
        if let Some(queue) = queue {
            // Keep the queue and its revision together so an older attach
            // response cannot roll back a newer live frame, including one
            // reduced from this response's live tail.
            self.apply_queue_snapshot(queue, queue_revision, view);
        }
        // An attach whose daemon predates the recovery summary leaves the
        // last known set untouched rather than inventing an empty one. The set
        // is applied before the recovery diagnostic so that diagnostic can name
        // the calls the operator must decide.
        if let Some(calls) = recovery_in_doubt {
            self.recovery_in_doubt = calls;
        }
        if let Some(recovery_required) = recovery_required {
            self.set_recovery_required(recovery_required);
        }
        if let Some(running) = running {
            if !running {
                self.assistant_open = false;
                view.finish_thinking(theme);
                view.set_generation(GenerationState::Idle);
            } else if view.generation != GenerationState::Generating {
                view.set_generation(GenerationState::Waiting);
            }
            // A wait is live state. Replaying a journal retry cannot restore it.
            let retry = &result["active_retry"];
            let turn = retry["turn_id"].as_str().filter(|turn| {
                running
                    && !self.turn_terminal
                    && !turn.is_empty()
                    && Some(*turn) == self.current_turn_id.as_deref()
            });
            view.provider_retry =
                turn.and_then(|_| crate::service::ProviderRetry::from_wire(retry));
            if let (Some(turn), Some(_)) = (turn, view.provider_retry) {
                view.latest_error = None;
                Self::offer_to_stop_retries(turn, view, theme);
            }
        }
        // An authoritative attach result replays the journal gap, so any
        // outstanding resync marker is satisfied by this response.
        self.resync_required = false;
        self.set_connected(true);
        Ok(cursor)
    }

    /// Reduce one complete daemon-owned queue snapshot.  Legacy snapshots use
    /// arrival order only until the daemon supplies a revision.  After that,
    /// unrevisioned changes cannot establish that they are newer.
    /// Drop one queued row on the daemon's own refusal word ("already left
    /// the queue" / "unknown to the daemon"). The refusal names the row as
    /// gone, so keeping it in the projection would contradict the daemon;
    /// the next authoritative snapshot still wins over this projection.
    pub fn note_queue_left(&mut self, qid: &str, view: &mut ViewState) {
        let before = self.queue.len();
        self.queue
            .retain(|item| item.get("qid").and_then(Value::as_str) != Some(qid));
        if self.queue.len() != before {
            view.queue_items.clone_from(&self.queue);
            view.queue_depth = self.queue.len();
        }
    }

    fn apply_queue_snapshot(
        &mut self,
        queue: Vec<Value>,
        revision: Option<u64>,
        view: &mut ViewState,
    ) -> bool {
        match (self.queue_revision, revision) {
            (Some(current), Some(revision)) if revision < current => return false,
            (Some(current), Some(revision)) if revision == current => {
                if self.queue != queue {
                    self.diagnostics.push(format!(
                        "queue snapshot ignored: revision {revision} conflicts with current snapshot"
                    ));
                }
                return false;
            }
            (Some(_), None) => {
                if self.queue != queue {
                    self.diagnostics.push(
                        "unrevisioned queue snapshot ignored after versioned snapshot".into(),
                    );
                }
                return false;
            }
            _ => {}
        }
        let changed = self.queue != queue;
        self.queue_revision = revision;
        self.queue = queue;
        view.queue_depth = self.queue.len();
        view.queue_items.clone_from(&self.queue);
        changed
    }

    fn reconcile_gates_with_scopes(
        &mut self,
        gates: &[PendingGate],
        scopes: &[Option<ApprovalScope>],
        view: &mut ViewState,
        theme: &Theme,
    ) {
        for entry in &mut view.entries {
            if matches!(entry.kind, crate::state::EntryKind::Gate)
                && entry
                    .status
                    .as_deref()
                    .is_some_and(|status| status.starts_with("waiting for"))
                && !gates
                    .iter()
                    .any(|gate| entry.id == gate_entry_id(&gate.kind, &gate.gate_id))
            {
                entry.status = Some("no longer pending · outcome unknown".into());
            }
        }
        for gate in gates.iter().rev() {
            Self::upsert_gate_row(gate, view, theme);
        }
        let first_scope = gates
            .first()
            .filter(|gate| gate.kind == GateKind::Approval)
            .and_then(|_| scopes.first().cloned().flatten());
        self.set_pending_gate_with_scope(gates.first().cloned(), first_scope);
        view.recompute_layout(theme);
    }

    pub(crate) fn apply_model_ack(&mut self, model: String, result: &Value, view: &mut ViewState) {
        let composer = parse_composer_metadata(result, &model);
        self.apply_model_selection(
            model,
            composer.map(|composer| composer.model_revision),
            composer,
            ModelConfirmation::Ack,
            view,
        );
    }

    fn apply_model_selection(
        &mut self,
        model: String,
        boundary: Option<u64>,
        composer: Option<ComposerMetadata>,
        confirmation: ModelConfirmation,
        view: &mut ViewState,
    ) {
        if boundary
            .zip(self.composer_attach_prefix)
            .is_some_and(|(revision, prefix)| revision < prefix)
        {
            return;
        }
        if let Some(current) = self.composer_model_revision {
            match boundary {
                // An unorderable confirmation on a versioned stream cannot
                // displace a newer selection. Wait for a boundary or attach.
                None if self.composer_aware => return,
                Some(revision) if revision < current => return,
                Some(revision) if revision == current => {
                    if self.model.as_deref() == Some(model.as_str()) && view.composer.is_none() {
                        self.composer_aware |= composer.is_some();
                        view.composer = composer;
                    }
                    return;
                }
                _ => {}
            }
        }
        let (is_ack, context_boundary, composer_aware) = match confirmation {
            ModelConfirmation::Ack => (true, boundary, composer.is_some()),
            ModelConfirmation::Meta {
                context_boundary,
                composer_aware,
            } => (false, context_boundary, composer_aware),
        };
        self.composer_aware |= composer_aware;
        let ordered = boundary.is_some()
            && (self.composer_aware
                || context_boundary.is_some()
                || self.composer_model_revision.is_some());
        if ordered {
            self.composer_model_revision = boundary;
        }
        // A new selection invalidates even a same-model request observation
        // when there is a durable boundary (or a legacy confirmed ack).
        if is_ack || ordered || self.model.as_deref() != Some(model.as_str()) {
            if let Some(boundary) = context_boundary {
                self.observe_context_boundary(boundary);
            }
            self.clear_context_observation(view);
        }
        self.model = Some(model.clone());
        view.model = Some(model);
        view.composer = composer;
    }

    /// F6a4: invalidate the request-scoped context fact when the daemon
    /// confirms a model change outside the event replay path.
    pub(crate) fn clear_context_observation(&mut self, view: &mut ViewState) {
        if let Some(request) = self.context_request.as_ref() {
            self.context_watermark = Some(
                self.context_watermark
                    .unwrap_or_default()
                    .max(request.context_n.saturating_add(1)),
            );
        }
        self.context_request = None;
        self.context_done = false;
        view.provider_retry = None;
        view.context_observation = None;
    }

    fn context_is_newer_than_watermark(&self, request: &ContextRequest) -> bool {
        self.context_watermark
            .is_none_or(|watermark| request.context_n >= watermark)
            && self
                .context_boundary_watermark
                .is_none_or(|boundary| request.context_n > boundary)
    }

    fn advance_context_watermark_from_attach(&mut self, attach_revision: Option<u64>) {
        // Row numbering is zero-based while `attach_revision` is a count. The
        // next appended request can therefore use exactly this value; only
        // strictly earlier attempts are fenced out.
        if let Some(revision) = attach_revision {
            let boundary = revision.saturating_sub(1);
            self.context_boundary_watermark = Some(
                self.context_boundary_watermark
                    .unwrap_or_default()
                    .max(boundary),
            );
            self.context_watermark = Some(self.context_watermark.unwrap_or_default().max(revision));
        }
    }

    fn observe_context_boundary(&mut self, boundary: u64) {
        self.context_boundary_watermark = Some(
            self.context_boundary_watermark
                .unwrap_or_default()
                .max(boundary),
        );
        self.context_watermark = Some(
            self.context_watermark
                .unwrap_or_default()
                .max(boundary.saturating_add(1)),
        );
    }

    pub fn set_connected(&mut self, connected: bool) {
        if !connected {
            self.tool_timings
                .retain(|_, timing| matches!(timing, ToolTiming::Settled(_)));
        }
        self.connection_label = if connected {
            "connected"
        } else {
            "disconnected"
        }
        .into();
    }

    pub fn set_recovery_required(&mut self, recovery_required: bool) {
        self.recovery_required = recovery_required;
        if recovery_required {
            // Name the in-doubt calls when the attach already projected them:
            // "recovery required" alone leaves the operator to guess which
            // write is unresolved.
            let detail = if self.recovery_in_doubt.is_empty() {
                String::new()
            } else {
                let named = self
                    .recovery_in_doubt
                    .iter()
                    .map(|call| format!("{} ({})", call.call_id, call.tool))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("; in doubt: {named}")
            };
            self.diagnostics.push(format!(
                "session has an interrupted open turn; recovery is required{detail}"
            ));
        }
    }

    /// A successful acknowledgement settles every in-doubt call it covered;
    /// nothing in doubt remains for the client to name.
    pub fn clear_recovery_in_doubt(&mut self) {
        self.recovery_in_doubt.clear();
    }

    pub fn reduce_replay(&mut self, events: &[WireEvent], view: &mut ViewState, theme: &Theme) {
        self.reduce_replay_items(events, view, theme);
    }

    /// The native spool contains the whole open turn. A disconnect can fall
    /// inside a coalesced group, whose final socket ID is then unseen. Only
    /// reconcile a strict extension at the corresponding response offset.
    /// Equal deltas and ordinary socket traffic remain separate deliveries.
    fn reconcile_open_tail(&self, tail: &mut [WireEvent], floor: Option<u64>) {
        let (Some(last), Some(request)) = (self.assistant_delta_n, &self.context_request) else {
            return;
        };
        if !self.assistant_open
            || request.turn_id.is_none()
            || request.turn_id != self.current_turn_id
            || floor.is_some_and(|n| n > request.context_n)
        {
            return;
        }
        let mut remaining = self.assistant_text.as_str();
        let mut anchored = false;
        for event in tail {
            if event.turn_id != request.turn_id
                || self.session_id.as_ref() != Some(&event.session_id)
                || event.journal_n.is_none_or(|n| n <= request.context_n)
            {
                continue;
            }
            // A suffix-only peer may send a new delta that happens to
            // begin with the same words. Require an actual spool anchor.
            anchored |= event.journal_n == request.context_n.checked_add(1);
            if event.event != "text" {
                continue;
            }
            if !uses_transport_counter(event, &projection_identity(event))
                || self.assistant_entry_id.as_deref()
                    != Some(self.response_entry_id(event).as_str())
            {
                return;
            }
            let Some(text) = event.payload["text"].as_str() else {
                return;
            };
            if event.event_n <= Some(last) {
                let Some(rest) = remaining.strip_prefix(text) else {
                    return;
                };
                remaining = rest;
                anchored = true;
            } else {
                if anchored
                    && !remaining.is_empty()
                    && text.len() > remaining.len()
                    && text.starts_with(remaining)
                {
                    event.payload["text"] = Value::String(text[remaining.len()..].to_owned());
                }
                return;
            }
        }
    }

    fn reduce_replay_items<E: std::borrow::Borrow<WireEvent>>(
        &mut self,
        events: impl IntoIterator<Item = E>,
        view: &mut ViewState,
        theme: &Theme,
    ) {
        let was_in_replay = self.in_replay_mode;
        self.in_replay_mode = true;
        view.begin_layout_batch();
        for event in events {
            self.reduce(event.borrow(), view, theme);
        }
        view.end_layout_batch(theme);
        self.in_replay_mode = was_in_replay;
    }

    /// Only whole seconds and discrete spinner phases can change a card.
    /// Resolve them without allocating any text or laying out a row.
    pub(crate) fn tool_card_sample(
        &self,
        entry: &LedgerEntry,
        now: Instant,
        ambient_motion: bool,
    ) -> Option<ToolCardSample> {
        let timing = self.tool_timings.get(entry.id.strip_prefix("activity:")?)?;
        let running = classify_status(entry.status.as_deref()) == Outcome::Running;
        match timing {
            ToolTiming::Live(started) if running => {
                let elapsed = now.checked_duration_since(*started)?;
                let cadence = MotionPolicy::new(ambient_motion, false, false).spinner_cadence();
                let phase =
                    cadence.map(|period| (elapsed.as_millis() / period.as_millis()) as usize);
                let next_second = std::time::Duration::from_secs(elapsed.as_secs() + 1);
                let next = cadence.map_or(next_second, |period| {
                    let remaining = period.as_nanos() - elapsed.as_nanos() % period.as_nanos();
                    next_second.min(elapsed + std::time::Duration::from_nanos(remaining as u64))
                });
                Some(ToolCardSample {
                    seconds: elapsed.as_secs(),
                    phase,
                    next_change: started.checked_add(next),
                })
            }
            ToolTiming::Settled(elapsed) if !running => Some(ToolCardSample {
                seconds: elapsed.as_secs(),
                phase: None,
                next_change: None,
            }),
            _ => None,
        }
    }

    /// Render a tool card with this session's observations. This is a paint
    /// path only: it does not change ledger data or advance a clock.
    #[doc(hidden)]
    pub fn render_timed_tool_card(
        &self,
        entry: &LedgerEntry,
        frame: ToolCardFrame<'_>,
    ) -> Vec<RenderLine> {
        let marker = match entry.kind {
            EntryKind::Activity { marker } => marker,
            _ => '>',
        };
        let sample = (!frame.deterministic && marker != '~')
            .then(|| self.tool_card_sample(entry, frame.now, frame.ambient_motion))
            .flatten();
        timed_card_lines(
            entry,
            &CardContext {
                theme: frame.theme,
                glyph: frame.glyph,
                width: frame.width,
                marker,
                expanded: frame.expanded,
            },
            sample.map(|sample| std::time::Duration::from_secs(sample.seconds)),
            sample.and_then(|sample| sample.phase),
        )
    }

    pub fn reduce(&mut self, event: &WireEvent, view: &mut ViewState, theme: &Theme) {
        self.reduce_at(event, view, theme, Instant::now());
    }

    /// Reduce a frame at the monotonic instant at which this client saw it.
    #[doc(hidden)]
    pub fn reduce_at(
        &mut self,
        event: &WireEvent,
        view: &mut ViewState,
        theme: &Theme,
        now: Instant,
    ) {
        // Context lifecycle facts and the plan belong to the attached session.
        if matches!(
            event.event.as_str(),
            "provider_request"
                | "provider_done"
                | "provider_retry"
                | "assistant_committed"
                | "assistant_delta"
                | "text"
                | "turn_start"
                | "meta"
                | "todo"
        ) && (self
            .session_id
            .as_deref()
            .is_some_and(|session| session != event.session_id)
            || view
                .session_id
                .as_deref()
                .is_some_and(|session| session != event.session_id))
        {
            return;
        }
        // A mirrored child's queue or plan cannot replace parent commitments.
        // Item-level origin_session is provenance, separate from frame origin.
        if matches!(
            event.event.as_str(),
            "queue_added"
                | "queue_updated"
                | "queue_injected"
                | "queue_cancelled"
                | "queue_state"
                | "todo"
        ) && (event.origin_session.is_some()
            || event
                .payload
                .get("origin_session")
                .is_some_and(|origin| !origin.is_null()))
        {
            return;
        }
        // Known internal facts are quiet, but malformed fields must remain
        // diagnosable and must not consume a correctable event identity.
        let (meta_model, meta_cwd) = if event.event == "meta" {
            match parse_meta_model(&event.payload) {
                Ok((model, cwd)) => (model, cwd),
                Err(error) => {
                    self.diagnostics.push(format!("meta ignored: {error}"));
                    return;
                }
            }
        } else {
            (None, None)
        };
        let phase = if event.event == "phase" {
            match parse_phase(&event.payload) {
                Ok(phase) => Some(phase),
                Err(error) => {
                    self.diagnostics.push(format!("phase ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        // Validate terminal usage before identity bookkeeping or any visible
        // mutation. A malformed daemon field is refused, not silently
        // estimated or replaced with a local count.
        let turn_end_usage = if event.event == "turn_end" {
            match parse_event_usage(&event.payload) {
                Ok(usage) => usage,
                Err(_) => {
                    self.diagnostics
                        .push("turn_end usage ignored: expected numeric u64 fields".into());
                    return;
                }
            }
        } else {
            None
        };
        // Native provider usage is a standalone, non-terminal fact. Validate
        // it before identity bookkeeping so a malformed frame can be
        // corrected and retried without consuming its event identity.
        let usage_event = if event.event == "usage" {
            match parse_usage_event(&event.payload) {
                Ok(usage) => Some(usage),
                Err(error) => {
                    self.diagnostics.push(format!("usage ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        // F6a4 — validate the request-scoped context frames BEFORE identity
        // bookkeeping, so a malformed fact is refused and its event identity
        // stays available to a later correction.
        let context_request_frame = if event.event == "provider_request" {
            match parse_context_request(event) {
                Ok(request) => Some(request),
                Err(error) => {
                    self.diagnostics
                        .push(format!("provider_request ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        let context_done_frame = if event.event == "provider_done" {
            // The completion must name the same attempt the projection holds
            // (request, turn, model, and durable context order together). A
            // mismatch is refused BEFORE identity bookkeeping so it cannot
            // consume the identity a later valid correction needs.
            if !context_completion_is_current(self.context_request.as_ref(), event) {
                self.diagnostics
                    .push("provider_done for another request ignored".into());
                return;
            }
            if event.payload.get("context_usage").is_none() {
                Some(None)
            } else {
                match parse_context_observation(&event.payload) {
                    Ok(observation) => Some(Some(observation)),
                    Err(error) => {
                        self.diagnostics
                            .push(format!("provider_done ignored: {error}"));
                        return;
                    }
                }
            }
        } else {
            None
        };
        // Parse before identity bookkeeping or terminal mutation. A malformed
        // present reason rejects the entire turn_end frame atomically.
        let turn_end_stop_reason = if event.event == "turn_end" {
            match parse_turn_end_stop_reason(&event.payload) {
                Ok(reason) => reason,
                Err(error) => {
                    self.diagnostics
                        .push(format!("turn_end stop_reason ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        let todo_snapshot = if event.event == "todo" {
            match parse_todo_event(&event.payload) {
                Ok(snapshot) => Some(snapshot),
                Err(error) => {
                    self.diagnostics
                        .push(format!("todo snapshot ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        let review_snapshot = if event.event == "review" {
            match parse_review(&event.payload) {
                Ok(review) => Some(review),
                Err(error) => {
                    self.diagnostics
                        .push(format!("review snapshot ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        // Parse receipt metadata before identity bookkeeping. A malformed
        // present field therefore cannot partially apply a tool result.
        let tool_result_receipt_id = if matches!(event.event.as_str(), "tool_result" | "result") {
            match parse_optional_receipt_id(&event.payload) {
                Ok(receipt_id) => receipt_id,
                Err(error) => {
                    self.diagnostics
                        .push(format!("tool result receipt_id ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        let tool_result_diff = if matches!(event.event.as_str(), "tool_result" | "result") {
            match parse_optional_tool_diff(&event.payload) {
                Ok(diff) => diff,
                Err(error) => {
                    self.diagnostics
                        .push(format!("tool result diff ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        let compact = if event.event == "compact" {
            match parse_compact(&event.payload) {
                Ok(receipt) => Some(receipt),
                Err(error) => {
                    self.diagnostics
                        .push(format!("compact receipt ignored: {error}"));
                    return;
                }
            }
        } else {
            None
        };
        // Sub-Agents vNext telemetry envelopes are parsed and validated BEFORE
        // identity bookkeeping so a malformed frame never consumes an event
        // identity or falls through to a `!` unknown-event warning row.
        let subagent_frame = match parse_subagent_frame(event) {
            Ok(frame) => frame,
            Err(error) => {
                self.diagnostics
                    .push(format!("{} ignored: {error}", event.event));
                return;
            }
        };
        // DeepThink vNext telemetry envelopes are also parsed and validated
        // BEFORE identity bookkeeping so malformed frames never consume an
        // event identity or fall through to a `!` unknown-event warning row.
        let deepthink_frame = match parse_deepthink_frame(event) {
            Ok(frame) => frame,
            Err(error) => {
                self.diagnostics
                    .push(format!("{} ignored: {error}", event.event));
                return;
            }
        };
        // P4: an engine-emitted announcement. Validated before identity so a
        // malformed one is diagnosable and correctable, and so it never falls
        // through to the `!` unknown-event row the way it used to.
        let note_text = if event.event == "note" {
            match event.payload.get("text").and_then(Value::as_str) {
                Some(text) if !text.trim().is_empty() => Some(text.to_owned()),
                _ => {
                    self.diagnostics
                        .push("note ignored: text must be a non-empty string".into());
                    return;
                }
            }
        } else {
            None
        };
        // Let provably late frames reach the deduplicated boundary diagnostic
        // below. An unmatched turn alone is not proof of an old delivery and
        // must not consume the identity a later replay could need.
        let before_turn_start = !self.in_replay_mode
            && event
                .event_n
                .zip(self.turn_start_event_n)
                .is_some_and(|(position, boundary)| position < boundary);
        if !before_turn_start
            && matches!(
                event.event.as_str(),
                "assistant_committed" | "text" | "assistant_delta"
            )
            && event.journal_n.is_none()
            && event
                .turn_id
                .as_ref()
                .zip(self.current_turn_id.as_ref())
                .is_some_and(|(turn, current)| turn != current)
        {
            return;
        }
        let mut identity = projection_identity(event);
        let transport = uses_transport_counter(event, &identity);
        let turn = event
            .turn_id
            .as_deref()
            .or_else(|| event.payload["turn_id"].as_str())
            .filter(|id| !id.is_empty());
        if let (true, Some(turn)) = (transport, turn) {
            // The open tail reuses the live ID and turn, even when it also
            // carries a journal position. It must still match its live copy.
            identity = format!("{identity}:{}:{turn}", event.event);
        }
        let revision = event.wire_revision.unwrap_or(0);
        if let Some(previous) = self.seen_revisions.get(&identity) {
            if revision <= *previous {
                return;
            }
        } else if !self.seen.insert(identity.clone()) {
            return;
        }
        // During the migration window a replay event can carry its journal
        // number while the live copy carries only event_n and a different
        // synthetic ID.  Their sequence position is a safe overlap key; a
        // higher revision remains eligible as an in-place correction.
        // Native text spool rows retain the socket position. Their journal
        // cursor may equal the socket ID of an earlier, identical delta.
        let delivery_n = if transport && event.event == "text" {
            event.event_n
        } else if is_thinking_spool(event) {
            None
        } else {
            event.journal_n.or(event.event_n)
        };
        if let Some(position) = delivery_n.map(|n| {
            format!(
                "{}:{}:{}:{}",
                event.session_id,
                n,
                event.event,
                turn.unwrap_or_default()
            )
        }) {
            if transport && turn.is_none() && event.journal_n.is_none() {
                self.connection_deliveries
                    .insert(identity.clone(), position.clone());
            }
            let fingerprint = delivery_fingerprint(event);
            if let Some((previous_fingerprint, previous_revision)) =
                self.delivery_positions.get(&position)
            {
                if previous_fingerprint == &fingerprint && revision <= *previous_revision {
                    self.seen_revisions.insert(identity, revision);
                    return;
                }
            }
            self.delivery_positions
                .insert(position, (fingerprint, revision));
        }
        // Turn-scoped transcript frames are ordered by the daemon's live
        // transport counter. A live frame below the newest accepted
        // `turn_start` is a delayed survivor from an older turn; accepting it
        // could reset the active response (an older `turn_start` clearing it)
        // or remount a stale answer row. Replay re-delivers the authoritative
        // prefix from journal positions (a separate sequence domain), so it is
        // exempt and keeps its identity-based deduplication. Frames emitted by
        // the daemon store their transport counter in `event_n`; older frames
        // that carry only `journal_n` keep their identity-only ordering rather
        // than comparing across domains.
        if before_turn_start
            && matches!(
                event.event.as_str(),
                "turn_start"
                    | "turn_end"
                    | "provider_retry"
                    | "error"
                    | "assistant"
                    | "assistant_committed"
                    | "assistant_delta"
                    | "text"
                    | "thinking"
                    | "thinking_delta"
                    | "action"
                    | "tool"
                    | "tool_result"
                    | "result"
            )
        {
            self.diagnostics
                .push("turn frame older than the current turn boundary ignored".into());
            return;
        }
        self.seen_revisions.insert(identity.clone(), revision);
        self.session_id = Some(event.session_id.clone());
        if ends_reasoning(event) {
            view.finish_thinking(theme);
        }
        self.seed_legacy_anchor(event);
        match event.event.as_str() {
            "meta" => {
                let context_boundary = event
                    .payload
                    .get("context_boundary_n")
                    .and_then(Value::as_u64);
                if event.payload.get("model").is_some()
                    && context_boundary
                        .zip(
                            self.context_request
                                .as_ref()
                                .map(|current| current.context_n),
                        )
                        .is_some_and(|(boundary, current)| boundary < current)
                {
                    self.diagnostics
                        .push("model boundary older than current provider request ignored".into());
                    return;
                }
                if let Some(model) = meta_model {
                    let boundary = event.journal_n.or(context_boundary);
                    let composer_aware = !self.in_replay_mode
                        && boundary.is_some()
                        && event.payload.get("composer").is_some();
                    let composer = if composer_aware {
                        parse_composer_metadata(&event.payload, &model)
                            .filter(|composer| Some(composer.model_revision) == boundary)
                    } else {
                        None
                    };
                    self.apply_model_selection(
                        model,
                        boundary,
                        composer,
                        ModelConfirmation::Meta {
                            context_boundary,
                            composer_aware,
                        },
                        view,
                    );
                }
                // D7 (Marty UX wave): the daemon's cwd rides the same meta
                // event. Project it only when the wire says so; repeated
                // events without a cwd must not erase a previous one.
                if let Some(cwd) = meta_cwd {
                    view.cwd = Some(cwd);
                }
            }
            "phase" => {
                // A progress hint cannot reopen a terminal turn, resume a
                // suspended turn, or conceal a daemon error.
                if !self.turn_terminal
                    && view.provider_retry.is_none()
                    && !matches!(
                        view.generation,
                        GenerationState::Error | GenerationState::Suspended
                    )
                {
                    if let Some(phase) = phase {
                        view.set_generation(phase);
                    }
                }
            }
            "user" | "user_accepted" => {
                let previous = self.pending_image_input.take();
                if let Some(text) = event.payload.get("text").and_then(Value::as_str) {
                    // Distinct accepted events are distinct prompts even when
                    // their text is identical. Replay/live overlap is handled
                    // by event identity above, not by comparing user content.
                    view.push_turn_with_id(
                        format!("user:{}", identity),
                        text.to_owned(),
                        true,
                        theme,
                    );
                    self.current_user_text = Some(text.to_owned());
                    let accepted = event
                        .journal_n
                        .or_else(|| event.payload["accepted_event_n"].as_u64())
                        .filter(|_| {
                            event.turn_id.is_some() && event.turn_id == self.current_turn_id
                        });
                    if let Some(n) = accepted {
                        if event.payload["attachments"]
                            .as_array()
                            .is_some_and(|items| items.iter().any(|item| item["is_image"] == true))
                        {
                            self.pending_image_input = Some((n, n, view.entries.len() - 1));
                        } else if event.payload["steer"] == true
                            && event.payload["steer_qid"]
                                .as_str()
                                .is_some_and(|id| !id.trim().is_empty())
                            && !text.trim().is_empty()
                            && event.payload["has_media"] != true
                            && event.payload.get("attachments").is_none()
                        {
                            self.pending_image_input = previous
                                .filter(|(_, latest, _)| n > *latest)
                                .map(|(input, _, row)| (input, n, row));
                        }
                    }
                }
            }
            "thinking" | "thinking_delta" => {
                // Older daemons also sent untyped provider reasoning here.
                // Only a qualified frame tied to a response can be shown.
                if visible_reasoning(&event.payload).is_none() {
                    return;
                }
                if self.turn_terminal {
                    self.diagnostics
                        .push("late thinking event ignored after terminal turn".into());
                    return;
                }
                self.upsert_thinking(view, theme, event);
            }
            "assistant" | "assistant_committed" => {
                if self.turn_terminal {
                    self.diagnostics
                        .push("late assistant event ignored after terminal turn".into());
                    return;
                }
                if let Some(text) = event.payload.get("text").and_then(Value::as_str) {
                    self.commit_assistant(event, text, view, theme);
                }
            }
            "assistant_delta" | "text" => {
                if self.turn_terminal {
                    self.diagnostics
                        .push("late text delta ignored after terminal turn".into());
                    return;
                }
                if let Some(text) = event.payload.get("text").and_then(Value::as_str) {
                    self.select_assistant_response(event);
                    if event.turn_id.is_some()
                        && self.assistant_seen_in_turn
                        && !self.assistant_open
                    {
                        // Late deltas cannot reopen a sealed journal answer.
                        return;
                    }
                    self.assistant_delta_n = event.event_n.filter(|_| transport);
                    self.assistant_text.push_str(text);
                    self.ensure_assistant(view, theme, event);
                    if let Some(id) = self.assistant_entry_id.as_deref() {
                        view.replace_speech_by_id(id, self.assistant_text.clone(), theme);
                    }
                    view.set_generation(GenerationState::Generating);
                }
            }
            "turn_start" => {
                if let Some(boundary) = event
                    .payload
                    .get("context_boundary_n")
                    .and_then(Value::as_u64)
                {
                    if self
                        .context_request
                        .as_ref()
                        .is_some_and(|current| boundary < current.context_n)
                    {
                        self.diagnostics
                            .push("turn_start for an older request boundary ignored".into());
                        return;
                    }
                    self.observe_context_boundary(boundary);
                }
                // Record the accepted boundary position only after the
                // context-boundary validation above. A rejected older request
                // must not fence out valid current-turn frames.
                // Only the live transport counter seeds the fence: journal
                // positions belong to another sequence domain, and a live
                // counter can restart low after a reconnect.
                if let Some(position) = event.event_n.filter(|_| !self.in_replay_mode) {
                    self.turn_start_event_n =
                        Some(self.turn_start_event_n.unwrap_or_default().max(position));
                }
                let receipt = client_receipt(event);
                // Legacy daemons can repeat this boundary, including
                // `resumed: true`, while one response is still in progress.
                // Only a terminal or absent local response gets a new anchor.
                let preserve_legacy_response = receipt.is_some()
                    && self.local_response_anchor.is_some()
                    && !self.turn_terminal;
                if !preserve_legacy_response {
                    self.local_response_anchor = receipt.map(str::to_owned);
                    self.pending_image_input = None;
                    self.current_turn_id = event.turn_id.clone().or_else(|| {
                        event
                            .payload
                            .get("turn_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    });
                    self.assistant_text.clear();
                    // A turn boundary is not an empty assistant message. Materialize
                    // the response only when text or an authoritative reply arrives.
                    self.assistant_open = false;
                    self.assistant_seen_in_turn = false;
                    self.assistant_entry_id = None;
                    self.turn_entry_start = view.entries.len();
                    self.cleared_prose.clear();
                    self.thinking_streams.clear();
                    self.live_notes.clear();
                    self.after_tool = None;
                    self.tool_calls.clear();
                    self.launched.clear();
                    self.tool_timings
                        .retain(|_, timing| matches!(timing, ToolTiming::Settled(_)));
                    self.refused_words.clear();
                    self.turn_terminal = false;
                    self.turn_end_seen = false;
                    // A new turn owns its own outcome: the previous turn's
                    // STOP badge must not bleed into it, and the error band's
                    // cause is the failed turn's fact — the transcript keeps
                    // the failure row, so the header returns to facts until a
                    // new error replaces it.
                    view.stop_reason = None;
                    view.latest_error = None;
                    // F6a4: a new turn starts a new provider attempt; the
                    // previous attempt's observation is no longer current and
                    // its fact must not bleed into this turn's meter.
                    self.clear_context_observation(view);
                }
                view.set_generation(GenerationState::Waiting);
            }
            "turn_suspend" => {
                // Suspension is non-terminal: preserve the streamed response so
                // daemon-owned resume can continue appending to the same row.
                self.diagnostics
                    .push("turn suspended; resume remains daemon-owned".into());
                view.set_generation(GenerationState::Suspended);
            }
            "turn_end" => {
                // A terminal error may have sealed the stream already. Its
                // first turn_end still announces the failure exactly once.
                let first_end = !self.turn_end_seen;
                let terminal_error = first_end && self.turn_terminal;
                self.turn_end_seen = true;
                self.settle_retry_note(view, theme);
                if let Some(usage) = turn_end_usage {
                    usage.apply(view);
                }
                // `turn_end.reply` is the daemon's authoritative final answer.
                // It reconciles the open response in place rather than being
                // appended as another speech row; an explicitly empty reply is
                // authoritative too.  Legacy frames without a reply preserve
                // the last streamed/committed text.
                let reply = event.payload.get("reply").and_then(Value::as_str);
                if let Some(reply) = reply {
                    if self.assistant_seen_in_turn {
                        if let Some(id) = self.assistant_entry_id.as_deref() {
                            view.replace_speech_by_id(id, reply.to_owned(), theme);
                        }
                    } else if !reply.is_empty() {
                        self.assistant_text = reply.to_owned();
                        self.ensure_assistant(view, theme, event);
                        if let Some(id) = self.assistant_entry_id.as_deref() {
                            view.replace_speech_by_id(id, reply.to_owned(), theme);
                        }
                    }
                    self.assistant_text = reply.to_owned();
                } else if self.assistant_seen_in_turn {
                    if let Some(id) = self.assistant_entry_id.as_deref() {
                        view.replace_speech_by_id(id, self.assistant_text.clone(), theme);
                    }
                }
                self.assistant_open = false;
                self.turn_terminal = true;
                if let Some(stop_reason) = turn_end_stop_reason {
                    if first_end && stop_reason == "budget" {
                        let label = kepik_types::turn_limit_label(event.payload["axis"].as_str());
                        view.push_activity(
                            format!("turn-limit:{identity}"),
                            '·',
                            label.to_owned(),
                            "note",
                            theme,
                        );
                    }
                    view.stop_reason = Some(stop_reason);
                }
                // §6.2: rows still running at turn_end would spin forever —
                // sweep every still-Running call of this turn to the explicit
                // `interrupted before receipt` state instead. Resolved calls
                // (any terminal outcome) are untouched.
                let still_running: Vec<String> = self
                    .tool_calls
                    .keys()
                    .filter(|call_id| {
                        view.entries.iter().any(|entry| {
                            entry.id == format!("activity:{call_id}")
                                && crate::tool_grouping::classify_status(entry.status.as_deref())
                                    == crate::tool_grouping::Outcome::Running
                        })
                    })
                    .cloned()
                    .collect();
                for call_id in &still_running {
                    self.tool_timings.remove(call_id);
                    view.update_activity(
                        &format!("activity:{call_id}"),
                        "interrupted before receipt",
                        theme,
                    );
                }
                // A failed turn must stay failure-shaped. Resetting Idle here
                // produced the contradictory "TURN idle ... STOP error"
                // footer while the error band still showed the cause. The
                // wire `status` is authoritative; the legacy `reason` is the
                // fallback. The next turn_start clears the stop badge.
                let outcome = ["status", "reason"]
                    .into_iter()
                    .find_map(|key| event.payload.get(key)?.as_str());
                let failed = terminal_error || outcome == Some("error");
                view.set_generation(if failed {
                    GenerationState::Error
                } else {
                    GenerationState::Idle
                });
                // M3 Expressive rank 9 (bell policy + toast edge): arm the
                // presentation signals ONLY on a live terminal edge. Replay
                // (attach/history) never rings or toasts; a duplicate turn_end
                // / resync re-delivery never double-rings.
                // The toast announces EVERY outcome (failure too); the bell is
                // an accessibility alert reserved for a CONFIRMED clean Ok
                // completion — refused/timeout/uncertain/interrupted/error
                // never ring. Motion never lies; failure is never celebrated.
                if !self.in_replay_mode && first_end {
                    self.turn_toast_pending = true;
                    // The authoritative confirmed-clean fact: identical to the
                    // bell condition. The toast's accent pulse reads this so it
                    // requires the SAME fact as the bell — a contradictory wire
                    // frame (status:"error", stop_reason:"done") classifies Ok
                    // but is failed, and must never be celebrated.
                    let clean = !failed
                        && crate::tool_grouping::classify_status(view.stop_reason.as_deref())
                            == crate::tool_grouping::Outcome::Ok;
                    self.turn_toast_clean = clean;
                    if clean {
                        self.should_emit_bell_on_turn_end = true;
                    }
                }
            }
            "error" => {
                let actual_error = ["text", "message", "error"]
                    .into_iter()
                    .find_map(|key| event.payload.get(key)?.as_str().filter(|s| !s.is_empty()));
                let service_error = crate::service::error_words(&event.payload, actual_error);
                let refusal = service_error
                    .as_ref()
                    .filter(|(headline, _)| *headline == crate::service::DENIED.0)
                    .map(|(_, text)| text.as_str());
                // Never retain a credential echo, including a late diagnostic.
                let actual_error = refusal.or(actual_error);
                let terminal = event.payload.get("terminal").and_then(Value::as_bool);
                // A late stream diagnostic cannot cancel an announced retry.
                if terminal == Some(false) && view.provider_retry.is_some() {
                    if let Some(message) = actual_error {
                        self.diagnostics.push(message.to_owned());
                    }
                    return;
                }
                // Live errors and replayed journal rows share a checked code.
                // Unknown wire values must never become terminal text.
                let usage_code = event.payload["provider_code"].as_str().filter(|code| {
                    refusal.is_none()
                        && terminal != Some(false)
                        && kepik_types::is_provider_usage_limit(code)
                });
                let display_error = match usage_code {
                    Some(code @ kepik_types::CHATGPT_USAGE_LIMIT) => Some(format!(
                        "Usage limit reached. Check the active account at {} before continuing. ({code})",
                        kepik_types::CHATGPT_USAGE_URL
                    )),
                    Some(code) => Some(format!(
                        "Usage limit reached. Check the active account's usage before continuing. ({code})"
                    )),
                    None => match &service_error {
                        Some((headline, _)) => Some((*headline).to_owned()),
                        None => actual_error.map(sanitize_latest_error),
                    },
                };
                // Retain daemon-provided failure context before adding the
                // diagnostic. A later successful event must not clear it.
                if let Some(error) = &display_error {
                    view.latest_error = Some(error.clone());
                }
                self.diagnostics.push(
                    actual_error
                        .unwrap_or("daemon reported an error")
                        .to_owned(),
                );
                // A failed turn must leave a transcript row, not only a header
                // band: without one, the ledger shows the user prompt and
                // nothing after it, and scrolling can never recover the cause.
                // Only terminal error frames (and the Python shape without the
                // flag, whose error ends the turn) create the row; a
                // terminal:false provider-stream error must not.
                if terminal != Some(false) {
                    self.turn_terminal = true;
                    let turn_id = event
                        .turn_id
                        .clone()
                        .or_else(|| {
                            event
                                .payload
                                .get("turn_id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .or_else(|| self.current_turn_id.clone())
                        .unwrap_or_else(|| "legacy".into());
                    // The band has room for one sentence; the row has the rest.
                    let text = service_error
                        .map(|(_, text)| text)
                        .or(display_error)
                        .unwrap_or_else(|| "daemon reported an error".into());
                    view.push_activity(format!("turn-error:{turn_id}"), '!', text, "failed", theme);
                }
                view.set_generation(GenerationState::Error);
            }
            "action" | "tool" => {
                let call_id = event
                    .payload
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown-call");
                let tool = event
                    .payload
                    .get("tool")
                    .or_else(|| event.payload.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown tool");
                let target = agent_text::target(&view.swarm, tool, &event.payload["arguments"]);
                let marker = match tool {
                    "exec" | "proc" => '$',
                    "edit" | "write" => '<',
                    _ => '>',
                };
                if let std::collections::hash_map::Entry::Vacant(slot) =
                    self.tool_calls.entry(call_id.to_owned())
                {
                    slot.insert(self.assistant_entry_id.take());
                    self.assistant_open = false;
                    self.assistant_seen_in_turn = false;
                    self.assistant_text.clear();
                    self.after_tool = Some(call_id.to_owned());
                    // Reused IDs must not inherit an earlier turn's timing.
                    self.tool_timings.remove(call_id);
                    if !self.in_replay_mode
                        && !self.resync_required
                        && event
                            .payload
                            .get("call_id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| !id.is_empty())
                    {
                        self.tool_timings
                            .insert(call_id.to_owned(), ToolTiming::Live(now));
                    }
                }
                view.push_activity(
                    format!("activity:{}", call_id),
                    marker,
                    format!("{tool} {target}").trim_end().to_owned(),
                    "running",
                    theme,
                );
            }
            "tool_result" | "result" => {
                let call_id = event
                    .payload
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown-call");
                // A launch receipt says that the child started. Its card
                // follows the child from here.
                let child = event.payload["meta"]["subagent_handle"]
                    .as_str()
                    .filter(|_| event.payload["meta"]["launched"] == true);
                // A later neutral frame must never erase a refusal.
                let status = if let Some(refused) = self.refused_words.get(call_id) {
                    refused.clone()
                } else if let Some(handle) = child {
                    view.name_launch(call_id, handle);
                    let agent = view.swarm.agents.iter().find(|a| a.handle == handle);
                    match agent.filter(|agent| agent.terminal) {
                        Some(agent) => agent.status.clone(),
                        None => {
                            self.launched.insert(handle.to_owned(), call_id.to_owned());
                            "running".to_owned()
                        }
                    }
                } else {
                    let candidate = tool_result_status(&event.payload).to_owned();
                    if classify_status(Some(&candidate)) == Outcome::Refused {
                        self.refused_words
                            .insert(call_id.to_owned(), candidate.clone());
                    }
                    candidate
                };
                let source_text = event
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|_| child.is_none())
                    .unwrap_or_default();
                let tool = event
                    .payload
                    .get("tool")
                    .or_else(|| event.payload.get("name"));
                let reports = tool
                    .filter(|tool| *tool == "wait_agent")
                    .and_then(|_| agent_text::waited(&view.swarm, source_text));
                let source_text = reports.as_deref().unwrap_or(source_text);
                let (text, output_omitted_chars) = bounded_tool_output(source_text);
                if !self.tool_calls.contains_key(call_id) {
                    let prefix = format!(
                        "unpaired result for {}: ",
                        call_id.chars().take(128).collect::<String>()
                    );
                    let prefix_chars = prefix.chars().count();
                    let body_budget = crate::state::TOOL_OUTPUT_MAX.saturating_sub(prefix_chars);
                    let kept_output = text.chars().take(body_budget).collect::<String>();
                    let additionally_omitted = text.chars().count().saturating_sub(body_budget);
                    let omitted = output_omitted_chars
                        .unwrap_or(0)
                        .saturating_add(additionally_omitted);
                    let omitted = (omitted > 0).then_some(omitted);
                    let description = format!("{prefix}{kept_output}");
                    let unpaired_id = format!("unpaired-result:{}", identity);
                    let description = if source_text.is_empty() {
                        view.entries
                            .iter()
                            .find(|entry| entry.id == unpaired_id)
                            .map(|entry| entry.raw_text.clone())
                            .unwrap_or(description)
                    } else {
                        description
                    };
                    let omitted = if source_text.is_empty() {
                        view.entries
                            .iter()
                            .find(|entry| entry.id == unpaired_id)
                            .and_then(|entry| entry.output_omitted_chars)
                            .or(omitted)
                    } else {
                        omitted
                    };
                    view.push_activity_with_projection(
                        unpaired_id,
                        '!',
                        description,
                        "outcome unknown",
                        tool_result_receipt_id,
                        tool_result_diff,
                        omitted,
                        theme,
                    );
                    self.diagnostics
                        .push(format!("unpaired tool result for call {call_id}"));
                } else {
                    let terminal = classify_status(Some(&status)) != Outcome::Running;
                    let updated = view.update_activity_result_with_projection(
                        call_id,
                        &text,
                        status,
                        tool_result_receipt_id,
                        tool_result_diff,
                        output_omitted_chars,
                        theme,
                    );
                    if updated && terminal {
                        self.settle_timing(call_id, now);
                    }
                }
            }
            "approve_request" | "ask_request" => {
                let gate_id = gate_id_from_payload(&event.payload)
                    .unwrap_or_else(|| "unknown-gate".to_owned());
                let (kind, description_field, default_description) = if event.event == "ask_request"
                {
                    (GateKind::Ask, "question", "answer required")
                } else {
                    (GateKind::Approval, "desc", "approval required")
                };
                let description = event
                    .payload
                    .get("description")
                    .and_then(Value::as_str)
                    .or_else(|| event.payload.get(description_field).and_then(Value::as_str))
                    .unwrap_or(default_description);
                let options = event
                    .payload
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let gate = PendingGate {
                    gate_id,
                    session_id: event.session_id.clone(),
                    kind,
                    description: description.to_owned(),
                    call_id: event
                        .payload
                        .get("call_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    fingerprint: event
                        .payload
                        .get("fingerprint")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    preview: event
                        .payload
                        .get("preview")
                        .and_then(Value::as_str)
                        .or_else(|| event.payload.get("diff").and_then(Value::as_str))
                        .map(str::to_owned),
                    options,
                    multiple: event
                        .payload
                        .get("multiple")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                };
                // Always create transcript entry via upsert_gate_row.
                Self::upsert_gate_row(&gate, view, theme);
                // Only set as pending during live mode. During replay, gates are
                // reconciled from attach result's pending_gates after replay completes.
                let scope = (gate.kind == GateKind::Approval)
                    .then(|| parse_gate_scope(&event.payload))
                    .flatten();
                if !self.in_replay_mode {
                    // M3 Expressive rank 9 (bell policy): ring ONLY when the
                    // pending gate transitions None->Some or to a DIFFERENT
                    // gate (the generation bump). A re-synced identical gate
                    // never double-rings; replay/attach never reaches here.
                    let prior_generation = self.pending_gate_generation;
                    self.set_pending_gate_with_scope(Some(gate), scope);
                    if self.pending_gate_generation != prior_generation {
                        self.should_emit_bell_on_gate = true;
                    }
                }
            }
            "approve_response" | "ask_response" => {
                let gate_id = gate_id_from_payload(&event.payload)
                    .unwrap_or_else(|| "unknown-gate".to_owned());
                let kind = if event.event == "ask_response" {
                    GateKind::Ask
                } else {
                    GateKind::Approval
                };
                let status = event
                    .payload
                    .get("decision")
                    .or_else(|| event.payload.get("answer"))
                    .and_then(Value::as_str)
                    .unwrap_or("answered");
                self.resolve_gate(&kind, &gate_id, status, view, theme);
                self.diagnostics
                    .push(format!("approval response: {}", event.identity_key()));
            }
            "provider_retry" => {
                let turn = event
                    .turn_id
                    .as_deref()
                    .or_else(|| event.payload["turn_id"].as_str());
                if !self.in_replay_mode
                    && !self.turn_terminal
                    && turn.is_some()
                    && turn == self.current_turn_id.as_deref()
                    && matches!(
                        view.generation,
                        GenerationState::Waiting
                            | GenerationState::Generating
                            | GenerationState::Error
                    )
                {
                    if let Some(retry) = crate::service::ProviderRetry::from_wire(&event.payload) {
                        // A stream error can arrive just before the retry.
                        // Only the explicit retry supersedes its error band.
                        if view.generation == GenerationState::Error {
                            view.latest_error = None;
                            view.set_generation(GenerationState::Waiting);
                        }
                        view.provider_retry = Some(retry);
                        Self::offer_to_stop_retries(turn.unwrap_or_default(), view, theme);
                    }
                }
            }
            "provider_request" => {
                let Some(request) = context_request_frame else {
                    return;
                };
                if self.context_request.as_ref().is_some_and(|current| {
                    self.context_boundary_watermark
                        .is_some_and(|boundary| boundary >= current.context_n)
                }) {
                    self.diagnostics
                        .push("provider_request before current turn/model boundary ignored".into());
                    return;
                }
                // A request row is the freshness boundary. Any previous
                // completion belongs to an older attempt, even when its live
                // copy arrives late after this frame. The durable watermark is
                // independent of the visible fact and transcript cursor.
                if self.context_is_newer_than_watermark(&request)
                    && self
                        .context_request
                        .as_ref()
                        .is_none_or(|current| request.context_n > current.context_n)
                {
                    if request.turn_id == self.current_turn_id && !self.turn_terminal {
                        // Short retries start another request without a countdown.
                        if view.generation == GenerationState::Error {
                            view.latest_error = None;
                            view.set_generation(GenerationState::Waiting);
                        }
                        // A retry starts a new request without a provider_done.
                        // Only the open delta of that exact attempt can be
                        // withdrawn. A replayed answer may already have sealed it.
                        if let (Some(previous), Some(turn), Some(active)) = (
                            &self.context_request,
                            &request.turn_id,
                            &self.assistant_entry_id,
                        ) {
                            if previous.turn_id == request.turn_id
                                && previous.request_id != request.request_id
                                && *active == format!("assistant:{turn}:{}", previous.request_id)
                            {
                                self.close_response(view, theme, !self.context_done);
                            }
                        }
                        self.after_tool = None;
                        if let Some((n, _, row)) = self
                            .pending_image_input
                            .filter(|(_, latest, _)| *latest < request.context_n)
                        {
                            self.pending_image_input = None;
                            if event.payload["omitted_input_media_n"].as_u64() == Some(n) {
                                let detail = kepik_types::InputImageOmission::parse(
                                    &event.payload["input_image_omission"],
                                );
                                view.mark_omitted_images(row, detail, theme);
                            }
                        }
                    }
                    self.context_watermark = Some(request.context_n);
                    view.provider_retry = None;
                    self.settle_retry_note(view, theme);
                    view.context_observation = None;
                    self.context_request = Some(request);
                    self.context_done = false;
                }
            }
            "provider_done" => {
                let Some(observation) = context_done_frame else {
                    return;
                };
                let request_id = event.payload.get("request_id").and_then(Value::as_str);
                let turn_id = event
                    .turn_id
                    .as_deref()
                    .or_else(|| event.payload.get("turn_id").and_then(Value::as_str));
                let model = event.payload.get("model").and_then(Value::as_str);
                let Some(current) = self.context_request.as_ref() else {
                    return;
                };
                if request_id != Some(current.request_id.as_str())
                    || turn_id != current.turn_id.as_deref()
                    || model != current.model.as_deref()
                {
                    return;
                }
                // Only a new request ends a retry wait. This may be a late completion.
                view.context_observation = observation;
                self.context_done = true;
            }
            "usage" => {
                if let Some(usage) = usage_event {
                    usage.apply(view);
                }
            }
            // Replaying attempts and effect boundaries must not add warnings
            // alongside a terminal error or receipt. Opaque artifacts and
            // adapter metadata also stay out of the transcript.
            "artifact" | "finish_metadata" | "provider_error" | "provider_cancelled" | "retry"
            | "effect_started" | "budget" => {}
            // Journal bookkeeping that attach replays. The queue, the user row,
            // the gate or the turn outcome already shows what each one records.
            "steer"
            | "queue_claimed"
            | "quality_check"
            | "quality_completion_honesty"
            | "review_cancelled"
            | "context_review"
            | "context_handoff"
            | "recovery_acknowledged"
            | "clarification"
            | "assumption" => {}
            // P4: an engine-emitted announcement (a capability transition, a
            // telemetry persistence failure). It is not transcript content and
            // carries no receipt, so it is a quiet activity line — never a
            // warning about a kind the client should have understood.
            "note" => {
                if let Some(text) = note_text {
                    // The journal and live copies can arrive in either order.
                    // Keep a single reminder per turn, separate from the timer.
                    match text.as_str() {
                        "The provider timed out (HTTP 524). Kepik will retry automatically. You can stop at any time."
                        | "The service is slow to answer. Kepik will retry automatically. You can stop at any time." => {
                            let turn = self.current_turn_id.as_deref().unwrap_or(&identity);
                            let id = format!("note:slow-service:{turn}");
                            let words = if event.journal_n.is_some() {
                                if view.entries.iter().any(|entry| entry.id == id) {
                                    return;
                                }
                                Self::RETRY_HISTORY
                            } else {
                                Self::RETRY_ACTION
                            };
                            view.push_activity(id, '·', words.to_owned(), "note", theme);
                        }
                        text => self.push_note(event, &identity, text, view, theme),
                    }
                }
            }
            "subagent_message" => {
                if let Some(text) = agent_text::collected(&view.swarm, &event.payload) {
                    self.push_note(event, &identity, &text, view, theme);
                    return;
                }
                let field = |key: &str| {
                    event.payload[key]
                        .as_str()
                        .filter(|text| !text.trim().is_empty())
                };
                let Some(text) = field("text") else {
                    self.diagnostics
                        .push("subagent_message ignored: text must be a non-empty string".into());
                    return;
                };
                let from = field("from_name")
                    .or_else(|| field("from_handle"))
                    .unwrap_or("subagent");
                let to = field("to_name")
                    .or_else(|| field("to_handle"))
                    .unwrap_or("parent");
                let text = format!("{from} → {to}: {text}");
                self.push_note(event, &identity, &text, view, theme);
            }
            "review" => {
                // Parsing happened before identity bookkeeping; malformed
                // reviews cannot partially overwrite the prior snapshot.
                if let Some(review) = review_snapshot {
                    view.review = Some(review);
                }
            }
            "todo" => {
                // Parsing happened before identity bookkeeping; this replace is
                // therefore atomic and identical snapshots are idempotent.
                if let Some(snapshot) = todo_snapshot {
                    view.replace_tasks(snapshot.tasks);
                    if let Some(notes) = snapshot.notes {
                        view.working_notes = notes;
                    }
                }
            }
            "compact" => {
                // Numeric fields were atomically validated before identity
                // bookkeeping; prose summary/facts are never projected.
                if let Some(receipt) = compact {
                    view.push_compact_receipt(
                        format!("compact:{identity}"),
                        receipt.covers,
                        receipt.upto_n,
                        theme,
                    );
                }
            }
            "queue_added" | "queue_updated" | "queue_injected" | "queue_cancelled"
            | "queue_state" => {
                // Each queue frame must contain an explicit complete array.
                // Missing/malformed data is not an authoritative empty queue.
                let Some(queue) = event.payload.get("queue").and_then(Value::as_array) else {
                    self.diagnostics
                        .push("queue snapshot ignored: queue must be an array".into());
                    return;
                };
                let revision = match queue_revision(&event.payload) {
                    Ok(revision) => revision,
                    Err(error) => {
                        self.diagnostics
                            .push(format!("queue snapshot ignored: {error}"));
                        return;
                    }
                };
                if self.apply_queue_snapshot(queue.clone(), revision, view)
                    && matches!(event.event.as_str(), "queue_cancelled" | "queue_state")
                {
                    let count = self.queue.len();
                    let status = if event.event == "queue_cancelled" {
                        "cancelled"
                    } else {
                        "queued"
                    };
                    self.diagnostics
                        .push(format!("queue {status}: {count} item(s)"));
                }
            }
            EVENT_SUBAGENT_SPAWN
            | EVENT_SUBAGENT_PROGRESS
            | EVENT_SUBAGENT_STEER
            | EVENT_SUBAGENT_REPORT
            | EVENT_SUBAGENT_LEASE_RELEASED
            | EVENT_SUBAGENT_FINISH
            | EVENT_SUBAGENT_TERMINAL => {
                if let Some(frame) = subagent_frame {
                    let finish = match &frame {
                        ParsedSubagentFrame::ChildFinish(finish) => Some(finish.clone()),
                        _ => None,
                    };
                    apply_subagent_frame(frame, view);
                    let call = finish
                        .as_ref()
                        .and_then(|finish| self.launched.remove(&finish.handle));
                    if let (Some(finish), Some(call)) = (finish, call) {
                        let error = finish.error.as_deref().unwrap_or_default();
                        view.update_activity_result(&call, error, finish.status, theme);
                        self.settle_timing(&call, now);
                    }
                }
            }
            EVENT_DT_ROUTE | EVENT_DT_PHASE | EVENT_DT_CANDIDATE | EVENT_DT_PROBE
            | EVENT_DT_CRITIQUE | EVENT_DT_SCORE | EVENT_DT_SCRATCH | EVENT_DT_NULLSPACE
            | EVENT_DT_BUDGET | EVENT_DT_VERIFY | EVENT_DT_LEMMA | EVENT_DT_DIVERSIFY
            | EVENT_DT_REVISE => {
                if let Some(frame) = deepthink_frame {
                    apply_deepthink_frame(frame, &identity, view, theme);
                }
            }
            "permissions" => {
                if let Some(posture) = event
                    .payload
                    .get("posture")
                    .and_then(Value::as_str)
                    .and_then(parse_effects_posture)
                {
                    if let Some(composer) = view.composer.as_mut() {
                        composer.effects_posture = posture;
                    }
                }
            }
            // Another client changed the level, or the service facts arrived.
            "reasoning" => {
                crate::settings::Settings::live_reasoning(view, &event.payload, &event.session_id);
            }
            "resync_required" => {
                // Session-scoped daemon marker: this client lagged the live
                // broadcast and frames were dropped before the daemon closed
                // the socket. The session actor keeps running, so this is not
                // a turn failure; authority is restored by reconnect + attach
                // replay (since_event_n), never by guessing at the gap.
                self.resync_required = true;
                self.tool_timings
                    .retain(|_, timing| matches!(timing, ToolTiming::Settled(_)));
                self.diagnostics.push(
                    "daemon dropped live events; reconnect to replay authoritative state".into(),
                );
                view.push_activity(
                    format!("resync:{}", identity),
                    '!',
                    "live events were dropped; reconnecting replays the session journal".to_owned(),
                    "resync",
                    theme,
                );
            }
            unknown => {
                view.push_activity(
                    format!("unknown:{}", identity),
                    '!',
                    format!("unrecognized daemon event: {unknown}"),
                    "unknown",
                    theme,
                );
                self.diagnostics
                    .push(format!("unknown daemon event preserved: {unknown}"));
            }
        }
    }

    pub fn pending_gate_generation(&self) -> u64 {
        self.pending_gate_generation
    }

    fn set_pending_gate(&mut self, gate: Option<PendingGate>) {
        self.set_pending_gate_with_scope(gate, None);
    }

    fn set_pending_gate_with_scope(
        &mut self,
        gate: Option<PendingGate>,
        scope: Option<ApprovalScope>,
    ) {
        if self.pending_gate != gate {
            self.pending_gate_generation = self.pending_gate_generation.saturating_add(1);
            self.pending_gate = gate;
        }
        self.pending_gate_scope = self.pending_gate.as_ref().and(scope);
    }

    /// Apply a positively acknowledged decision to the same gate projection
    /// that was sent. A late response cannot complete a replacement gate, even
    /// if its kind/id were reused. This does not fabricate a journal event.
    pub fn complete_gate(
        &mut self,
        gate: &PendingGate,
        generation: u64,
        status: &str,
        view: &mut ViewState,
        theme: &Theme,
    ) -> bool {
        if generation != self.pending_gate_generation
            || !self.pending_gate.as_ref().is_some_and(|pending| {
                pending.kind == gate.kind
                    && pending.gate_id == gate.gate_id
                    && pending.session_id == gate.session_id
            })
        {
            return false;
        }
        self.resolve_gate(&gate.kind, &gate.gate_id, status, view, theme);
        true
    }

    fn resolve_gate(
        &mut self,
        kind: &GateKind,
        gate_id: &str,
        status: &str,
        view: &mut ViewState,
        theme: &Theme,
    ) {
        let entry_id = gate_entry_id(kind, gate_id);
        if view.entries.iter().any(|entry| {
            entry.id == entry_id
                && entry
                    .status
                    .as_deref()
                    .is_some_and(|status| status.starts_with("waiting for"))
        }) {
            if *kind == GateKind::Ask {
                // The answer is a body fact; the status is the decision word,
                // so the resolved record reads success, not the uncertain
                // voice (spec §6.6).
                view.update_gate_answer(&entry_id, status, theme);
            } else {
                view.update_gate(&entry_id, status, theme);
            }
        }
        if self
            .pending_gate
            .as_ref()
            .is_some_and(|gate| gate.kind == *kind && gate.gate_id == gate_id)
        {
            self.set_pending_gate(None);
        }
    }

    pub fn restore_gate(&mut self, gate: PendingGate, view: &mut ViewState, theme: &Theme) {
        Self::upsert_gate_row(&gate, view, theme);
        self.set_pending_gate(Some(gate));
    }

    fn upsert_gate_row(gate: &PendingGate, view: &mut ViewState, theme: &Theme) {
        let status = match gate.kind {
            GateKind::Approval => "waiting for operator · y allow / n deny",
            GateKind::Ask => "waiting for answer · choose an option",
        };
        let mut text = gate.description.clone();
        if let Some(preview) = &gate.preview {
            text.push_str("\n\n");
            text.push_str(preview);
        }
        if !gate.options.is_empty() {
            text.push_str("\n\n");
            for (index, option) in gate.options.iter().enumerate() {
                if index > 0 {
                    text.push('\n');
                }
                text.push_str(&format!("{}. {option}", index + 1));
            }
        }
        view.push_gate(
            gate_entry_id(&gate.kind, &gate.gate_id),
            text,
            status,
            theme,
        );
    }

    fn seed_legacy_anchor(&mut self, event: &WireEvent) {
        if self.local_response_anchor.is_none()
            && !self.turn_terminal
            && matches!(
                event.event.as_str(),
                "assistant"
                    | "assistant_committed"
                    | "assistant_delta"
                    | "text"
                    | "thinking"
                    | "thinking_delta"
                    | "action"
                    | "tool"
                    | "tool_result"
                    | "result"
                    | "turn_end"
            )
        {
            self.local_response_anchor = client_receipt(event).map(str::to_owned);
        }
    }

    fn settle_timing(&mut self, call_id: &str, now: Instant) {
        if let Some(ToolTiming::Live(started)) = self.tool_timings.get(call_id) {
            if let Some(elapsed) = now
                .checked_duration_since(*started)
                .filter(|_| !self.in_replay_mode && !self.resync_required)
            {
                self.tool_timings
                    .insert(call_id.to_owned(), ToolTiming::Settled(elapsed));
            } else {
                self.tool_timings.remove(call_id);
            }
        }
    }

    const RETRY_ACTION: &str = "You can stop automatic retries at any time.";
    const RETRY_HISTORY: &str = "The service was slow to answer. Kepik scheduled another attempt.";

    /// The engine sends this note once per turn. Each later wait reuses it.
    fn offer_to_stop_retries(turn: &str, view: &mut ViewState, theme: &Theme) {
        let id = format!("note:slow-service:{turn}");
        if view.entries.iter().any(|entry| entry.id == id) {
            view.push_activity(id, '·', Self::RETRY_ACTION.into(), "note", theme);
        }
    }

    /// The advice to stop only makes sense while a wait is running.
    fn settle_retry_note(&self, view: &mut ViewState, theme: &Theme) {
        let Some(turn) = &self.current_turn_id else {
            return;
        };
        let id = format!("note:slow-service:{turn}");
        if view
            .entries
            .iter()
            .skip(self.turn_entry_start)
            .any(|entry| entry.id == id && entry.raw_text == Self::RETRY_ACTION)
        {
            view.push_activity(id, '·', Self::RETRY_HISTORY.into(), "note", theme);
        }
    }

    /// The daemon journals a note before sending a live copy that does not name
    /// its row. Within a turn, each journal row claims one identical live note.
    fn push_note(
        &mut self,
        event: &WireEvent,
        identity: &str,
        text: &str,
        view: &mut ViewState,
        theme: &Theme,
    ) {
        let text: String = text
            .chars()
            .map(|character| {
                if character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .take(NOTE_TEXT_MAX)
            .collect();
        if event.journal_n.is_none() {
            self.live_notes.push(text.clone());
        } else if let Some(index) = self.live_notes.iter().position(|note| *note == text) {
            self.live_notes.swap_remove(index);
            return;
        }
        view.push_activity(format!("note:{identity}"), '·', text, "note", theme);
    }

    /// Forget the rendered rows, but remember which prose the cumulative
    /// commit will repeat. The answer still being written stays on screen.
    pub fn clear_visible_transcript(&mut self, view: &mut ViewState, theme: &Theme) {
        let open = self
            .assistant_entry_id
            .clone()
            .filter(|_| self.assistant_open);
        for entry in view.entries.iter().skip(self.turn_entry_start) {
            if matches!(entry.kind, EntryKind::Speech { is_user: false })
                && open.as_deref() != Some(entry.id.as_str())
            {
                self.cleared_prose.push_str(&entry.raw_text);
            }
        }
        view.clear_visible_transcript();
        self.turn_entry_start = 0;
        self.pending_image_input = None;
        if let Some(id) = open {
            view.push_turn_with_id(id, self.assistant_text.clone(), false, theme);
        }
    }

    fn upsert_thinking(&mut self, view: &mut ViewState, theme: &Theme, event: &WireEvent) {
        let Some(response_id) = event
            .payload
            .get("response_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let Some(text) = event
            .payload
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        else {
            return;
        };
        let local_anchor = client_receipt(event).and(self.local_response_anchor.as_deref());
        let turn_id = local_anchor
            .or(event
                .turn_id
                .as_deref()
                .or_else(|| event.payload.get("turn_id").and_then(Value::as_str))
                .or(self.current_turn_id.as_deref()))
            .unwrap_or("legacy");
        let id = format!("thinking:{}:{turn_id}:{response_id}", event.session_id);
        let stream = self.thinking_streams.entry(id.clone()).or_default();
        let delta = |text| crate::reasoning::ReasoningDelta {
            id: id.clone(),
            response_id,
            text,
            raw: visible_reasoning(&event.payload) == Some(true),
            elapsed_ms: event.payload.get("elapsed_ms").and_then(Value::as_u64),
        };
        if !is_thinking_spool(event) {
            if event.event_n.is_some() && event.event_n <= stream.through {
                return;
            }
            stream.text.push_str(text);
            view.apply_reasoning(delta(text), false, theme);
            return;
        }
        // Groups arrive in order and are complete. Compare each one with the
        // live text after the last confirmed group, at the same offset.
        let start = stream.confirmed;
        stream.confirmed += text.len();
        stream.through = stream.through.max(event.event_n);
        if stream.text[start..].starts_with(text) {
            return;
        }
        if let Some(rest) = text.strip_prefix(&stream.text[start..]) {
            stream.text.push_str(rest);
            view.apply_reasoning(delta(rest), false, theme);
        } else {
            stream.text.truncate(start);
            stream.text.push_str(text);
            view.apply_reasoning(delta(&stream.text), true, theme);
        }
    }

    fn close_response(&mut self, view: &mut ViewState, theme: &Theme, discard_open: bool) {
        if discard_open && self.assistant_open {
            if let Some((index, row)) = view
                .entries
                .iter()
                .enumerate()
                .skip(self.turn_entry_start)
                .rev()
                .find(|(_, entry)| matches!(entry.kind, EntryKind::Speech { is_user: false }))
            {
                if Some(row.id.as_str()) == self.assistant_entry_id.as_deref() {
                    view.correct_assistant_suffix(index, "", theme);
                }
            }
        }
        self.assistant_open = false;
        self.assistant_seen_in_turn = false;
        self.assistant_entry_id = None;
        self.assistant_delta_n = None;
        self.assistant_text.clear();
    }

    fn commit_assistant(
        &mut self,
        event: &WireEvent,
        text: &str,
        view: &mut ViewState,
        theme: &Theme,
    ) {
        if event.journal_n.is_some() {
            if text.is_empty() && event.turn_id.is_some() && event.turn_id == self.current_turn_id {
                if self.assistant_entry_id.as_deref()
                    == Some(self.response_entry_id(event).as_str())
                {
                    self.close_response(view, theme, true);
                }
                return;
            }
            if text.is_empty() && event.payload["tool_calls"].is_array() {
                return;
            }
            if let Some(Some(id)) = event
                .payload
                .pointer("/tool_calls/0/id")
                .and_then(Value::as_str)
                .and_then(|call| self.tool_calls.get(call))
            {
                // A replayed pre-tool answer can arrive after a later
                // response started. It never becomes the active stream.
                view.replace_speech_by_id(id, text.to_owned(), theme);
                return;
            }
        }
        let mut remaining = text;
        if event.event == "assistant_committed"
            && event.journal_n.is_none()
            && event.turn_id.is_some()
            && event.turn_id == self.current_turn_id
            && event.payload["response_id"].is_null()
            && event.payload["request_id"].is_null()
        {
            // Only the live commit contains all of the turn's prose.
            // Consume each sealed segment once, even if consecutive
            // segments are identical. A correction replaces the suffix.
            if text.is_empty() {
                self.close_response(view, theme, true);
                return;
            }
            remaining = text
                .strip_prefix(self.cleared_prose.as_str())
                .unwrap_or(text);
            for (index, entry) in view.entries.iter().enumerate().skip(self.turn_entry_start) {
                if !matches!(entry.kind, EntryKind::Speech { is_user: false }) {
                    continue;
                }
                if self.assistant_entry_id.as_deref() == Some(entry.id.as_str()) {
                    break;
                }
                let Some(rest) = remaining.strip_prefix(entry.raw_text.as_str()) else {
                    self.assistant_entry_id = (!remaining.is_empty()).then(|| entry.id.clone());
                    self.assistant_text = remaining.to_owned();
                    self.assistant_open = false;
                    self.assistant_seen_in_turn = self.assistant_entry_id.is_some();
                    view.correct_assistant_suffix(index, remaining, theme);
                    return;
                };
                remaining = rest;
            }
            if remaining.is_empty() {
                self.close_response(view, theme, true);
                return;
            }
        }
        self.select_assistant_response(event);
        self.assistant_text = remaining.to_owned();
        self.ensure_assistant(view, theme, event);
        if let Some(id) = self.assistant_entry_id.as_deref() {
            view.replace_speech_by_id(id, self.assistant_text.clone(), theme);
        }
        self.assistant_open = false;
    }

    fn select_assistant_response(&mut self, event: &WireEvent) {
        let candidate = self.response_entry_id(event);
        if self.assistant_entry_id.as_deref() != Some(candidate.as_str()) {
            self.assistant_text.clear();
            self.assistant_open = false;
            self.assistant_entry_id = Some(candidate);
            self.assistant_seen_in_turn = false;
        }
    }

    fn response_entry_id(&self, event: &WireEvent) -> String {
        let local_anchor = client_receipt(event).and(self.local_response_anchor.as_deref());
        let turn_id = local_anchor
            .or(event
                .turn_id
                .as_deref()
                .or_else(|| event.payload.get("turn_id").and_then(Value::as_str))
                .or(self.current_turn_id.as_deref()))
            .unwrap_or("legacy");
        let response_id = event
            .payload
            .get("response_id")
            .or_else(|| event.payload.get("request_id"))
            .and_then(Value::as_str);
        if let Some(id) = response_id {
            format!("assistant:{turn_id}:{id}")
        } else if let Some(call) = &self.after_tool {
            format!("assistant:{turn_id}:after:{call}")
        } else if let Some(request) = self
            .context_request
            .as_ref()
            .filter(|r| r.turn_id.as_deref() == Some(turn_id))
        {
            format!("assistant:{turn_id}:{}", request.request_id)
        } else {
            format!("assistant:{turn_id}")
        }
    }

    fn ensure_assistant(&mut self, view: &mut ViewState, theme: &Theme, event: &WireEvent) {
        if self.assistant_entry_id.is_none() {
            self.assistant_entry_id = Some(self.response_entry_id(event));
        }
        if !self.assistant_open {
            let id = self.assistant_entry_id.clone().unwrap_or_default();
            if !view
                .entries
                .iter()
                .skip(self.turn_entry_start)
                .any(|entry| entry.id == id)
            {
                view.push_turn_with_id(id, String::new(), false, theme);
            }
            self.assistant_open = true;
        }
        self.assistant_seen_in_turn = true;
    }
}

#[derive(Debug, Default)]
struct AttachMetadata {
    model: Option<String>,
    owner: Option<Value>,
    owner_present: bool,
    view_only: Option<bool>,
}

/// Python replies put metadata at the attach-result top level while Rust
/// replies put it in `session`. Prefer a top-level value when present and
/// otherwise use the nested value. Each present value is type checked; an
/// omitted field remains omitted so old daemons do not erase known state.
fn parse_attach_metadata(result: &Value) -> io::Result<AttachMetadata> {
    let object = result.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "attach result must be an object",
        )
    })?;
    let nested = match object.get("session") {
        None => None,
        Some(Value::Object(session)) => Some(session),
        Some(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "attach session must be an object",
            ));
        }
    };

    let field = |name: &str| {
        object
            .get(name)
            .or_else(|| nested.and_then(|s| s.get(name)))
    };
    let model = field("model")
        .map(|value| {
            value.as_str().map(str::to_owned).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "attach model must be a string")
            })
        })
        .transpose()?;
    let owner_value = field("owner");
    let owner = owner_value
        .map(|value| match value {
            Value::Null | Value::String(_) | Value::Object(_) => Ok(value.clone()),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "attach owner must be a string, object, or null",
            )),
        })
        .transpose()?;
    let view_only = field("view_only")
        .map(|value| {
            value.as_bool().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "attach view_only must be a boolean",
                )
            })
        })
        .transpose()?;
    Ok(AttachMetadata {
        model,
        owner,
        owner_present: owner_value.is_some(),
        view_only,
    })
}

fn owner_display(owner: &Value) -> Option<String> {
    match owner {
        Value::String(value) => Some(value.clone()),
        Value::Object(fields) => {
            // Keep the footer useful for Python's {session, handle} owner
            // shape without claiming knowledge of fields from other daemons.
            fields
                .get("session")
                .and_then(Value::as_str)
                .map(|session| {
                    fields
                        .get("handle")
                        .and_then(Value::as_str)
                        .map(|handle| format!("{session}/{handle}"))
                        .unwrap_or_else(|| session.to_owned())
                })
                .map(Some)
                .unwrap_or_else(|| serde_json::to_string(owner).ok())
        }
        Value::Null => None,
        _ => None,
    }
}

fn canonical_payload(value: &Value) -> String {
    fn normalize(value: &Value) -> Value {
        match value {
            Value::Object(fields) => {
                let mut keys = fields.keys().collect::<Vec<_>>();
                keys.sort_unstable();
                Value::Object(
                    keys.into_iter()
                        .map(|key| (key.clone(), normalize(&fields[key])))
                        .collect(),
                )
            }
            Value::Array(values) => Value::Array(values.iter().map(normalize).collect()),
            value => value.clone(),
        }
    }
    serde_json::to_string(&normalize(value)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(n: u64, kind: &str, payload: Value) -> WireEvent {
        WireEvent::new("session", n, kind, payload)
    }

    fn legacy_event(receipt: u64, kind: &str, payload: Value) -> WireEvent {
        let mut event: WireEvent = serde_json::from_value(json!({
            "event": kind,
            "session": "session",
            "payload": payload,
        }))
        .unwrap();
        event.extra.insert(
            "_kepik_client_receipt".into(),
            json!(format!("client-receipt:1:{receipt}")),
        );
        event
    }

    #[test]
    fn composer_live_updates_are_ordered_by_durable_selection_not_model_or_transport() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "model":"a", "attach_revision":3,
                    "composer":{"model":"a", "model_revision":1, "effects_posture":"off",
                                "planned_effort":"medium"}
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(
            view.composer_metadata().unwrap().planned_effort,
            Some(ComposerEffort::Medium)
        );
        let live = |transport, model, boundary, composer| {
            WireEvent::live(
                "session",
                transport,
                "meta",
                json!({"model": model, "context_boundary_n": boundary, "composer": composer}),
            )
        };
        let b = json!({"model":"b", "model_revision":5, "effects_posture":"off",
                       "planned_effort":"max"});
        reducer.reduce(&live(1, "b", 5, b.clone()), &mut view, &theme);
        assert_eq!(view.model.as_deref(), Some("b"));
        assert_eq!(
            view.composer_metadata().unwrap().planned_effort,
            Some(ComposerEffort::Max)
        );
        let a = json!({"model":"a", "model_revision":7, "effects_posture":"staged",
                       "planned_effort":"low"});
        reducer.reduce(&live(2, "a", 7, a), &mut view, &theme);
        let current = *view.composer_metadata().unwrap();
        assert_eq!(current.model_revision, 7);
        assert_eq!(current.effects_posture, ComposerEffectsPosture::Staged);
        assert_eq!(current.planned_effort, Some(ComposerEffort::Low));
        reducer.reduce(&live(3, "b", 5, b), &mut view, &theme);
        assert_eq!(view.model.as_deref(), Some("a"));
        assert_eq!(view.composer_metadata(), Some(&current));

        for (transport, boundary, malformed) in [
            (
                4,
                8,
                json!({"model":"other", "model_revision":8, "effects_posture":"off"}),
            ),
            (
                5,
                9,
                json!({"model":"b", "model_revision":10, "effects_posture":"off"}),
            ),
            (
                6,
                10,
                json!({"model":"b", "model_revision":10, "effects_posture":"on"}),
            ),
        ] {
            reducer.reduce(
                &live(transport, "b", boundary, malformed),
                &mut view,
                &theme,
            );
            assert_eq!(view.model.as_deref(), Some("b"));
            assert_eq!(view.composer_metadata(), None);
        }
        let project = json!({"model":"a", "model_revision":11, "effects_posture":"project",
                             "planned_effort":"low"});
        reducer.reduce(&live(7, "a", 11, project), &mut view, &theme);
        assert_eq!(
            view.composer_metadata().unwrap().effects_posture,
            ComposerEffectsPosture::Project
        );
        assert!(reducer.diagnostics.is_empty());
    }

    #[test]
    fn fresh_attach_replaces_or_resets_composer_even_without_replay() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let snapshot = |revision, prefix, effort: Value| {
            json!({
                "model":"a", "attach_revision":prefix, "view_only":true, "replay":[],
                "composer":{"model":"a", "model_revision":revision, "effects_posture":"staged",
                            "planned_effort":effort}
            })
        };
        reducer
            .apply_attach_result(&snapshot(12, 13, json!("high")), &mut view, &theme)
            .unwrap();
        assert_eq!(
            view.composer_metadata().unwrap().planned_effort,
            Some(ComposerEffort::High)
        );
        // A fresh connection is authoritative even with a smaller selection
        // revision and absent/unsupported effort.
        reducer
            .apply_attach_result(&snapshot(2, 4, json!(4096)), &mut view, &theme)
            .unwrap();
        let composer = view.composer_metadata().unwrap();
        assert_eq!(composer.model_revision, 2);
        assert_eq!(composer.effects_posture, ComposerEffectsPosture::Staged);
        assert_eq!(composer.planned_effort, None);
        assert_eq!(view.view_only, Some(true));

        // Replayed and delayed metadata from within the snapshot's prefix do
        // not put an effort or policy back after a missing attach projection.
        let historical = event(
            2,
            "meta",
            json!({"model":"a", "composer":{
                "model":"a","model_revision":2,"effects_posture":"staged","planned_effort":"low"
            }}),
        );
        reducer
            .apply_attach_result(
                &json!({"model":"a", "attach_revision":4, "replay":[historical]}),
                &mut view,
                &theme,
            )
            .unwrap();
        reducer.reduce(
            &WireEvent::live(
                "session",
                8,
                "meta",
                json!({"model":"older", "context_boundary_n":3, "composer":{
                    "model":"older","model_revision":3,"effects_posture":"off","planned_effort":"high"
                }}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.model.as_deref(), Some("a"));
        assert_eq!(view.composer_metadata(), None);

        // A live model change can carry a boundary without composer data.
        // A subsequently delivered older fact still cannot fill this gap.
        reducer.reduce(
            &WireEvent::live(
                "session",
                8,
                "meta",
                json!({"model":"new", "context_boundary_n":6}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &WireEvent::live(
                "session",
                10,
                "meta",
                json!({"model":"older", "context_boundary_n":5, "composer":{
                    "model":"older","model_revision":5,"effects_posture":"off","planned_effort":"low"
                }}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.model.as_deref(), Some("new"));
        assert_eq!(view.composer_metadata(), None);
    }

    #[test]
    fn native_meta_and_phase_turns_project_without_warning_rows() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let meta = event(
            0,
            "meta",
            json!({"cwd":"/workspace", "parent":null, "model":"native-model"}),
        );
        reducer.reduce(&meta, &mut view, &theme);
        reducer.reduce(&meta, &mut view, &theme);
        assert_eq!(view.model.as_deref(), Some("native-model"));
        assert_eq!(reducer.model, view.model);
        // D7 (Marty UX wave): cwd crosses the wire in the meta payload and is
        // now projected onto the view for the slim lane and Info; it is never
        // invented when the payload omits it.
        assert_eq!(view.cwd.as_deref(), Some("/workspace"));
        assert_eq!(view.view_only, None);
        assert_eq!(view.generation, GenerationState::Idle);
        assert!(view.entries.is_empty());

        // A meta without a cwd field must not erase the projected one; the
        // daemon can omit familiar fields on later events. Only an explicit
        // cwd string replaces it (deterministic mode is never invented).
        let no_cwd = event(3, "meta", json!({"parent":null, "model":null}));
        reducer.reduce(&no_cwd, &mut view, &theme);
        assert_eq!(view.cwd.as_deref(), Some("/workspace"));
        let new_cwd = event(4, "meta", json!({"cwd":"/elsewhere"}));
        reducer.reduce(&new_cwd, &mut view, &theme);
        assert_eq!(view.cwd.as_deref(), Some("/elsewhere"));

        for (index, phase) in ["starting", "streaming", "finalizing"]
            .into_iter()
            .enumerate()
        {
            if index == 0 {
                reducer.reduce(
                    &WireEvent::live("session", 1, "turn_start", json!({"turn_id":"turn-1"})),
                    &mut view,
                    &theme,
                );
            }
            let frame = WireEvent::live(
                "session",
                2 + index as u64 * 2,
                "phase",
                json!({"phase":phase, "turn_id":"turn-1"}),
            );
            reducer.reduce(&frame, &mut view, &theme);
            reducer.reduce(&frame, &mut view, &theme);
            assert_eq!(
                view.generation,
                if phase == "streaming" {
                    GenerationState::Generating
                } else {
                    GenerationState::Waiting
                }
            );
            if index == 0 {
                reducer.reduce(
                    &WireEvent::live(
                        "session",
                        3,
                        "user",
                        // The live `user` frame carries the journal position of
                        // the accepted prompt in-band (the daemon's wire
                        // projection maps the accepted-prompt event this way).
                        json!({"text":"hello", "turn_id":"turn-1", "accepted_event_n":2}),
                    ),
                    &mut view,
                    &theme,
                );
            } else if index == 1 {
                reducer.reduce(
                    &WireEvent::live(
                        "session",
                        5,
                        "text",
                        json!({"text":"answer", "turn_id":"turn-1"}),
                    ),
                    &mut view,
                    &theme,
                );
            }
        }
        let answer = WireEvent::live(
            "session",
            7,
            "assistant_committed",
            json!({"text":"answer", "turn_id":"turn-1"}),
        );
        reducer.reduce(&answer, &mut view, &theme);
        reducer.reduce(&answer, &mut view, &theme);
        let terminal = WireEvent::live(
            "session",
            8,
            "turn_end",
            json!({"reason":"done", "status":"done", "turn_id":"turn-1"}),
        );
        reducer.reduce(&terminal, &mut view, &theme);
        reducer.reduce(&terminal, &mut view, &theme);
        assert_eq!(view.generation, GenerationState::Idle);
        assert_eq!(view.stop_reason.as_deref(), Some("done"));
        assert_eq!(view.turns.len(), 2);
        assert_eq!(view.turns[0].text, "hello");
        assert!(view.turns[0].is_user);
        assert_eq!(view.turns[1].text, "answer");
        assert!(!view.turns[1].is_user);
        assert_eq!(view.entries.len(), 2);
        assert!(view
            .entries
            .iter()
            .all(|entry| matches!(entry.kind, crate::state::EntryKind::Speech { .. })));
        assert!(reducer.diagnostics.is_empty());

        // Reconnect replays the durable journal shape into the SAME live
        // projection. Rows already seen live share one identity with their
        // replay copies (the user row via its durable journal identity from
        // `accepted_event_n`) and dedupe; the assistant journal row arrives
        // after the live turn already ended and is skipped as late, so no
        // row is duplicated. The accepted prompt must never become a second
        // bubble.
        let replay = [
            meta,
            event(
                1,
                "turn_start",
                json!({"model":"native-model", "turn_id":"turn-1"}),
            ),
            event(2, "user", json!({"text":"hello", "turn_id":"turn-1"})),
            event(
                4,
                "assistant",
                json!({"text":"answer", "turn_id":"turn-1", "thinking":"", "thinking_signature":null, "usage":null, "finish_metadata":null}),
            ),
            event(5, "turn_end", json!({"reason":"done", "turn_id":"turn-1"})),
        ];
        reducer.reduce_replay(&replay, &mut view, &theme);
        reducer.reduce_replay(&replay, &mut view, &theme);
        assert_eq!(view.model.as_deref(), Some("native-model"));
        assert_eq!(view.turns.len(), 2);
        assert_eq!(view.turns[0].text, "hello");
        assert!(view.turns[0].is_user);
        assert_eq!(view.turns[1].text, "answer");
        assert_eq!(view.entries.len(), 2);
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| matches!(
                    entry.kind,
                    crate::state::EntryKind::Speech { is_user: true }
                ))
                .count(),
            1,
            "one accepted prompt is exactly one user bubble across live + replay"
        );
        assert!(!reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("unknown daemon event")));
        assert!(!view
            .entries
            .iter()
            .any(|entry| entry.id.starts_with("unknown:")));
    }

    #[test]
    fn meta_updates_only_validated_model_and_attach_remains_current() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.apply_attach_result(
            &json!({"model":"current", "view_only":true, "owner":"operator", "running":false,
                "replay":[event(0, "meta", json!({"cwd":"/workspace", "parent":null, "model":"old"}))]}),
            &mut view,
            &theme,
        ).unwrap();
        assert_eq!(view.model.as_deref(), Some("current"));
        assert_eq!(reducer.model, view.model);
        for (n, payload) in [
            json!({"cwd":"/workspace", "parent":null, "model":null}),
            json!({"title":"renamed", "view_only":false, "running":true, "owner":"not-an-owner-fact"}),
            json!({"model":"changed", "future":{"retained":true}}),
        ].into_iter().enumerate() {
            reducer.reduce(&event(n as u64 + 1, "meta", payload), &mut view, &theme);
            assert_eq!(view.model.as_deref(), Some(if n == 2 { "changed" } else { "current" }));
            assert_eq!(reducer.model, view.model);
            assert_eq!(view.owner.as_deref(), Some("operator"));
            assert_eq!(reducer.owner, Some(json!("operator")));
            assert_eq!(view.view_only, Some(true));
            assert_eq!(reducer.view_only, Some(true));
            assert_eq!(view.generation, GenerationState::Idle);
        }
        assert!(view.entries.is_empty());
        assert!(reducer.diagnostics.is_empty());
    }

    #[test]
    fn malformed_meta_and_phase_are_atomic_diagnostic_and_correctable() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"model":"known", "view_only":true}),
                &mut view,
                &theme,
            )
            .unwrap();
        for (kind, payload) in [
            ("meta", json!(null)),
            ("meta", json!({"model":17})),
            ("meta", json!({"model":"not-partial", "cwd":false})),
            ("meta", json!({"model":"not-partial", "parent":[]})),
            ("phase", json!([])),
            ("phase", json!({})),
            ("phase", json!({"phase":false})),
            ("phase", json!({"phase":"failed"})),
        ] {
            let invalid = event(1, kind, payload);
            let identity = projection_identity(&invalid);
            let before_diagnostics = reducer.diagnostics.len();
            reducer.reduce(&invalid, &mut view, &theme);
            assert_eq!(reducer.diagnostics.len(), before_diagnostics + 1);
            assert!(reducer.diagnostics.last().unwrap().starts_with(kind));
            assert!(!reducer.seen.contains(&identity));
            assert!(!reducer.seen_revisions.contains_key(&identity));
            assert!(reducer.delivery_positions.is_empty());
            assert_eq!(view.model.as_deref(), Some("known"));
            assert_eq!(view.view_only, Some(true));
            assert_eq!(view.generation, GenerationState::Idle);
            assert!(view.entries.is_empty());
        }
        reducer.reduce(
            &event(1, "meta", json!({"model":"corrected"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(2, "phase", json!({"phase":"streaming"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.model.as_deref(), Some("corrected"));
        assert_eq!(view.generation, GenerationState::Generating);
    }

    #[test]
    fn phase_does_not_reopen_terminal_or_hide_errors_suspension_queue_or_gates() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_start", json!({"turn_id":"turn-1"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "queue_state",
                json!({"queue":[{"qid":"q1"}], "queue_revision":3}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                3,
                "ask_request",
                json!({"gate_id":"gate-1", "question":"Continue?"}),
            ),
            &mut view,
            &theme,
        );
        let gate_generation = reducer.pending_gate_generation();
        reducer.reduce(
            &event(
                4,
                "error",
                json!({"message":"provider failed", "terminal":false}),
            ),
            &mut view,
            &theme,
        );
        for (n, phase) in ["starting", "streaming", "finalizing"]
            .into_iter()
            .enumerate()
        {
            reducer.reduce(
                &event(n as u64 + 5, "phase", json!({"phase":phase})),
                &mut view,
                &theme,
            );
            assert_eq!(view.generation, GenerationState::Error);
            assert_eq!(
                view.latest_error.as_deref(),
                Some("The service returned an error.")
            );
        }
        reducer.reduce(&event(8, "turn_suspend", json!({})), &mut view, &theme);
        reducer.reduce(
            &event(9, "phase", json!({"phase":"streaming"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.generation, GenerationState::Suspended);
        reducer.reduce(
            &event(10, "turn_end", json!({"reason":"error"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(11, "phase", json!({"phase":"streaming"})),
            &mut view,
            &theme,
        );
        // A failed terminal keeps the failure shape: a phase frame must not
        // resurrect Idle or hide the retained cause.
        assert_eq!(view.generation, GenerationState::Error);
        assert_eq!(view.stop_reason.as_deref(), Some("error"));
        assert_eq!(
            view.latest_error.as_deref(),
            Some("The service returned an error.")
        );
        assert_eq!(reducer.queue, vec![json!({"qid":"q1"})]);
        assert_eq!(reducer.queue_revision, Some(3));
        assert_eq!(view.queue_depth, 1);
        assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "gate-1");
        assert_eq!(reducer.pending_gate_generation(), gate_generation);
        assert_eq!(view.entries.len(), 1);
        assert_eq!(
            reducer.diagnostics,
            [
                "queue queued: 1 item(s)",
                "provider failed",
                "turn suspended; resume remains daemon-owned"
            ]
        );
        reducer.reduce(
            &event(12, "future-status", json!({"phase":"streaming"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries.len(), 2);
        assert_eq!(
            view.entries[1].raw_text,
            "unrecognized daemon event: future-status"
        );
        assert_eq!(
            view.latest_error.as_deref(),
            Some("The service returned an error.")
        );
    }

    /// A failed turn must stay failure-shaped after its terminal frame, and
    /// the STOP badge of that failure must not bleed into the next turn,
    /// while the retained cause stays available. This is the footer
    /// contradiction the user saw live: "TURN idle ... STOP error", then a
    /// stale STOP error during the following turn.
    #[test]
    fn failed_turn_end_keeps_error_and_next_turn_start_clears_the_stop_badge() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_start", json!({"turn_id":"turn-1"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "error",
                json!({"message":"provider failed", "terminal":true}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                3,
                "turn_end",
                json!({"reason":"error", "status":"error", "turn_id":"turn-1"}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.generation, GenerationState::Error);
        assert_eq!(view.stop_reason.as_deref(), Some("error"));
        assert_eq!(
            view.latest_error.as_deref(),
            Some("The service returned an error.")
        );

        reducer.reduce(
            &event(4, "turn_start", json!({"turn_id":"turn-2"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.generation, GenerationState::Waiting);
        assert_eq!(
            view.stop_reason, None,
            "the prior turn's STOP badge must not bleed into the next turn"
        );
        // The failure's cause lives in the transcript's failure row; the
        // header band returns to facts when the next turn starts.
        assert_eq!(
            view.latest_error.as_deref(),
            None,
            "the previous turn's error band must not bleed into the next turn"
        );
    }

    /// Provider durability facts must never surface as transcript warnings:
    /// a normal turn that emits an encrypted reasoning artifact and finish
    /// metadata looked broken with an "unrecognized daemon event" row.
    #[test]
    fn provider_artifact_and_finish_metadata_stay_invisible() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_start", json!({"turn_id":"turn-1"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "artifact",
                json!({"value":{"kind":"reasoning","encrypted_content":"opaque-bytes"}}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(3, "finish_metadata", json!({"value":{"reason":"stop"}})),
            &mut view,
            &theme,
        );
        reducer.reduce_replay(
            &[
                event(4, "effect_started", json!({"call_id":"c"})),
                event(5, "provider_cancelled", json!({"request_id":"r"})),
            ],
            &mut view,
            &theme,
        );
        assert!(
            !view
                .entries
                .iter()
                .any(|entry| entry.raw_text.contains("unrecognized daemon event")),
            "{:?}",
            view.entries
        );
        assert!(!reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("unrecognized")));
        assert!(
            !view
                .entries
                .iter()
                .any(|entry| entry.raw_text.contains("opaque-bytes")),
            "provider artifact bytes must never render: {:?}",
            view.entries
        );
    }

    #[test]
    fn access_refusals_never_copy_echoed_text_into_the_ledger_or_diagnostics() {
        let theme = Theme::load();
        for (mut payload, expected) in [
            (
                json!({"message":"provider stream failed: provider HTTP 401: ECHO"}),
                "HTTP 401",
            ),
            (
                json!({"http_status":403,"provider_code":"insufficient_quota","message":"ECHO"}),
                "HTTP 403",
            ),
            (
                json!({"provider_code":"invalid_api_key","message":"ECHO"}),
                "invalid_api_key",
            ),
            (
                json!({"message":r#"[{"code":500},{"error":{"status":"403","type":"permission_error","message":"ECHO"}}]"#}),
                "HTTP 403 · permission_error",
            ),
            (
                json!({"http_status":500,"error":{"code":"authentication_error"},"text":"ECHO"}),
                "HTTP 500 · authentication_error",
            ),
        ] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            payload["terminal"] = json!(true);
            reducer.reduce_replay_items([event(1, "error", payload)], &mut view, &theme);
            assert_eq!(view.latest_error.as_deref(), Some(crate::service::DENIED.0));
            let row = &view.entries[0].raw_text;
            assert!(row.contains(expected) && !row.contains("ECHO"), "{row}");
            assert!(reducer
                .diagnostics
                .iter()
                .all(|text| !text.contains("ECHO")));
        }
    }

    #[test]
    fn a_stream_error_does_not_hide_the_retry_or_show_json_in_the_band() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let live = |n, kind, mut payload: Value| {
            payload["turn_id"] = json!("t");
            WireEvent::live("session", n, kind, payload)
        };
        let raw = r#"{"error":{"message":"busy"}}"#;
        let failed = |n| live(n, "error", json!({"message":raw,"terminal":false}));
        let retry = |n| {
            live(
                n,
                "provider_retry",
                json!({"class":"transport","attempt":1,"delay_ms":1000}),
            )
        };
        reducer.reduce(&live(1, "turn_start", json!({})), &mut view, &theme);
        reducer.reduce(&failed(2), &mut view, &theme);
        assert_eq!(
            view.latest_error.as_deref(),
            Some("The service returned an error.")
        );
        assert_eq!(reducer.diagnostics.last().unwrap(), raw);
        for frame in [
            retry(3),
            failed(4),
            live(5, "phase", json!({"phase":"starting"})),
        ] {
            reducer.reduce(&frame, &mut view, &theme);
            assert_eq!(
                view.provider_retry.unwrap().label(),
                "No connection, trying again in 1 s"
            );
            assert_eq!(view.generation, GenerationState::Waiting);
            assert_eq!(view.latest_error, None);
            assert!(view.entries.is_empty());
        }
        reducer.reduce(
            &live(6, "error", json!({"message":raw,"terminal":true})),
            &mut view,
            &theme,
        );
        reducer.reduce(&retry(7), &mut view, &theme);
        assert_eq!(view.provider_retry, None);
        assert_eq!(view.generation, GenerationState::Error);
        assert_eq!(view.entries.len(), 1);
    }

    #[test]
    fn active_retry_restores_only_the_open_turn_and_deduplicates_a_late_live_note() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let note = json!({"text":"The service is slow to answer. Kepik will retry automatically. You can stop at any time."});
        let retry = json!({"turn_id":"t","class":"timeout","attempt":3,"delay_ms":2400});
        let initial = json!({"running":true,"active_retry":retry,"replay":[
            event(1,"turn_start",json!({"turn_id":"t"})),
            event(2,"note",note.clone()),
            event(3,"retry",json!({"attempt":1,"delay_ms":9000})),
        ]});
        reducer
            .apply_attach_result(&initial, &mut view, &theme)
            .unwrap();
        assert_eq!(
            view.provider_retry.unwrap().label(),
            "The service is slow to answer, trying again in 3 s (attempt 3)"
        );
        assert_eq!(
            view.entries[0].raw_text,
            "You can stop automatic retries at any time."
        );
        reducer.reduce(
            &WireEvent::live("session", 1, "note", note),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries.len(), 1);
        assert_eq!(
            view.entries[0].raw_text,
            "You can stop automatic retries at any time."
        );
        for snapshot in [
            json!({"running":true}),
            json!({"running":true,"active_retry":{"turn_id":"old","attempt":1,"delay_ms":4000}}),
            json!({"running":false,"active_retry":retry}),
            json!({"running":true,"active_retry":retry,"replay":[
                event(4,"turn_end",json!({"turn_id":"t","stop_reason":"done"}))
            ]}),
        ] {
            reducer
                .apply_attach_result(&snapshot, &mut view, &theme)
                .unwrap();
            assert!(view.provider_retry.is_none());
        }
    }

    #[test]
    fn retry_notes_explain_the_wait_once_live_and_on_replay() {
        let theme = Theme::load();
        for text in [
            "The provider timed out (HTTP 524). Kepik will retry automatically. You can stop at any time.",
            "The service is slow to answer. Kepik will retry automatically. You can stop at any time.",
        ] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            let note = json!({"text": text});
            let durable = event(4, "note", note.clone());
            for frame in [
                event(1, "turn_start", json!({"turn_id":"t"})),
                WireEvent::live("session", 2, "note", note),
                WireEvent::live(
                    "session",
                    3,
                    "provider_retry",
                    json!({"turn_id":"t","status":524,"attempt":1,"delay_ms":1000}),
                ),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            assert_eq!(
                view.provider_retry.unwrap().class,
                crate::service::RetryClass::Timeout
            );
            reducer.reduce_replay_items([&durable], &mut view, &theme);
            assert_eq!(view.entries.len(), 1);
            assert_eq!(
                view.entries[0].raw_text,
                "You can stop automatic retries at any time."
            );

            let mut replay = ViewState::new(80, 24);
            ProjectionReducer::default().reduce_replay_items([durable], &mut replay, &theme);
            assert_eq!(
                replay.entries[0].raw_text,
                "The service was slow to answer. Kepik scheduled another attempt."
            );
            reducer.reduce(
                &event(5, "provider_request", json!({"turn_id":"t","request_id":"r2","context_n":5})),
                &mut view,
                &theme,
            );
            assert_eq!(view.entries[0].raw_text, replay.entries[0].raw_text);
            reducer.reduce(
                &WireEvent::live(
                    "session",
                    6,
                    "provider_retry",
                    json!({"turn_id":"t","status":524,"attempt":2,"delay_ms":2000}),
                ),
                &mut view,
                &theme,
            );
            assert_eq!(
                view.entries[0].raw_text,
                "You can stop automatic retries at any time."
            );
            reducer.reduce(&event(7, "turn_end", json!({"turn_id":"t","reason":"done"})), &mut view, &theme);
            assert_eq!(view.entries.len(), 1);
            assert_eq!(view.entries[0].raw_text, replay.entries[0].raw_text);
        }
    }

    #[test]
    fn a_new_request_without_a_countdown_clears_only_a_transient_error() {
        let theme = Theme::load();
        for terminal in [false, true] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            for frame in [
                event(1, "turn_start", json!({"turn_id":"t"})),
                event(
                    2,
                    "provider_request",
                    json!({"turn_id":"t","request_id":"a","context_n":2}),
                ),
                event(
                    3,
                    "error",
                    json!({"turn_id":"t","terminal":terminal,"message":"blocked"}),
                ),
                event(
                    4,
                    "provider_request",
                    json!({"turn_id":"t","request_id":"b","context_n":4}),
                ),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            if terminal {
                assert!(view.latest_error.is_some());
                assert_eq!(view.generation, GenerationState::Error);
                continue;
            }
            assert_eq!(view.generation, GenerationState::Waiting);
            reducer.reduce(
                &event(5, "text", json!({"turn_id":"t","text":"Done"})),
                &mut view,
                &theme,
            );
            reducer.reduce(
                &event(6, "turn_end", json!({"turn_id":"t","reason":"done"})),
                &mut view,
                &theme,
            );
            assert_eq!(view.generation, GenerationState::Idle);
            assert!(view.latest_error.is_none());
            assert!(painted(&view).contains("Done"));
        }
    }

    #[test]
    fn provider_retry_is_transient_and_scoped_to_the_active_turn() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let retry = |n, turn: &str| {
            WireEvent::live(
                "session",
                n,
                "provider_retry",
                json!({"turn_id":turn,"status":524,"attempt":3,"delay_ms":4000}),
            )
        };
        reducer.reduce(
            &event(1, "turn_start", json!({"turn_id":"t"})),
            &mut view,
            &theme,
        );
        reducer.reduce(&retry(2, "old"), &mut view, &theme);
        assert_eq!(view.provider_retry, None);
        reducer.reduce(&retry(3, "t"), &mut view, &theme);
        assert_eq!(
            view.provider_retry.unwrap().label(),
            "The service is slow to answer, trying again in 4 s (attempt 3)"
        );
        assert!(view.entries.is_empty());
        reducer.reduce(
            &event(
                4,
                "provider_request",
                json!({"turn_id":"t","request_id":"r","context_n":4}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.provider_retry, None);
        reducer.reduce(&retry(5, "t"), &mut view, &theme);
        assert!(view.provider_retry.is_some());
        reducer.reduce(
            &event(
                6,
                "provider_done",
                json!({"turn_id":"t","request_id":"r","context_n":4}),
            ),
            &mut view,
            &theme,
        );
        assert!(reducer.context_done);
        assert!(view.provider_retry.is_some());
        reducer.reduce(
            &event(7, "turn_end", json!({"turn_id":"t","reason":"interrupted"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.provider_retry, None);
        reducer.reduce(&retry(8, "t"), &mut view, &theme);
        assert_eq!(view.provider_retry, None);
    }

    /// The engine's per-request lifecycle rows (`provider_request`,
    /// `provider_done`) are journal bookkeeping, not transcript content: a
    /// real session painted an "unrecognized daemon event" attention card
    /// for each of them around every answer, making a healthy turn look
    /// broken. They must stay invisible end to end.
    #[test]
    fn provider_request_and_done_lifecycle_rows_stay_invisible() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_start", json!({"turn_id":"turn-1"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "provider_request",
                json!({
                    "request_id": "req_abc",
                    "turn_id": "turn-1",
                    "iteration": 0,
                    "retry": 0,
                    "request_number": 1,
                    "context_n": 2,
                    "model": "gemini-3.8-flash-antigravity",
                }),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                3,
                "provider_done",
                json!({"request_id": "req_abc", "turn_id": "turn-1", "context_n": 2, "finish_reason": "stop"}),
            ),
            &mut view,
            &theme,
        );
        assert!(
            !view
                .entries
                .iter()
                .any(|entry| entry.raw_text.contains("unrecognized daemon event")),
            "{:?}",
            view.entries
        );
        assert!(!reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("unrecognized")));
        assert!(
            !view
                .entries
                .iter()
                .any(|entry| entry.raw_text.contains("provider_request")
                    || entry.raw_text.contains("provider_done")),
            "lifecycle rows must not become transcript content: {:?}",
            view.entries
        );
    }

    #[test]
    fn provider_usage_limit_is_actionable_live_and_on_replay() {
        const CODE: &str = "subscription_sharing_usage_limit_exceeded";
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let live = WireEvent::live(
            "session",
            20,
            "error",
            json!({"turn_id":"t","message":"technical","terminal":true,"provider_code":CODE}),
        );
        reducer.reduce(&live, &mut view, &theme);
        let notice = view.latest_error.clone().unwrap();
        assert!(notice.contains("Check the active account") && notice.contains(CODE));
        assert!(notice.contains("https://chatgpt.com/settings/usage"));
        assert_eq!(view.entries[0].raw_text, notice);
        assert_eq!(reducer.diagnostics, ["technical"]);

        let mut replay = ProjectionReducer::default();
        let mut restored = ViewState::new(80, 24);
        replay.reduce_replay(
            &[
                event(1, "turn_start", json!({"turn_id":"t"})),
                event(
                    2,
                    "provider_error",
                    json!({"stage":"setup","error":"HTTP 500"}),
                ),
                event(3, "retry", json!({"class":"server","retry":1})),
                event(4, "provider_error", json!({"stage":"stream"})),
                event(
                    5,
                    "error",
                    json!({"turn_id":"t","text":"technical","provider_code":CODE}),
                ),
                event(6, "turn_end", json!({"turn_id":"t","reason":"error"})),
            ],
            &mut restored,
            &theme,
        );
        assert_eq!(restored.generation, GenerationState::Error);
        assert_eq!(restored.latest_error.as_deref(), Some(notice.as_str()));
        assert_eq!(restored.entries.len(), 1);
        assert_eq!(restored.entries[0].raw_text, notice);
        assert_eq!(replay.diagnostics, ["technical"]);
        assert!(!replay.turn_toast_pending);
        assert!(!replay.should_emit_bell_on_turn_end);
    }

    #[test]
    fn stale_or_unrecognized_errors_cannot_fabricate_a_usage_limit() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &WireEvent::live("session", 5, "turn_start", json!({"turn_id":"new"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &WireEvent::live(
                "session",
                4,
                "error",
                json!({
                    "turn_id":"old","terminal":true,"provider_code":"insufficient_quota"
                }),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.generation, GenerationState::Waiting);
        assert_eq!(view.latest_error, None);
        assert!(view.entries.is_empty());
        for (n, (code, words)) in [
            (
                "rate_limit_exceeded",
                "Too many requests. Wait a little before continuing here. (rate_limit_exceeded)",
            ),
            (
                "insufficient_quota\nprivate",
                "The service returned an error.",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            reducer.reduce(
                &WireEvent::live(
                    "session",
                    6 + n as u64,
                    "error",
                    json!({
                        "turn_id":"new","terminal":true,"provider_code":code,
                        "text":null,"message":"provider\nfailure"
                    }),
                ),
                &mut view,
                &theme,
            );
            let headline = view.latest_error.as_deref().unwrap();
            assert!(words.starts_with(headline), "{headline}");
            assert_eq!(
                view.entries[0].raw_text,
                format!("{words}\nDetails: provider failure")
            );
        }
    }

    /// A failed turn must leave a transcript row (not just the header band):
    /// terminal errors create exactly one keyed row, replay upserts rather
    /// than duplicating it, and a non-terminal provider error creates none.
    #[test]
    fn terminal_error_creates_one_transcript_row_and_replay_upserts() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let failed = event(
            1,
            "error",
            json!({"message":"provider configuration error: relative URL without a base", "terminal":true, "turn_id":"turn-1"}),
        );
        reducer.reduce(&failed, &mut view, &theme);
        // Replay of the same event must reconcile, never duplicate.
        reducer.reduce(&failed, &mut view, &theme);
        let rows: Vec<_> = view
            .entries
            .iter()
            .filter(|entry| entry.id == "turn-error:turn-1")
            .collect();
        assert_eq!(rows.len(), 1, "{:?}", view.entries);
        assert_eq!(rows[0].status.as_deref(), Some("failed"));
        assert!(rows[0].raw_text.contains("relative URL without a base"));

        // A non-terminal provider error is not a failed turn and creates no row.
        reducer.reduce(
            &event(
                2,
                "error",
                json!({"message":"provider stream retryable", "terminal":false}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| entry.id.starts_with("turn-error:"))
                .count(),
            1
        );

        // Python-shaped terminal error (no terminal flag) creates the row too.
        reducer.reduce(
            &event(
                3,
                "error",
                json!({"message":"python terminal error", "turn_id":"turn-2"}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| entry.id == "turn-error:turn-2")
                .count(),
            1
        );
    }

    #[test]
    fn legacy_receipts_preserve_two_hundred_identical_text_deltas() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let mut identities = HashSet::new();
        let fragment = " a
";
        for receipt in 1..=200 {
            let event = legacy_event(receipt, "text", json!({"text": fragment}));
            assert!(identities.insert(projection_identity(&event)));
            assert!(event.server_event_id.is_none());
            assert!(event.journal_n.is_none());
            assert!(event.event_n.is_none());
            reducer.reduce(&event, &mut view, &theme);
            // Reducing the same receipt twice is still a local no-op.
            reducer.reduce(&event, &mut view, &theme);
        }
        let expected = fragment.repeat(200);
        assert_eq!(identities.len(), 200);
        assert_eq!(reducer.assistant_text, expected);
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, expected);
        assert_eq!(reducer.delivery_positions.len(), 0);
        assert_eq!(
            reducer.assistant_entry_id,
            Some(format!(
                "assistant:{}",
                projection_identity(&legacy_event(1, "text", json!({"text": fragment})))
            ))
        );
    }

    #[test]
    fn legacy_turns_reopen_after_terminal_with_distinct_response_rows() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let mut response_ids = Vec::new();
        for (index, text) in ["first", "second"].into_iter().enumerate() {
            let receipt = index as u64 * 3 + 1;
            reducer.reduce(
                &legacy_event(receipt, "turn_start", json!({})),
                &mut view,
                &theme,
            );
            assert!(!reducer.turn_terminal);
            reducer.reduce(
                &legacy_event(receipt + 1, "text", json!({"text": text})),
                &mut view,
                &theme,
            );
            response_ids.push(reducer.assistant_entry_id.clone().unwrap());
            reducer.reduce(
                &legacy_event(receipt + 2, "turn_end", json!({})),
                &mut view,
                &theme,
            );
            assert!(reducer.turn_terminal);
        }
        assert_ne!(response_ids[0], response_ids[1]);
        assert_eq!(view.turns.len(), 2);
        assert_eq!(view.turns[0].text, "first");
        assert_eq!(view.turns[1].text, "second");
        assert!(reducer.delivery_positions.is_empty());
    }

    #[test]
    fn legacy_resume_and_repeated_start_preserve_open_response() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(&legacy_event(1, "turn_start", json!({})), &mut view, &theme);
        reducer.reduce(
            &legacy_event(2, "text", json!({"text": "partial"})),
            &mut view,
            &theme,
        );
        let anchor = reducer.local_response_anchor.clone();
        let response_id = reducer.assistant_entry_id.clone();
        reducer.reduce(
            &legacy_event(3, "turn_suspend", json!({})),
            &mut view,
            &theme,
        );
        for (receipt, payload) in [(4, json!({"resumed":true})), (5, json!({}))] {
            reducer.reduce(
                &legacy_event(receipt, "turn_start", payload),
                &mut view,
                &theme,
            );
            assert_eq!(reducer.local_response_anchor, anchor);
            assert_eq!(reducer.assistant_entry_id, response_id);
            assert_eq!(reducer.assistant_text, "partial");
            assert!(reducer.assistant_open);
            assert!(!reducer.turn_terminal);
        }
        reducer.reduce(
            &legacy_event(6, "text", json!({"text": " resumed"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "partial resumed");
    }

    #[test]
    fn legacy_thinking_and_tool_frames_seed_response_anchor_and_keep_response_ids() {
        let theme = Theme::load();
        for kind in [
            "thinking",
            "thinking_delta",
            "action",
            "tool",
            "tool_result",
            "result",
        ] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            let seed = legacy_event(1, kind, json!({"text":"planning", "call_id":"call-1"}));
            reducer.reduce(&seed, &mut view, &theme);
            assert_eq!(
                reducer.local_response_anchor,
                Some(projection_identity(&seed))
            );
            for (receipt, identity_field) in [(2, "response_id"), (3, "request_id")] {
                reducer.reduce(
                    &legacy_event(
                        receipt,
                        "text",
                        json!({"text":"answer", identity_field: identity_field}),
                    ),
                    &mut view,
                    &theme,
                );
                assert_eq!(
                    reducer.assistant_entry_id,
                    Some(format!(
                        "assistant:{}:{identity_field}",
                        projection_identity(&seed)
                    ))
                );
            }
            assert_eq!(view.turns.len(), 2);
            assert!(reducer.delivery_positions.is_empty());
        }
    }

    #[test]
    fn native_identity_ignores_client_receipts_and_duplicate_event_is_a_noop() {
        let theme = Theme::load();
        for identity_field in ["server_event_id", "journal_n", "event_n"] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            let mut stream = legacy_event(1, "assistant_delta", json!({"text":"native"}));
            match identity_field {
                "server_event_id" => stream.server_event_id = Some("stable-event".into()),
                "journal_n" => stream.journal_n = Some(7),
                "event_n" => stream.event_n = Some(7),
                _ => unreachable!(),
            }
            let expected_identity = stream.identity_key();
            reducer.reduce(&stream, &mut view, &theme);
            stream
                .extra
                .insert("_kepik_client_receipt".into(), json!("client-receipt:2:99"));
            assert_eq!(projection_identity(&stream), expected_identity);
            reducer.reduce(&stream, &mut view, &theme);
            assert_eq!(view.turns.len(), 1);
            assert_eq!(view.turns[0].text, "native");
            assert!(reducer.local_response_anchor.is_none());
            assert_eq!(
                reducer.assistant_entry_id.as_deref(),
                Some("assistant:legacy")
            );
        }
    }

    #[test]
    fn replay_and_duplicate_live_frame_are_exactly_once() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let stream = event(1, "assistant_delta", json!({"text": "a\n\nb"}));
        reducer.reduce(&stream, &mut view, &theme);
        reducer.reduce(&stream, &mut view, &theme);
        assert_eq!(reducer.assistant_text, "a\n\nb");
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "a\n\nb");
    }

    #[test]
    fn owned_attach_validates_the_live_tail_before_any_replay_or_snapshot_change() {
        let mut reducer = ProjectionReducer::default();
        let mut view = ViewState::new(90, 30);
        let theme = Theme::load();
        let snapshot = json!({
            "replay":[{"event":"user","text":"first","session":"s","journal_n":1}],
            "live_tail":[{"event":"assistant","text":"last","session":"s","journal_n":2}],
            "pending_gates": [], "queue": [], "view_only": true
        });
        for (field, invalid) in [
            ("replay", Value::Null),
            ("live_tail", json!([{"text":"missing type"}])),
            ("pending_gates", json!(false)),
            ("queue", json!({})),
        ] {
            let mut bad = snapshot.clone();
            bad[field] = invalid;
            let error = reducer
                .apply_owned_attach_result(bad, &mut view, &theme)
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(view.turns.is_empty() && view.view_only.is_none());
        }
        assert_eq!(
            reducer
                .apply_owned_attach_result(snapshot, &mut view, &theme)
                .unwrap(),
            Some(2)
        );
        assert_eq!(view.view_only, Some(true));
        assert_eq!(
            view.turns
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["first", "last"]
        );
    }

    #[test]
    fn shared_image_omission_annotates_one_user_row_on_live_and_replay() {
        use unicode_width::UnicodeWidthStr;

        let theme = Theme::load();
        let replay = [
            event(1, "turn_start", json!({"turn_id":"t"})),
            event(
                2,
                "user",
                json!({"turn_id":"t","text":"Compare",
                "attachments":[{"is_image":true,"name":"private.png"}]}),
            ),
            event(
                3,
                "provider_request",
                json!({"turn_id":"t","request_id":"r",
                "omitted_input_media_n":2}),
            ),
        ];
        for live in [true, false] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            if live {
                reducer.reduce(&replay[0], &mut view, &theme);
                let mut user = replay[1].payload.clone();
                user["accepted_event_n"] = json!(2);
                reducer.reduce(
                    &WireEvent::live("session", 12, "user", user),
                    &mut view,
                    &theme,
                );
                let mut request = replay[2].payload.clone();
                request["context_n"] = json!(3);
                reducer.reduce(
                    &WireEvent::live("session", 13, "provider_request", request),
                    &mut view,
                    &theme,
                );
                assert!(rendered_text(&view).contains("Some images did not fit"));
            }
            reducer.reduce_replay(&replay, &mut view, &theme);
            reducer.reduce_replay(&replay, &mut view, &theme);
            assert_eq!(view.entries.len(), 1);
            assert_eq!(view.entries[0].raw_text, "Compare");
            assert_eq!(view.turns[0].text, "Compare");
            for width in [20, 80] {
                view.resize(width, 24, &theme);
                let rendered = rendered_text(&view);
                let text = rendered.split_whitespace().collect::<Vec<_>>().join(" ");
                assert_eq!(text, "Compare Some images did not fit. Send fewer at once.");
                let available = usize::from(width) - 2 * crate::state::LEDGER_GUTTER;
                assert!(rendered.lines().all(|line| line.width() <= available));
            }
        }
    }

    #[test]
    fn shared_image_omission_describes_only_verified_first_dispatch_counts() {
        use unicode_width::UnicodeWidthStr;

        let theme = Theme::load();
        let generic = "Some images did not fit. Send fewer at once.";
        for (total, detail, expected) in [
            (
                4,
                json!({"omitted":2,"total":4}),
                "The first 2 of 4 images were not sent. Send them separately.",
            ),
            (
                1,
                json!({"omitted":1,"total":1}),
                "This image did not fit. Try a model with a larger context window.",
            ),
            (
                4,
                json!({"omitted":1,"total":4}),
                "The first of 4 images was not sent. Send it separately.",
            ),
            (
                4,
                json!({"omitted":4,"total":4}),
                "None of the 4 images were sent. Send them separately.",
            ),
            (4, json!({"omitted":"2","total":4}), generic),
            (4, json!({"omitted":5,"total":4}), generic),
        ] {
            let images = (0..total)
                .map(|i| json!({"name":format!("{i}.png"),"is_image":true}))
                .collect::<Vec<_>>();
            let rows = [
                event(1, "turn_start", json!({"turn_id":"t"})),
                event(
                    2,
                    "user",
                    json!({"turn_id":"t","text":"Compare","attachments":images}),
                ),
                event(
                    3,
                    "provider_request",
                    json!({"turn_id":"t","request_id":"r","omitted_input_media_n":2,
                           "input_image_omission":detail}),
                ),
                event(
                    4,
                    "provider_request",
                    json!({"turn_id":"t","request_id":"retry","omitted_input_media_n":2,
                           "input_image_omission":{"omitted":3,"total":4}}),
                ),
            ];
            let mut view = ViewState::new(20, 24);
            let mut reducer = ProjectionReducer::default();
            reducer.reduce_replay(&rows, &mut view, &theme);
            reducer.reduce_replay(&rows, &mut view, &theme);
            assert_eq!(view.entries.len(), 1);
            assert_eq!(view.entries[0].raw_text, "Compare");
            assert_eq!(view.turns[0].text, "Compare");
            assert_eq!(view.entries[0].status.as_deref(), Some(expected));
            let rendered = rendered_text(&view);
            let available = 20 - 2 * crate::state::LEDGER_GUTTER;
            assert!(rendered.lines().all(|line| line.width() <= available));
            assert_eq!(
                rendered.split_whitespace().collect::<Vec<_>>().join(" "),
                format!("Compare {expected}")
            );
        }
    }

    #[test]
    fn shared_image_omission_tracks_the_original_input_across_queued_steering() {
        let theme = Theme::load();
        let replay = [
            event(1, "turn_start", json!({"turn_id":"t"})),
            event(
                2,
                "user",
                json!({"turn_id":"t","text":"Compare",
                   "attachments":[{"is_image":true,"name":"private.png"}]}),
            ),
            event(
                3,
                "user",
                json!({"turn_id":"t","text":"Read the sign.",
                   "steer":true,"steer_qid":"q"}),
            ),
            event(
                4,
                "provider_request",
                json!({"turn_id":"t","request_id":"r",
                   "omitted_input_media_n":2,"input_image_omission":{"omitted":1,"total":1}}),
            ),
            event(
                5,
                "provider_request",
                json!({"turn_id":"t","request_id":"retry",
                   "omitted_input_media_n":2}),
            ),
        ];
        for live in [true, false] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            if live {
                reducer.reduce(&replay[0], &mut view, &theme);
                for row in &replay[1..] {
                    let mut payload = row.payload.clone();
                    let n = row.journal_n.unwrap();
                    let key = if row.event == "user" {
                        "accepted_event_n"
                    } else {
                        "context_n"
                    };
                    payload[key] = json!(n);
                    reducer.reduce(
                        &WireEvent::live("session", 10 + n, &row.event, payload),
                        &mut view,
                        &theme,
                    );
                }
                assert_eq!(
                    view.entries[0].status.as_deref(),
                    Some("This image did not fit. Try a model with a larger context window.")
                );
            }
            reducer.reduce_replay(&replay, &mut view, &theme);
            assert_eq!(view.entries.len(), 2);
            assert_eq!(view.entries[0].raw_text, "Compare");
            assert!(view.entries[0].status.is_some());
            assert_eq!(view.entries[1].raw_text, "Read the sign.");
            assert!(view.entries[1].status.is_none());
        }
        for (row, key, value) in [
            (2, "steer", json!(false)),
            (2, "steer_qid", Value::Null),
            (2, "has_media", json!(true)),
            (3, "omitted_input_media_n", Value::Null),
            (3, "omitted_input_media_n", json!(3)),
        ] {
            let mut events = replay.clone();
            events[row].payload[key] = value;
            let mut view = ViewState::new(80, 24);
            ProjectionReducer::default().reduce_replay(&events, &mut view, &theme);
            assert!(
                view.entries.iter().all(|entry| entry.status.is_none()),
                "{key}"
            );
        }
    }

    #[test]
    fn shared_image_omission_requires_the_current_image_and_first_attempt() {
        let theme = Theme::load();
        for (is_image, turn, marker) in [
            (false, "t", json!(2)),
            (true, "previous", json!(2)),
            (true, "t", json!(1)),
            (true, "t", json!("2")),
            (true, "t", Value::Null),
        ] {
            let mut view = ViewState::new(40, 24);
            let mut reducer = ProjectionReducer::default();
            reducer.reduce_replay(
                &[
                    event(1, "turn_start", json!({"turn_id":"t"})),
                    event(
                        2,
                        "user",
                        json!({"turn_id":"t","text":"Compare",
                        "attachments":[{"is_image":is_image}]}),
                    ),
                    event(
                        3,
                        "provider_request",
                        json!({"turn_id":turn,"request_id":"r",
                        "omitted_input_media_n":marker,
                        "input_image_omission":{"omitted":1,"total":1}}),
                    ),
                    event(
                        4,
                        "provider_request",
                        json!({"turn_id":turn,"request_id":"retry",
                        "omitted_input_media_n":2}),
                    ),
                    event(5, "user", json!({"turn_id":"t","text":"Next","steer":true})),
                    event(
                        6,
                        "provider_request",
                        json!({"turn_id":"t","request_id":"next",
                        "omitted_input_media_n":2}),
                    ),
                ],
                &mut view,
                &theme,
            );
            assert_eq!(view.entries.len(), 2);
            assert!(view.entries.iter().all(|entry| entry.status.is_none()));
        }
    }

    #[test]
    fn replayed_user_row_dedupes_into_the_live_projection() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let user_rows = |view: &ViewState| {
            view.entries
                .iter()
                .filter(|entry| {
                    matches!(
                        entry.kind,
                        crate::state::EntryKind::Speech { is_user: true }
                    )
                })
                .count()
        };
        // Live delivery: transport event identity, durable journal position
        // carried in-band as `accepted_event_n` (the daemon's live payload
        // names the journal row of the accepted prompt).
        reducer.reduce(
            &WireEvent::live(
                "session",
                3,
                "user",
                json!({"text":"hello", "turn_id":"turn-1", "accepted_event_n":2}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(user_rows(&view), 1);
        assert_eq!(view.entries[0].id, "user:event:e_journal_session_2");
        // A reconnect replays the same journal row (journal identity) into the
        // SAME live reducer: it must neither duplicate nor replace anything.
        let batch = [event(
            2,
            "user",
            json!({"text":"hello", "turn_id":"turn-1"}),
        )];
        reducer.reduce_replay(&batch, &mut view, &theme);
        reducer.reduce_replay(&batch, &mut view, &theme);
        assert_eq!(user_rows(&view), 1);
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "hello");
        assert!(reducer.diagnostics.is_empty());
    }

    #[test]
    fn live_user_frame_dedupes_against_an_earlier_replayed_row() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        // Reconnect replay lands first: the connection dropped while a turn
        // was running and attach replayed the accepted prompt.
        reducer.reduce_replay(
            &[event(
                2,
                "user",
                json!({"text":"hello", "turn_id":"turn-1"}),
            )],
            &mut view,
            &theme,
        );
        // The live copy of the same accepted prompt must not paint a second
        // bubble; the durable journal identity, not the transport id, keys it.
        reducer.reduce(
            &WireEvent::live(
                "session",
                3,
                "user",
                json!({"text":"hello", "turn_id":"turn-1", "accepted_event_n":2}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "hello");
        assert_eq!(reducer.current_user_text.as_deref(), Some("hello"));
        assert!(reducer.diagnostics.is_empty());
    }

    #[test]
    fn distinct_accepted_prompts_stay_distinct_bubbles() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        for (journal_n, transport_n) in [(2, 3), (9, 11)] {
            reducer.reduce(
                &WireEvent::live(
                    "session",
                    transport_n,
                    "user",
                    json!({"text":"retry", "turn_id":format!("turn-{journal_n}"), "accepted_event_n":journal_n}),
                ),
                &mut view,
                &theme,
            );
        }
        assert_eq!(view.turns.len(), 2);
        let ids: Vec<_> = view.entries.iter().map(|entry| entry.id.clone()).collect();
        assert_eq!(
            ids,
            vec![
                "user:event:e_journal_session_2".to_owned(),
                "user:event:e_journal_session_9".to_owned(),
            ],
            "the durable journal identity, not the transport id, keys accepted prompts"
        );
    }

    #[test]
    fn resync_required_marker_is_a_scoped_fact_not_an_unknown_row() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &WireEvent::new(
                "session",
                0,
                "resync_required",
                json!({"reason":"broadcast_lag", "dropped":7}),
            ),
            &mut view,
            &theme,
        );
        assert!(reducer.resync_required);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("reconnect to replay authoritative state")));
        // The marker must not become an "unrecognized daemon event" row; it is
        // one resync activity fact, never a transcript entry.
        assert!(!view
            .entries
            .iter()
            .any(|entry| entry.id.starts_with("unknown:")));
        assert_eq!(view.entries.len(), 1);
        // A repeated marker dedupes to the same activity row.
        reducer.reduce(
            &WireEvent::new(
                "session",
                0,
                "resync_required",
                json!({"reason":"broadcast_lag", "dropped":9}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries.len(), 1);
        // An authoritative attach result replays the gap and clears the flag.
        reducer
            .apply_attach_result(&json!({"running":false}), &mut view, &theme)
            .unwrap();
        assert!(!reducer.resync_required);
    }

    #[test]
    fn thinking_is_visible_as_one_activity_row() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "thinking",
                json!({"turn_id":"turn-1", "response_id":"response-1", "summary":true, "text":"planning"}),
            ),
            &mut view,
            &theme,
        );
        let entry = view
            .entries
            .iter()
            .find(|entry| entry.id == "thinking:session:turn-1:response-1")
            .expect("thinking activity row");
        assert!(matches!(
            entry.kind,
            crate::state::EntryKind::Activity { marker: '~' }
        ));
        assert_eq!(entry.raw_text, "planning");
        assert_eq!(entry.status.as_deref(), Some("thinking"));
    }

    #[test]
    fn thinking_summary_chunks_share_a_row_and_spool_overlap_does_not_duplicate_text() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let make_frame = |n, text| {
            WireEvent::live(
                "session",
                n,
                "thinking",
                json!({"turn_id":"turn-1","response_id":"response-1","summary":true,"text":text}),
            )
        };
        let first = make_frame(1, "Plan");
        reducer.reduce(&first, &mut view, &theme);
        let mut replay = first;
        replay.journal_n = Some(19);
        reducer.reduce(&replay, &mut view, &theme);
        reducer.reduce(&make_frame(2, "ning"), &mut view, &theme);
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| (entry.id.as_str(), entry.raw_text.as_str()))
                .collect::<Vec<_>>(),
            [("thinking:session:turn-1:response-1", "Planning")]
        );
        assert_eq!(view.total_lines, 1);
    }

    #[test]
    fn thinking_groups_after_any_disconnect_keep_each_fragment_once() {
        let theme = Theme::load();
        let live = |n, id: &str, text: &str| {
            WireEvent::live(
                "session",
                n,
                "thinking",
                json!({"turn_id":"t","response_id":id,"summary":true,"text":text}),
            )
        };
        let frames = [
            live(5, "r1", "One "),
            live(6, "r1", "two "),
            live(7, "r1", "two "),
            live(8, "r1", "three"),
            live(10, "r2", "Four"),
        ];
        // The spool names each group after its last fragment.
        let group = |row, n, id: &str, text: &str| {
            let mut wire = live(n, id, text);
            wire.journal_n = Some(row);
            wire
        };
        let snapshot = json!({"running":true,"replay":[
            group(20, 7, "r1", "One two two "),
            group(21, 8, "r1", "three"),
            group(23, 10, "r2", "Four"),
        ],"live_tail":[
            group(20, 7, "r1", "One two two "),
            group(21, 8, "r1", "three"),
            group(23, 10, "r2", "Four"),
        ]});
        for cut in 0..=frames.len() {
            // A fragment lost before the disconnect is repaired by its group.
            for lost in [None, Some(1)] {
                let mut view = ViewState::new(80, 24);
                let mut reducer = ProjectionReducer::default();
                reducer.reduce(
                    &WireEvent::live("session", 4, "turn_start", json!({"turn_id":"t"})),
                    &mut view,
                    &theme,
                );
                for (index, frame) in frames[..cut].iter().enumerate() {
                    if Some(index) != lost {
                        reducer.reduce(frame, &mut view, &theme);
                    }
                }
                for _ in 0..2 {
                    reducer
                        .apply_attach_result(&snapshot, &mut view, &theme)
                        .unwrap();
                }
                // A delayed broadcast is already covered by its group.
                reducer.reduce(&frames[3], &mut view, &theme);
                reducer.reduce(&live(11, "r2", " five"), &mut view, &theme);
                assert_eq!(
                    view.entries
                        .iter()
                        .map(|entry| entry.raw_text.as_str())
                        .collect::<Vec<_>>(),
                    ["One two two three", "Four five"],
                    "cut {cut}, lost {lost:?}"
                );
            }
        }
    }

    /// A session with a running turn and the frames that follow it.
    fn live_turn(frames: &[(&str, Value)]) -> (ProjectionReducer, ViewState) {
        let (mut view, mut reducer) = (ViewState::new(100, 40), ProjectionReducer::default());
        send_all(&mut reducer, &mut view, 0, &[("turn_start", json!({}))]);
        send_all(&mut reducer, &mut view, 1, frames);
        (reducer, view)
    }

    fn send_all(
        reducer: &mut ProjectionReducer,
        view: &mut ViewState,
        after: u64,
        frames: &[(&str, Value)],
    ) {
        for (n, (kind, payload)) in (after + 1..).zip(frames) {
            let mut payload = payload.clone();
            payload["turn_id"] = json!("t");
            let mut frame = WireEvent::live("session", n, *kind, payload);
            frame.turn_id = Some("t".into());
            reducer.reduce(&frame, view, &Theme::load());
        }
    }

    fn child_spawn(handle: &str, name: &str) -> (&'static str, Value) {
        let row = json!({"handle":handle,"name":name,"task":"Check the docs","max_steps":9,
            "source":"engine"});
        ("subagent_spawn", row)
    }

    fn painted(view: &ViewState) -> String {
        let row = |line: &RenderLine| -> String {
            line.spans.iter().map(|span| span.text.as_str()).collect()
        };
        let rows: Vec<_> = view.wrapped_lines.iter().map(row).collect();
        rows.join("\n")
    }

    fn call(view: &ViewState, id: &str) -> (String, String, String) {
        let id = format!("activity:{id}");
        let entry = view.entries.iter().find(|entry| entry.id == id).unwrap();
        let text = |text: &Option<String>| text.clone().unwrap_or_default();
        (
            text(&entry.label),
            text(&entry.status),
            entry.raw_text.clone(),
        )
    }

    #[test]
    fn tool_cards_say_what_the_call_acts_on_in_plain_words() {
        let tool = |id: &str, name: &str, args: Value| {
            ("tool", json!({"call_id":id,"tool":name,"arguments":args}))
        };
        let (_, view) = live_turn(&[
            child_spawn("sub_1", "Joy"),
            child_spawn("sub_2", "Clara"),
            tool("a", "wait_agent", json!({"ids":["sub_1","sub_2","sub_9"]})),
            tool("b", "wait_agent", json!({})),
            tool("c", "send_message", json!({"to":"sub_2","text":"hidden"})),
            tool(
                "d",
                "mcp_call",
                json!({"server":"docs","tool":"find_page","arguments":{}}),
            ),
            tool("e", "mcp_search", json!({"query":"weather"})),
            tool(
                "f",
                "spawn",
                json!({"task":"long","objective":"Read the plan\nthen more"}),
            ),
            tool("g", "exec", json!({"cmd":"cargo test\necho done"})),
            tool("h", "load_skill", json!({})),
        ]);
        let shown = painted(&view);
        for line in [
            "Wait for reports · Joy, Clara, sub_9",
            "Wait for reports · all agents",
            "Message between agents · Clara",
            "External tool · docs/find_page",
            "Search external tools · weather",
            "Sub-agent · Read the plan...",
            "Command · cargo test...",
            "Load skill",
        ] {
            assert!(shown.contains(line), "{line}\n{shown}");
        }
        for raw in [
            "wait_agent",
            "send_message",
            "mcp_",
            "spawn",
            "load_skill",
            "exec",
            "hidden",
        ] {
            assert!(!shown.contains(raw), "{raw}\n{shown}");
        }
    }

    #[test]
    fn a_launched_agent_keeps_its_card_running_until_it_finishes() {
        let launch = |id: &str, handle: &str| {
            let call = json!({"call_id":id,"tool":"spawn","arguments":{"objective":"Read"}});
            let result = json!({"call_id":id,"tool":"spawn","status":"succeeded","executed":true,
                "text":"Agent started","meta":{"launched":true,"subagent_handle":handle}});
            [("tool", call), ("tool_result", result)]
        };
        let finish = |handle: &str, status: &str, error: Value| {
            let row = json!({"handle":handle,"status":status,"error":error,"source":"engine"});
            ("subagent_finish", row)
        };
        let [first, first_result] = launch("a", "sub_1");
        let [second, second_result] = launch("b", "sub_2");
        let (mut reducer, mut view) = live_turn(&[
            first,
            second,
            child_spawn("sub_1", "Joy"),
            child_spawn("sub_2", "Clara"),
            first_result,
            // This one ends before its launch receipt arrives.
            finish("sub_2", "completed", Value::Null),
            second_result,
        ]);
        let (label, status, text) = call(&view, "a");
        assert_eq!(
            (label.as_str(), status.as_str()),
            ("spawn Joy: Read", "running")
        );
        assert!(!text.contains("Agent started"), "{text}");
        assert_eq!(call(&view, "b").1, "completed");
        assert!(painted(&view).contains("Sub-agent · Joy: Read"));

        send_all(
            &mut reducer,
            &mut view,
            20,
            &[finish("sub_1", "failed", json!("No model answered"))],
        );
        let (_, status, text) = call(&view, "a");
        assert_eq!(status, "failed");
        assert!(text.contains("No model answered"), "{text}");
    }

    #[test]
    fn collected_and_awaited_reports_never_show_the_json_of_the_model() {
        let result = json!({"state":"timeout","reports":[
            {"id":"sub_1","name":"Joy","status":"completed","text":"All good"}],
            "more":["sub_2"],"pending":["sub_3"]});
        let (mut reducer, mut view) = live_turn(&[
            child_spawn("sub_1", "Joy"),
            child_spawn("sub_2", "Clara"),
            (
                "tool",
                json!({"call_id":"a","tool":"wait_agent","arguments":{}}),
            ),
            (
                "tool_result",
                json!({"call_id":"a","tool":"wait_agent","status":"succeeded","executed":true,
                "text":result.to_string()}),
            ),
        ]);
        assert_eq!(
            call(&view, "a").2,
            "The time limit of this wait was reached.\n\nJoy (completed)\nAll good\n\n\
             Also finished: Clara\n\nStill running: sub_3"
        );
        let cut = &result.to_string()[..40];
        assert!(!agent_text::waited(&view.swarm, cut).unwrap().contains('{'));
        assert_eq!(
            agent_text::waited(&view.swarm, "No agent is running."),
            None
        );

        let before = view.entries.len();
        let live = json!({"source":"collected","direction":"received","ids":["sub_1","sub_2"],
            "names":["Joy","Clara"]});
        send_all(&mut reducer, &mut view, 20, &[("subagent_message", live)]);
        assert_eq!(
            view.entries[before].raw_text,
            "Reports received: Joy, Clara"
        );
        // The same row again from the journal, and a row of an older session.
        let mut row = json!({"source":"collected","ids":["sub_1","sub_2"],
            "names":["Joy","Clara"],"from_name":"wait_agent","text":result.to_string()});
        let old = json!({"from_name":"wait_agent","to_name":"main","text":result.to_string()});
        row["turn_id"] = json!("t");
        let snapshot = json!({"running":true,"live_tail":[],"replay":[
            event(12, "subagent_message", row)]});
        reducer
            .apply_attach_result(&snapshot, &mut view, &Theme::load())
            .unwrap();
        let notes = |view: &ViewState| {
            let is_note = |entry: &&LedgerEntry| entry.raw_text.starts_with("Reports received");
            view.entries.iter().filter(is_note).count()
        };
        assert_eq!(notes(&view), 1);
        assert_eq!(
            agent_text::collected(&view.swarm, &old).as_deref(),
            Some("Reports received: Joy")
        );
        assert!(!painted(&view).contains('{'), "{}", painted(&view));
    }

    #[test]
    fn journaled_notes_and_peer_messages_claim_their_live_copy_once() {
        let theme = Theme::load();
        let peer = json!({"from_name":"Ada","to_name":"Bo","text":"Use v2"});
        let with_turn = |mut payload: Value| {
            payload["turn_id"] = json!("t");
            payload
        };
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        for frame in [
            WireEvent::live("session", 4, "turn_start", json!({"turn_id":"t"})),
            WireEvent::live("session", 5, "note", with_turn(json!({"text":"Retrying"}))),
            WireEvent::live("session", 6, "subagent_message", with_turn(peer.clone())),
        ] {
            reducer.reduce(&frame, &mut view, &theme);
        }
        // The second "Retrying" row was written while the client was away.
        let snapshot = json!({"running":true,"live_tail":[],"replay":[
            event(12, "note", json!({"text":"Retrying"})),
            event(13, "subagent_message", peer),
            event(14, "note", json!({"text":"Retrying"})),
        ]});
        for _ in 0..2 {
            reducer
                .apply_attach_result(&snapshot, &mut view, &theme)
                .unwrap();
        }
        let notes = |view: &ViewState| {
            view.entries
                .iter()
                .map(|entry| entry.raw_text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(notes(&view), ["Retrying", "Ada → Bo: Use v2", "Retrying"]);
        // An unclaimed live note cannot hide the same note of a later turn.
        for frame in [
            WireEvent::live("session", 20, "note", with_turn(json!({"text":"Again"}))),
            event(30, "turn_start", json!({"turn_id":"next"})),
            event(31, "note", json!({"text":"Again"})),
        ] {
            reducer.reduce(&frame, &mut view, &theme);
        }
        assert_eq!(notes(&view)[3..], ["Again", "Again"]);
    }

    #[test]
    fn replayed_bookkeeping_is_quiet_but_future_kinds_are_not() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let kinds = [
            "steer",
            "queue_claimed",
            "quality_check",
            "quality_completion_honesty",
            "review_cancelled",
            "context_review",
            "context_handoff",
            "recovery_acknowledged",
            "clarification",
            "assumption",
        ];
        let rows = kinds
            .iter()
            .zip(1..)
            .map(|(kind, n)| event(n, kind, json!({"turn_id":"t"})))
            .collect::<Vec<_>>();
        reducer.reduce_replay(&rows, &mut view, &theme);
        assert!(view.entries.is_empty(), "{:?}", view.entries);
        assert!(reducer.diagnostics.is_empty());
        reducer.reduce_replay(&[event(99, "future", json!({}))], &mut view, &theme);
        assert_eq!(
            view.entries[0].raw_text,
            "unrecognized daemon event: future"
        );
    }

    #[test]
    fn clearing_mid_turn_keeps_the_open_answer_without_restoring_earlier_prose() {
        let theme = Theme::load();
        let live = |n, kind: &str, mut payload: Value| {
            payload["turn_id"] = json!("t");
            WireEvent::live("session", n, kind, payload)
        };
        let frames = [
            live(1, "turn_start", json!({})),
            live(
                2,
                "provider_request",
                json!({"request_id":"r1","context_n":2}),
            ),
            live(3, "text", json!({"text":"Checking. "})),
            live(4, "provider_done", json!({"request_id":"r1","context_n":2})),
            live(5, "tool", json!({"tool":"read","call_id":"c"})),
            live(6, "result", json!({"call_id":"c","status":"succeeded"})),
            live(
                7,
                "provider_request",
                json!({"request_id":"r2","context_n":7}),
            ),
            live(8, "text", json!({"text":"Do"})),
            live(9, "text", json!({"text":"ne."})),
            live(10, "assistant_committed", json!({"text":"Checking. Done."})),
        ];
        // Clear after the first text, after the tool and during the answer.
        for clears in [vec![6], vec![7], vec![8], vec![4, 8], vec![6, 9]] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            for (index, frame) in frames.iter().enumerate() {
                reducer.reduce(frame, &mut view, &theme);
                if clears.contains(&(index + 1)) {
                    reducer.clear_visible_transcript(&mut view, &theme);
                }
            }
            let prose = view
                .turns
                .iter()
                .map(|turn| turn.text.as_str())
                .collect::<Vec<_>>();
            assert_eq!(prose, ["Done."], "clears {clears:?}");
        }
    }

    fn first_row(view: &ViewState) -> String {
        view.wrapped_lines[0]
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect()
    }

    fn raw_thinking(n: u64, text: &str, elapsed_ms: u64) -> WireEvent {
        WireEvent::live(
            "session",
            n,
            "thinking",
            json!({"turn_id":"t","response_id":"r1","summary":false,"reasoning":"raw",
                   "text":text,"elapsed_ms":elapsed_ms}),
        )
    }

    #[test]
    fn raw_reasoning_gets_a_card_that_closes_with_whatever_comes_next() {
        let theme = Theme::load();
        for (kind, payload) in [
            ("text", json!({"text":"Answer"})),
            ("assistant_committed", json!({"text":"Answer"})),
            ("tool", json!({"tool":"read","call_id":"c"})),
            ("provider_done", json!({"request_id":"r1","context_n":2})),
            ("provider_error", json!({"stage":"stream"})),
            ("error", json!({"message":"stopped"})),
            ("turn_end", json!({})),
        ] {
            let mut view = ViewState::new(80, 24);
            view.set_reasoning_view(crate::prefs::ReasoningView::Auto, &theme);
            let mut reducer = ProjectionReducer::default();
            for frame in [
                WireEvent::live("session", 1, "turn_start", json!({"turn_id":"t"})),
                WireEvent::live(
                    "session",
                    2,
                    "provider_request",
                    json!({"turn_id":"t","request_id":"r1","context_n":2}),
                ),
                raw_thinking(3, "First", 300),
                raw_thinking(4, " then", 3200),
                WireEvent::live("session", 5, "text", json!({"turn_id":"t","text":""})),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            assert_eq!(first_row(&view), "Reasoning", "{kind}");
            assert_eq!(view.line_markers[0], Some('▾'), "{kind}");
            let mut payload = payload;
            payload["turn_id"] = json!("t");
            reducer.reduce(
                &WireEvent::live("session", 6, kind, payload),
                &mut view,
                &theme,
            );
            assert_eq!(first_row(&view), "Reasoned for 3 s", "{kind}");
            assert_eq!(view.line_markers[0], Some('▸'), "{kind}");
        }
    }

    #[test]
    fn reopened_reasoning_keeps_its_time_and_is_over_when_nothing_runs() {
        let theme = Theme::load();
        for (running, title) in [(true, "Reasoning"), (false, "Reasoned for 7 s")] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            let mut row = raw_thinking(3, "First then", 7400);
            row.journal_n = Some(9);
            reducer
                .apply_attach_result(
                    &json!({"running":running,"replay":[row],"live_tail":[]}),
                    &mut view,
                    &theme,
                )
                .unwrap();
            assert_eq!(first_row(&view), title);
        }
    }

    #[test]
    fn composer_reads_every_level_and_the_input_facts_and_nothing_else() {
        let read = |composer: Value| {
            let mut payload =
                json!({"composer":{"model":"m","model_revision":1,"effects_posture":"off"}});
            for (key, value) in composer.as_object().unwrap() {
                payload["composer"][key] = value.clone();
            }
            parse_composer_metadata(&payload, "m").unwrap()
        };
        for (name, label) in [
            ("none", "no reasoning"),
            ("minimal", "minimal"),
            ("low", "low"),
            ("medium", "medium"),
            ("high", "high"),
            ("xhigh", "very high"),
            ("max", "maximum"),
            ("on", "reasoning on"),
        ] {
            let effort = read(json!({"planned_effort":name})).planned_effort;
            assert_eq!(effort.map(ComposerEffort::label), Some(label));
        }
        for unknown in [
            json!("ultra"),
            json!("High"),
            json!(""),
            json!(3),
            Value::Null,
        ] {
            assert_eq!(read(json!({"planned_effort":unknown})).planned_effort, None);
        }
        assert_eq!(read(json!({})).inputs, None);
        let inputs = read(json!({"inputs":{
            "vision":{"value":false,"source":"person","sendable":true},
            "video":{"value":true,"source":"service","sendable":false},
            "audio":{"value":null,"source":null,"sendable":true},
        }}))
        .inputs
        .unwrap();
        let fact = |accepted, by_person, sendable| InputFact {
            accepted,
            by_person,
            sendable,
        };
        assert_eq!(inputs.images, fact(Some(false), true, true));
        assert_eq!(inputs.video, fact(Some(true), false, false));
        assert_eq!(inputs.audio, fact(None, false, true));
        assert_eq!(inputs.files, InputFact::default());
    }

    #[test]
    fn unmarked_thinking_and_empty_or_unbound_summaries_get_no_card() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        for (n, payload) in [
            (1, json!({"response_id":"r1","text":"raw"})),
            (2, json!({"response_id":"r1","text":"raw","summary":false})),
            (3, json!({"response_id":"r1","text":"raw","summary":"true"})),
            (4, json!({"response_id":"r1","text":" ","summary":true})),
            (5, json!({"text":"unbound","summary":true})),
        ] {
            reducer.reduce(&event(n, "thinking", payload), &mut view, &theme);
        }
        assert!(view.entries.is_empty());
    }

    #[test]
    fn late_thinking_after_turn_end_is_diagnostic_and_ignored() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_start", json!({"turn_id":"turn-1"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "thinking",
                json!({"response_id":"r1","text":"before terminal","summary":true}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(&event(3, "turn_end", json!({})), &mut view, &theme);
        reducer.reduce(
            &event(
                4,
                "thinking",
                json!({"response_id":"r1","text":"late","summary":true}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| entry.raw_text.contains("late"))
                .count(),
            0
        );
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("late thinking")));
    }

    #[test]
    fn turn_budget_adds_one_explanation_live_and_on_replay() {
        let theme = Theme::load();
        for (axis, label) in [
            ("wall_time", "Turn time limit reached"),
            ("unknown", "Turn limit reached"),
        ] {
            let start = event(1, "turn_start", json!({"turn_id":"t"}));
            let facts = event(2, "budget", json!({"axis":axis}));
            let end = event(3, "turn_end", json!({"reason":"budget","axis":axis}));
            for replay in [false, true] {
                let mut view = ViewState::new(80, 24);
                let mut reducer = ProjectionReducer::default();
                if replay {
                    reducer.reduce_replay(
                        &[start.clone(), facts.clone(), end.clone()],
                        &mut view,
                        &theme,
                    );
                } else {
                    reducer.reduce(&start, &mut view, &theme);
                    reducer.reduce(&end, &mut view, &theme);
                    reducer.reduce(&end, &mut view, &theme);
                }
                assert_eq!(view.stop_reason.as_deref(), Some("budget"));
                assert_eq!(view.entries.len(), 1);
                assert_eq!(view.entries[0].raw_text, label);
                assert!(!reducer.should_emit_bell_on_turn_end);
            }
        }
    }

    /// P4: an engine announcement is a quiet transcript line. Before this arm
    /// it fell through to the unknown-event path and painted a `!` warning,
    /// making a normal capability announcement look like a broken daemon.
    #[test]
    fn an_engine_note_is_a_quiet_row_not_an_unknown_event() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "note",
                json!({"text": "probing gpt-6.2-sol capabilities…"}),
            ),
            &mut view,
            &theme,
        );

        assert_eq!(view.entries.len(), 1);
        let entry = &view.entries[0];
        assert!(matches!(
            entry.kind,
            crate::state::EntryKind::Activity { marker: '·' }
        ));
        assert_eq!(entry.raw_text, "probing gpt-6.2-sol capabilities…");
        assert_eq!(entry.status.as_deref(), Some("note"));
        assert!(reducer.diagnostics.is_empty(), "{:?}", reducer.diagnostics);

        // A malformed note is diagnosable and consumes no identity, so a
        // corrected frame with the same sequence still lands.
        reducer.reduce(&event(2, "note", json!({"text": "   "})), &mut view, &theme);
        assert_eq!(
            reducer.diagnostics,
            ["note ignored: text must be a non-empty string"]
        );
        assert_eq!(view.entries.len(), 1);
        reducer.reduce(
            &event(2, "note", json!({"text": "corrected"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries.len(), 2);
        assert_eq!(view.entries[1].raw_text, "corrected");

        // Control characters never reach the terminal, and the row is bounded.
        let long = format!("\u{1b}[31m{}", "x".repeat(NOTE_TEXT_MAX + 40));
        reducer.reduce(&event(3, "note", json!({"text": long})), &mut view, &theme);
        let last = view.entries.last().expect("note row");
        assert!(!last.raw_text.contains('\u{1b}'));
        assert_eq!(last.raw_text.chars().count(), NOTE_TEXT_MAX);
    }

    #[test]
    fn unknown_and_error_events_remain_visible_as_diagnostics() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let unknown = event(1, "future", json!({"new": true}));
        reducer.reduce(&unknown, &mut view, &theme);
        reducer.reduce(&unknown, &mut view, &theme);
        reducer.reduce(
            &event(2, "error", json!({"text": "failed"})),
            &mut view,
            &theme,
        );

        assert_eq!(view.entries.len(), 2);
        let entry = &view.entries[0];
        assert_eq!(entry.id, "unknown:event:e_journal_session_1");
        assert!(matches!(
            entry.kind,
            crate::state::EntryKind::Activity { marker: '!' }
        ));
        assert_eq!(entry.raw_text, "unrecognized daemon event: future");
        assert_eq!(entry.status.as_deref(), Some("unknown"));
        // The terminal error keeps its own transcript row, so the cause can be
        // recovered from the ledger even after the header band is gone.
        let error_row = &view.entries[1];
        assert_eq!(error_row.id, "turn-error:legacy");
        assert_eq!(error_row.raw_text, "failed");
        assert_eq!(error_row.status.as_deref(), Some("failed"));
        assert_eq!(
            reducer.diagnostics,
            ["unknown daemon event preserved: future", "failed"]
        );
        assert_eq!(view.generation, GenerationState::Error);
    }

    #[test]
    fn error_event_retains_bounded_sanitized_daemon_context_before_diagnostics() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let source = format!("failure\n{}", "x".repeat(LATEST_ERROR_MAX + 20));
        reducer.reduce(
            &event(1, "error", json!({"error": source})),
            &mut view,
            &theme,
        );

        let latest = view.latest_error.clone().expect("daemon error retained");
        assert!(latest.starts_with("failure�"));
        assert_eq!(latest.chars().count(), LATEST_ERROR_MAX);
        assert_eq!(
            reducer.diagnostics.last().map(String::as_str),
            Some(source.as_str())
        );

        reducer.reduce(&event(2, "turn_start", json!({})), &mut view, &theme);
        // The next turn releases the previous failure: its cause lives in
        // the transcript's failure row, not as a stale header band.
        assert_eq!(view.latest_error, None);
        reducer.reduce(&event(3, "turn_end", json!({})), &mut view, &theme);
        assert_eq!(view.latest_error, None);
    }

    #[test]
    fn turn_suspend_preserves_streamed_assistant_and_resume_delta() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_start", json!({"turn_id":"turn-1"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(2, "assistant_delta", json!({"text":"partial"})),
            &mut view,
            &theme,
        );
        reducer.reduce(&event(3, "turn_suspend", json!({})), &mut view, &theme);
        assert_eq!(view.generation, GenerationState::Suspended);
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "partial");
        assert!(reducer.assistant_open);
        assert!(!reducer.turn_terminal);
        reducer.reduce(
            &event(4, "assistant_delta", json!({"text":" resumed"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.generation, GenerationState::Generating);
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "partial resumed");
    }

    #[test]
    fn turn_suspend_without_assistant_does_not_materialize_phantom_answer() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
        reducer.reduce(&event(2, "turn_suspend", json!({})), &mut view, &theme);
        assert_eq!(view.generation, GenerationState::Suspended);
        assert!(view.turns.is_empty());
        assert!(!reducer.assistant_open);
        assert!(!reducer.turn_terminal);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line == "turn suspended; resume remains daemon-owned"));
    }

    #[test]
    fn late_delta_after_turn_end_cannot_remount_the_answer() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
        reducer.reduce(
            &event(2, "assistant_delta", json!({"text": "done"})),
            &mut view,
            &theme,
        );
        reducer.reduce(&event(3, "turn_end", json!({})), &mut view, &theme);
        reducer.reduce(
            &event(4, "assistant_delta", json!({"text": "late"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "done");
        assert!(reducer.diagnostics.iter().any(|line| line.contains("late")));
    }

    #[test]
    fn queue_frames_replace_snapshot_and_do_not_merge_stale_items() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "queue_added",
                json!({"queue": [{"qid": "q1", "text": "one"}]}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "queue_state",
                json!({"queue": [{"qid": "q2", "text": "two"}]}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(reducer.queue.len(), 1);
        assert_eq!(reducer.queue[0]["qid"], "q2");
        assert_eq!(view.queue_depth, 1);
    }

    #[test]
    fn mirrored_child_queue_frames_do_not_replace_parent_commitments() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "queue_added",
                json!({"queue":[{"qid":"parent"}],"revision":7}),
            ),
            &mut view,
            &theme,
        );
        for (index, kind) in [
            "queue_added",
            "queue_updated",
            "queue_injected",
            "queue_cancelled",
            "queue_state",
        ]
        .into_iter()
        .enumerate()
        {
            // Real flattened wire frames deserialize frame origin outside the
            // payload. Explicit-payload/constructed frames can carry it inside.
            let wire: WireEvent = serde_json::from_value(json!({
                "event":kind,"session":"session","event_n":index + 2,
                "origin_session":"child","handle":"sub_1",
                "queue":[],"revision":99,
            }))
            .unwrap();
            reducer.reduce(&wire, &mut view, &theme);
            reducer.reduce(
                &event(
                    index as u64 + 10,
                    kind,
                    json!({
                        "origin_session":"child","queue":[],"revision":100,
                    }),
                ),
                &mut view,
                &theme,
            );
        }
        assert_eq!(reducer.queue, vec![json!({"qid":"parent"})]);
        assert_eq!(reducer.queue_revision, Some(7));
        assert_eq!(view.queue_depth, 1);
        assert!(view.turns.is_empty());
    }

    #[test]
    fn queue_item_origin_session_is_not_a_frame_mirror() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let item = json!({"qid":"parent-item","origin_session":"child"});
        reducer.reduce(
            &event(
                1,
                "queue_state",
                json!({"queue":[item.clone()],"revision":1}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(reducer.queue, vec![item]);
        assert_eq!(reducer.queue_revision, Some(1));
        assert_eq!(view.queue_depth, 1);
    }

    #[test]
    fn stale_live_queue_snapshots_cannot_roll_back_newer_revision() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "queue_state",
                json!({"queue":[{"qid":"new"}],"queue_revision":9}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(2, "queue_cancelled", json!({"queue":[],"revision":8})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                3,
                "queue_state",
                json!({"queue":[{"qid":"old"}],"queue_revision":7}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(reducer.queue, vec![json!({"qid":"new"})]);
        assert_eq!(reducer.queue_revision, Some(9));
        assert_eq!(view.queue_depth, 1);
    }

    #[test]
    fn stale_attach_queue_cannot_overwrite_live_or_its_newer_tail() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "queue_state",
                json!({"queue":[{"qid":"live"}],"revision":9}),
            ),
            &mut view,
            &theme,
        );
        reducer
            .apply_attach_result(&json!({"queue":[],"queue_revision":8}), &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.queue, vec![json!({"qid":"live"})]);
        assert_eq!(reducer.queue_revision, Some(9));
        reducer
            .apply_attach_result(
                &json!({
                    "queue":[],"revision":9,
                    "live_tail":[event(2, "queue_state", json!({
                        "queue":[{"qid":"tail"}],"queue_revision":10,
                    }))],
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(reducer.queue, vec![json!({"qid":"tail"})]);
        assert_eq!(reducer.queue_revision, Some(10));
        assert_eq!(view.queue_depth, 1);
    }

    #[test]
    fn missing_or_malformed_live_queue_does_not_clear_known_snapshot() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "queue_state",
                json!({"queue":[{"qid":"keep"}],"revision":1}),
            ),
            &mut view,
            &theme,
        );
        for (index, payload) in [
            json!({"revision":2}),
            json!({"queue":null,"revision":3}),
            json!({"queue":{},"revision":4}),
            json!({"queue":"not-a-snapshot","revision":5}),
            json!({"queue":[],"revision":"bad"}),
            json!({"queue":[],"queue_revision":-1}),
        ]
        .into_iter()
        .enumerate()
        {
            reducer.reduce(
                &event(index as u64 + 2, "queue_state", payload),
                &mut view,
                &theme,
            );
            assert_eq!(reducer.queue, vec![json!({"qid":"keep"})]);
            assert_eq!(reducer.queue_revision, Some(1));
            assert_eq!(view.queue_depth, 1);
        }
    }

    #[test]
    fn missing_attach_queue_does_not_advance_its_revision() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"queue":[{"qid":"keep"}],"queue_revision":4}),
                &mut view,
                &theme,
            )
            .unwrap();
        reducer
            .apply_attach_result(&json!({"queue_revision":99}), &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.queue, vec![json!({"qid":"keep"})]);
        assert_eq!(reducer.queue_revision, Some(4));
        assert_eq!(view.queue_depth, 1);
        for invalid in [
            json!({"queue":null,"queue_revision":5}),
            json!({"queue":[],"queue_revision":"bad"}),
            json!({"queue":[],"revision":-1}),
        ] {
            assert!(reducer
                .apply_attach_result(&invalid, &mut view, &theme)
                .is_err());
            assert_eq!(reducer.queue, vec![json!({"qid":"keep"})]);
            assert_eq!(reducer.queue_revision, Some(4));
            assert_eq!(view.queue_depth, 1);
        }
    }

    #[test]
    fn equal_queue_revisions_are_idempotent_but_cannot_change_snapshot() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let snapshot = json!({"queue":[{"qid":"keep"}],"revision":4});
        let first = event(1, "queue_state", snapshot.clone());
        reducer.reduce(&first, &mut view, &theme);
        let diagnostics = reducer.diagnostics.clone();
        reducer.reduce(&first, &mut view, &theme);
        reducer.reduce(
            &event(2, "queue_state", snapshot.clone()),
            &mut view,
            &theme,
        );
        reducer
            .apply_attach_result(&snapshot, &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.diagnostics, diagnostics);
        for (index, payload) in [
            json!({"queue":[],"revision":4}),
            json!({"queue":[{"qid":"conflict"}],"queue_revision":4}),
        ]
        .into_iter()
        .enumerate()
        {
            reducer.reduce(
                &event(index as u64 + 3, "queue_state", payload.clone()),
                &mut view,
                &theme,
            );
            reducer
                .apply_attach_result(&payload, &mut view, &theme)
                .unwrap();
            assert_eq!(reducer.queue, vec![json!({"qid":"keep"})]);
            assert_eq!(reducer.queue_revision, Some(4));
            assert_eq!(view.queue_depth, 1);
        }
    }

    #[test]
    fn revisionless_legacy_queue_snapshots_keep_arrival_order_replacement() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "queue_added", json!({"queue":[{"qid":"live"}]})),
            &mut view,
            &theme,
        );
        reducer
            .apply_attach_result(&json!({"queue":[{"qid":"attach"}]}), &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.queue, vec![json!({"qid":"attach"})]);
        reducer.reduce(
            &event(2, "queue_state", json!({"queue":[]})),
            &mut view,
            &theme,
        );
        assert!(reducer.queue.is_empty());
        assert_eq!(reducer.queue_revision, None);
        assert_eq!(view.queue_depth, 0);
    }

    #[test]
    fn unrevisioned_queue_cannot_replace_known_versioned_snapshot() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let queue = json!([{"qid":"keep"}]);
        reducer.reduce(
            &event(1, "queue_added", json!({"queue":queue,"revision":4})),
            &mut view,
            &theme,
        );
        let diagnostics = reducer.diagnostics.clone();
        reducer.reduce(
            &event(2, "queue_state", json!({"queue":queue})),
            &mut view,
            &theme,
        );
        reducer
            .apply_attach_result(&json!({"queue":queue}), &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.diagnostics, diagnostics);
        reducer.reduce(
            &event(3, "queue_state", json!({"queue":[]})),
            &mut view,
            &theme,
        );
        reducer
            .apply_attach_result(&json!({"queue":[]}), &mut view, &theme)
            .unwrap();
        reducer
            .restore_snapshot(&[], &[], &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.queue, vec![json!({"qid":"keep"})]);
        assert_eq!(reducer.queue_revision, Some(4));
        assert_eq!(view.queue_depth, 1);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("unrevisioned")));
        reducer.reduce(
            &event(4, "queue_state", json!({"queue":[],"revision":3})),
            &mut view,
            &theme,
        );
        assert_eq!(reducer.queue, vec![json!({"qid":"keep"})]);
        reducer.reduce(
            &event(5, "queue_state", json!({"queue":[],"revision":5})),
            &mut view,
            &theme,
        );
        assert!(reducer.queue.is_empty());
        assert_eq!(reducer.queue_revision, Some(5));
        assert_eq!(view.queue_depth, 0);
    }

    #[test]
    fn attach_snapshot_restores_pending_gate_and_queue_without_local_authority() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .restore_snapshot(
                &[json!({
                    "gate_id":"ap-1","session_id":"session","gate_kind":"approval",
                    "description":"edit a.txt","options":[],"multiple":false
                })],
                &[json!({"qid":"q1","text":"queued"})],
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "ap-1");
        assert_eq!(reducer.queue[0]["qid"], "q1");
        assert_eq!(view.queue_depth, 1);
    }

    #[test]
    fn native_partial_reconnect_reconciles_groups_across_repeated_full_and_incremental_attach() {
        let theme = Theme::load();
        let live = |n, kind, mut payload: Value| {
            payload["turn_id"] = json!("current");
            WireEvent::live("session", n, kind, payload)
        };
        let mut prefix = live(14, "text", json!({"text":"First "}));
        prefix.journal_n = Some(8);
        let mut group = live(17, "text", json!({"text":"Été 🦔 again"}));
        group.journal_n = Some(9);
        let full = json!({"running":true,"replay":[
            event(1,"turn_start",json!({"turn_id":"old"})),
            event(3,"assistant",json!({"turn_id":"old","text":"Earlier."})),
            event(4,"turn_end",json!({"turn_id":"old","reason":"done"})),
            event(5,"turn_start",json!({"turn_id":"current"})),
            event(6,"user",json!({"turn_id":"current","text":"Question"})),
            event(7,"provider_request",json!({"turn_id":"current","request_id":"r"}))
        ],"live_tail":[prefix,group]});
        for from_start in [true, false] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            for frame in [
                WireEvent::live(
                    "session",
                    1,
                    "turn_start",
                    json!({"turn_id":"old","context_boundary_n":1}),
                ),
                WireEvent::live(
                    "session",
                    2,
                    "text",
                    json!({"turn_id":"old","text":"Earlier."}),
                ),
                WireEvent::live(
                    "session",
                    3,
                    "assistant_committed",
                    json!({"turn_id":"old","text":"Earlier."}),
                ),
                WireEvent::live(
                    "session",
                    4,
                    "turn_end",
                    json!({"turn_id":"old","reason":"done"}),
                ),
                live(10, "turn_start", json!({"context_boundary_n":5})),
                live(11, "user", json!({"accepted_event_n":6,"text":"Question"})),
                live(
                    12,
                    "provider_request",
                    json!({"request_id":"r","context_n":7}),
                ),
                live(14, "text", json!({"text":"First "})),
                live(15, "text", json!({"text":"Été "})),
                live(16, "text", json!({"text":"🦔 "})),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            let mut snapshot = full.clone();
            if !from_start {
                // On reconnect the controller normally asks for rows
                // after the accepted user cursor. The spool stays whole.
                snapshot["replay"] = json!([full["replay"][5]]);
            }
            let mut stored = None;
            for attempt in 0..3 {
                if attempt == 2 {
                    snapshot["replay"] = json!([]);
                }
                let cursor = reducer
                    .apply_attach_result(&snapshot, &mut view, &theme)
                    .unwrap();
                assert_eq!(cursor, Some(9));
                assert_eq!(
                    view.turns
                        .iter()
                        .map(|t| t.text.as_str())
                        .collect::<Vec<_>>(),
                    ["Earlier.", "Question", "First Été 🦔 again"]
                );
                let lengths = (reducer.seen.len(), reducer.delivery_positions.len());
                assert_eq!(*stored.get_or_insert(lengths), lengths);
            }
            for frame in [
                live(17, "text", json!({"text":"again"})),
                live(18, "text", json!({"text":"!"})),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            assert_eq!(view.turns.len(), 3);
            assert_eq!(view.turns[2].text, "First Été 🦔 again!");
        }
    }

    #[test]
    fn native_partial_reconnect_preserves_equal_and_prefix_sharing_deltas() {
        let theme = Theme::load();
        for (prior, next, expected) in [
            (true, "ha", "haha"),
            (true, "ha!", "haha!"),
            (false, "ha!", "haha!"),
        ] {
            let mut reducer = ProjectionReducer::default();
            let mut view = ViewState::new(80, 24);
            let mut first =
                WireEvent::live("session", 10, "text", json!({"turn_id":"t","text":"ha"}));
            for frame in [
                WireEvent::live(
                    "session",
                    6,
                    "turn_start",
                    json!({"turn_id":"t","context_boundary_n":6}),
                ),
                WireEvent::live(
                    "session",
                    8,
                    "provider_request",
                    json!({"turn_id":"t","request_id":"r","context_n":8}),
                ),
                first.clone(),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            first.journal_n = Some(9);
            let mut second =
                WireEvent::live("session", 11, "text", json!({"turn_id":"t","text":next}));
            // Same journal number as the first delta's live counter.
            second.journal_n = Some(10);
            let tail = if prior {
                vec![first, second]
            } else {
                vec![second]
            };
            let snapshot = json!({"running":true,"replay":[],"live_tail":tail});
            reducer
                .apply_owned_attach_result(snapshot, &mut view, &theme)
                .unwrap();
            assert_eq!(view.turns.len(), 1);
            assert_eq!(view.turns[0].text, expected);
        }
    }

    #[test]
    fn late_stream_frames_warn_once_without_consuming_a_future_turn() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let live = |n, kind, turn, text| {
            WireEvent::live("session", n, kind, json!({"turn_id":turn,"text":text}))
        };
        reducer.reduce(&live(20, "turn_start", "current", ""), &mut view, &theme);
        reducer.reduce(&live(21, "text", "current", "active"), &mut view, &theme);
        for frame in [
            live(12, "text", "older", "old"),
            live(13, "assistant_delta", "older", "old"),
            live(14, "assistant_committed", "older", ""),
        ] {
            reducer.reduce(&frame, &mut view, &theme);
            reducer.reduce(&frame, &mut view, &theme);
        }
        let next = live(24, "assistant_committed", "next", "answer");
        reducer.reduce(&next, &mut view, &theme);
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "active");
        assert_eq!(
            reducer.diagnostics,
            ["turn frame older than the current turn boundary ignored"; 3]
        );
        reducer.reduce(&live(22, "turn_end", "current", ""), &mut view, &theme);
        reducer.reduce(&live(23, "turn_start", "next", ""), &mut view, &theme);
        reducer.reduce(&next, &mut view, &theme);
        assert_eq!(view.turns.len(), 2);
        assert_eq!(view.turns[1].text, "answer");
    }

    #[test]
    fn native_retry_empty_commit_only_clears_the_current_open_response() {
        let theme = Theme::load();
        let live = |n, kind, mut payload: Value| {
            payload["turn_id"] = json!("t");
            WireEvent::live("session", n, kind, payload)
        };
        for with_requests in [true, false] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            reducer.reduce(&live(1, "turn_start", json!({})), &mut view, &theme);
            if with_requests {
                reducer.reduce(
                    &live(
                        2,
                        "provider_request",
                        json!({"request_id":"r1","context_n":2}),
                    ),
                    &mut view,
                    &theme,
                );
            }
            for frame in [
                live(3, "text", json!({"text":"old"})),
                live(
                    4,
                    "error",
                    json!({"message":"stream fault","terminal":false}),
                ),
                WireEvent::live(
                    "session",
                    5,
                    "assistant_committed",
                    json!({"turn_id":"stale","text":""}),
                ),
                WireEvent::live(
                    "another",
                    6,
                    "assistant_committed",
                    json!({"turn_id":"t","text":""}),
                ),
                live(7, "assistant_committed", json!({})),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            assert_eq!(view.turns[0].text, "old");
            if with_requests {
                reducer.reduce(
                    &live(
                        8,
                        "provider_request",
                        json!({"request_id":"r2","context_n":6}),
                    ),
                    &mut view,
                    &theme,
                );
                reducer.reduce(
                    &live(9, "provider_done", json!({"request_id":"r2","context_n":6})),
                    &mut view,
                    &theme,
                );
            }
            reducer.reduce(
                &live(10, "assistant_committed", json!({"text":""})),
                &mut view,
                &theme,
            );
            assert!(view.turns.is_empty());
            assert!(view.entries.is_empty());
            reducer.reduce_replay(
                &[
                    event(
                        11,
                        "assistant",
                        json!({"turn_id":"t","text":"","usage":null}),
                    ),
                    event(12, "turn_end", json!({"turn_id":"t","reason":"done"})),
                ],
                &mut view,
                &theme,
            );
            assert!(view.turns.is_empty());
            assert!(view.entries.is_empty());
        }
    }

    #[test]
    fn native_retry_does_not_discard_a_completed_or_replayed_steer_boundary() {
        let theme = Theme::load();
        let live = |n, kind, mut payload: Value| {
            payload["turn_id"] = json!("t");
            WireEvent::live("session", n, kind, payload)
        };
        for replayed in [true, false] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            for frame in [
                live(1, "turn_start", json!({})),
                live(
                    2,
                    "provider_request",
                    json!({"request_id":"r1","context_n":2}),
                ),
                live(3, "text", json!({"text":"Saved."})),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            if replayed {
                // A reconnect may already have the durable text but no live done.
                reducer.reduce_replay(
                    &[event(
                        5,
                        "assistant",
                        json!({"turn_id":"t","text":"Saved."}),
                    )],
                    &mut view,
                    &theme,
                );
                reducer.reduce(&live(4, "text", json!({"text":"late"})), &mut view, &theme);
            } else {
                reducer.reduce(
                    &live(4, "provider_done", json!({"request_id":"r1","context_n":2})),
                    &mut view,
                    &theme,
                );
            }
            for frame in [
                live(
                    5,
                    "user",
                    json!({"text":"More","accepted_event_n":6,"steer":true}),
                ),
                live(
                    6,
                    "provider_request",
                    json!({"request_id":"r2","context_n":7}),
                ),
                live(7, "text", json!({"text":"draft"})),
                live(
                    8,
                    "provider_request",
                    json!({"request_id":"r3","context_n":10}),
                ),
                live(9, "assistant_committed", json!({"text":"Saved."})),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            assert_eq!(
                view.turns
                    .iter()
                    .map(|t| t.text.as_str())
                    .collect::<Vec<_>>(),
                ["Saved.", "More"]
            );
        }
    }

    #[test]
    fn native_retry_open_tail_excludes_spooled_text_from_a_superseded_request() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let mut old = WireEvent::live("session", 5, "text", json!({"turn_id":"t","text":"old"}));
        old.journal_n = Some(4);
        let mut fresh = WireEvent::live("session", 8, "text", json!({"turn_id":"t","text":"new"}));
        fresh.journal_n = Some(7);
        let replay = json!([
            event(1, "turn_start", json!({"turn_id":"t"})),
            event(
                3,
                "provider_request",
                json!({"turn_id":"t","request_id":"r1"})
            ),
            event(5, "retry", json!({})),
            event(
                6,
                "provider_request",
                json!({"turn_id":"t","request_id":"r2"})
            )
        ]);
        for prefix in [replay, json!([])] {
            let snapshot = json!({"running":true,"replay":prefix,"live_tail":[old, fresh]});
            reducer
                .apply_attach_result(&snapshot, &mut view, &theme)
                .unwrap();
            assert_eq!(view.turns.len(), 1);
            assert_eq!(view.turns[0].text, "new");
        }
    }

    #[test]
    fn native_retry_replaces_open_deltas_around_tools_at_each_disconnect() {
        let theme = Theme::load();
        let live = |n, kind, mut payload: Value| {
            payload["turn_id"] = json!("t");
            WireEvent::live("session", n, kind, payload)
        };
        for (before, answer) in [
            ("Checking… ", "Done."),
            ("Check", "Check"),
            ("", "Done."),
            ("Check", ""),
        ] {
            let mut rows = vec![
                live(1, "turn_start", json!({"context_boundary_n":1})),
                live(2, "user", json!({"text":"test","accepted_event_n":2})),
                live(
                    3,
                    "provider_request",
                    json!({"request_id":"r1","context_n":3}),
                ),
                live(4, "text", json!({"text":"Check"})),
                // A truncated HTTP body need not emit a live error or retry.
                live(
                    5,
                    "provider_request",
                    json!({"request_id":"r2","context_n":6}),
                ),
            ];
            if !before.is_empty() {
                rows.push(live(6, "text", json!({"text":before})));
            }
            rows.extend([
                live(7, "provider_done", json!({"request_id":"r2","context_n":6})),
                live(8, "tool", json!({"tool":"read","call_id":"c"})),
                live(
                    9,
                    "result",
                    json!({"call_id":"c","status":"succeeded","text":"read ok"}),
                ),
                live(
                    10,
                    "provider_request",
                    json!({"request_id":"r3","context_n":14}),
                ),
                live(11, "text", json!({"text":"obsolete"})),
                live(
                    12,
                    "provider_request",
                    json!({"request_id":"r4","context_n":17}),
                ),
            ]);
            if !answer.is_empty() {
                rows.push(live(13, "text", json!({"text":answer})));
            }
            rows.extend([
                live(
                    14,
                    "provider_done",
                    json!({"request_id":"r4","context_n":17}),
                ),
                live(
                    15,
                    "assistant_committed",
                    json!({"text":format!("{before}{answer}")}),
                ),
                live(16, "turn_end", json!({"reason":"done"})),
            ]);
            let snapshot = json!({"running":false,"live_tail":[],"replay":[
                event(1,"turn_start",json!({"turn_id":"t"})),
                event(2,"user",json!({"turn_id":"t","text":"test"})),
                event(3,"provider_request",json!({"turn_id":"t","request_id":"r1"})),
                event(5,"retry",json!({})),
                event(6,"provider_request",json!({"turn_id":"t","request_id":"r2"})),
                event(8,"provider_done",json!({"turn_id":"t","request_id":"r2","context_n":6})),
                event(9,"assistant",json!({"turn_id":"t","request_id":"r2","text":before,"tool_calls":[{"id":"c"}]})),
                event(10,"action",json!({"tool":"read","call_id":"c"})),
                event(12,"tool_result",json!({"call_id":"c","status":"succeeded","text":"read ok"})),
                event(14,"provider_request",json!({"turn_id":"t","request_id":"r3"})),
                event(16,"retry",json!({})),
                event(17,"provider_request",json!({"turn_id":"t","request_id":"r4"})),
                event(19,"provider_done",json!({"turn_id":"t","request_id":"r4","context_n":17})),
                event(20,"assistant",json!({"turn_id":"t","text":answer,"usage":null})),
                event(21,"turn_end",json!({"turn_id":"t","reason":"done"}))
            ]});
            let expected = ["test", before, "read ok", answer]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            for end in 0..=rows.len() {
                let mut view = ViewState::new(80, 24);
                let mut reducer = ProjectionReducer::default();
                for row in &rows[..end] {
                    reducer.reduce(row, &mut view, &theme);
                }
                let check = |view: &ViewState| {
                    let output = view
                        .entries
                        .iter()
                        .map(|e| e.raw_text.as_str())
                        .collect::<Vec<_>>();
                    assert_eq!(
                        output, expected,
                        "disconnect after {end}, before={before:?}, answer={answer:?}"
                    );
                    assert_eq!(view.turns.len(), expected.len() - 1);
                };
                if end == rows.len() {
                    check(&view);
                }
                for _ in 0..2 {
                    reducer
                        .apply_attach_result(&snapshot, &mut view, &theme)
                        .unwrap();
                    check(&view);
                }
            }
        }
    }

    #[test]
    fn native_tool_segments_survive_live_commit_and_replay_at_each_disconnect() {
        let theme = Theme::load();
        for before in ["Checking. ", "Done.", "", "Été 🦔 "] {
            let live = |n, kind, mut payload: Value| {
                payload["turn_id"] = json!("t");
                WireEvent::live("session", n, kind, payload)
            };
            let mut rows = vec![
                live(1, "turn_start", json!({"context_boundary_n":1})),
                live(2, "user", json!({"text":"test","accepted_event_n":2})),
                live(
                    3,
                    "provider_request",
                    json!({"request_id":"r1","context_n":3}),
                ),
            ];
            if !before.is_empty() {
                rows.push(live(4, "text", json!({"text":before})));
            }
            rows.extend([
                live(5, "tool", json!({"tool":"read","call_id":"c"})),
                live(
                    6,
                    "result",
                    json!({"tool":"read","call_id":"c","status":"succeeded","text":"read ok"}),
                ),
                live(
                    7,
                    "provider_request",
                    json!({"request_id":"r2","context_n":10}),
                ),
                live(8, "text", json!({"text":"Do"})),
                live(9, "text", json!({"text":"ne."})),
                live(
                    10,
                    "assistant_committed",
                    json!({"text":format!("{before}Done.")}),
                ),
                live(11, "turn_end", json!({"reason":"done"})),
            ]);
            // Durable actions/results do not carry the live turn ID. Only
            // the batch assistant names its request; the final row omits it.
            let snapshot = json!({"running":false,"live_tail":[],"replay":[
                event(3, "provider_request", json!({"turn_id":"t","request_id":"r1"})),
                event(5, "assistant", json!({"turn_id":"t","request_id":"r1","text":before,
                    "tool_calls":[{"id":"c"}]})),
                event(6, "action", json!({"tool":"read","call_id":"c"})),
                event(8, "tool_result", json!({"tool":"read","call_id":"c","status":"succeeded","text":"read ok"})),
                event(10, "provider_request", json!({"turn_id":"t","request_id":"r2"})),
                event(12, "assistant", json!({"turn_id":"t","text":"Done.","usage":null})),
                event(13, "turn_end", json!({"turn_id":"t","reason":"done"}))
            ]});
            let expected = if before.is_empty() {
                vec!["test", "read ok", "Done."]
            } else {
                vec!["test", before, "read ok", "Done."]
            };
            for end in 2..=rows.len() {
                let mut view = ViewState::new(80, 24);
                let mut reducer = ProjectionReducer::default();
                for frame in &rows[..end] {
                    reducer.reduce(frame, &mut view, &theme);
                }
                let check = |view: &ViewState| {
                    let output = view
                        .entries
                        .iter()
                        .map(|row| row.raw_text.as_str())
                        .collect::<Vec<_>>();
                    assert_eq!(
                        output, expected,
                        "disconnect after {end}, before={before:?}"
                    );
                    let ids = view
                        .entries
                        .iter()
                        .map(|row| &row.id)
                        .collect::<HashSet<_>>();
                    assert_eq!(ids.len(), view.entries.len());
                    assert_eq!(view.turns.last().unwrap().text, "Done.");
                };
                if end == rows.len() {
                    check(&view);
                }
                reducer
                    .apply_attach_result(&snapshot, &mut view, &theme)
                    .unwrap();
                check(&view);
            }
        }
    }

    #[test]
    fn native_tool_segments_keep_equal_parts_across_mixed_attach_and_commit() {
        let theme = Theme::load();
        let mut reducer = ProjectionReducer::default();
        let mut view = ViewState::new(80, 24);
        let mut first = WireEvent::live("session", 6, "text", json!({"turn_id":"t","text":"Same"}));
        first.journal_n = Some(4);
        let mut second =
            WireEvent::live("session", 14, "text", json!({"turn_id":"t","text":"Same"}));
        second.journal_n = Some(10);
        let snapshot = json!({"running":true,"replay":[
            event(1,"turn_start",json!({"turn_id":"t"})),
            event(3,"provider_request",json!({"turn_id":"t","request_id":"r1"})),
            event(5,"assistant",json!({"turn_id":"t","request_id":"r1","text":"Same","tool_calls":[{"id":"c1"}]})),
            event(7,"action",json!({"tool":"read","call_id":"c1"})),
            event(8,"tool_result",json!({"tool":"read","call_id":"c1","status":"succeeded","text":"one"})),
            event(9,"provider_request",json!({"turn_id":"t","request_id":"r2"}))
        ],"live_tail":[first, second]});
        let next = json!({"running":true,"replay":[],"live_tail":snapshot["live_tail"]});
        reducer
            .apply_owned_attach_result(snapshot, &mut view, &theme)
            .unwrap();
        reducer
            .apply_owned_attach_result(next, &mut view, &theme)
            .unwrap();
        assert_eq!(view.turns.len(), 2);
        assert_eq!(view.turns[1].text, "Same");
        for frame in [
            WireEvent::live(
                "session",
                15,
                "tool",
                json!({"turn_id":"t","tool":"read","call_id":"c2"}),
            ),
            WireEvent::live(
                "session",
                16,
                "result",
                json!({"turn_id":"t","tool":"read","call_id":"c2","status":"succeeded","text":"two"}),
            ),
            WireEvent::live(
                "session",
                17,
                "provider_request",
                json!({"turn_id":"t","request_id":"r3","context_n":14}),
            ),
            WireEvent::live("session", 18, "text", json!({"turn_id":"t","text":"Sa"})),
            WireEvent::live(
                "session",
                19,
                "assistant_committed",
                json!({"turn_id":"t","text":"SameSameSame"}),
            ),
        ] {
            reducer.reduce(&frame, &mut view, &theme);
        }
        assert_eq!(
            view.entries
                .iter()
                .map(|e| e.raw_text.as_str())
                .collect::<Vec<_>>(),
            ["Same", "one", "Same", "two", "Same"]
        );
    }

    #[test]
    fn native_tool_segments_without_request_ids_preserve_receipts_during_corrections() {
        let theme = Theme::load();
        let mut reducer = ProjectionReducer::default();
        let mut view = ViewState::new(80, 24);
        let live = |n, kind, mut payload: Value| {
            payload["turn_id"] = json!("t");
            WireEvent::live("session", n, kind, payload)
        };
        for frame in [
            live(1, "turn_start", json!({})),
            live(2, "text", json!({"text":"First"})),
            live(3, "tool", json!({"call_id":"c","tool":"read"})),
            live(
                4,
                "result",
                json!({"call_id":"c","tool":"read","status":"succeeded","text":"read ok"}),
            ),
            live(5, "text", json!({"text":"Again"})),
        ] {
            reducer.reduce(&frame, &mut view, &theme);
        }
        let batch = event(
            6,
            "assistant",
            json!({"turn_id":"t","text":"First!","tool_calls":[{"id":"c"}]}),
        );
        reducer.reduce_replay(&[batch], &mut view, &theme);
        assert_eq!(view.turns[0].text, "First!");
        assert_eq!(view.turns[1].text, "Again");
        for frame in [
            live(6, "tool", json!({"call_id":"d","tool":"exec"})),
            live(
                7,
                "result",
                json!({"call_id":"d","tool":"exec","status":"failed","text":"command failed"}),
            ),
            live(
                8,
                "user",
                json!({"text":"Steer","accepted_event_n":9,"steer":true}),
            ),
            live(9, "text", json!({"text":"draft"})),
            WireEvent::live(
                "session",
                10,
                "assistant_committed",
                json!({"turn_id":"stale","text":"stale"}),
            ),
        ] {
            reducer.reduce(&frame, &mut view, &theme);
        }
        assert_eq!(view.turns.last().unwrap().text, "draft");
        reducer.reduce(
            &live(
                11,
                "assistant_committed",
                json!({"text":"First!AgainFinal"}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.turns
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["First!", "Again", "Steer", "Final"]
        );
        reducer.reduce(
            &live(12, "assistant_committed", json!({"text":"Correction"})),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.entries
                .iter()
                .map(|e| e.raw_text.as_str())
                .collect::<Vec<_>>(),
            ["Correction", "read ok", "command failed", "Steer"]
        );
        assert_eq!(view.entries[2].status.as_deref(), Some("failed"));
        assert_eq!(view.turns.len(), 2);
        assert_eq!(view.turns[0].text, "Correction");
        assert!(view.turns[1].is_user);
    }

    #[test]
    fn native_tool_segments_repeat_identical_journal_rows_without_request_ids() {
        let theme = Theme::load();
        let mut reducer = ProjectionReducer::default();
        let mut view = ViewState::new(80, 24);
        let frames = [
            event(1, "turn_start", json!({"turn_id":"t"})),
            event(2, "assistant", json!({"turn_id":"t","text":"Same"})),
            event(3, "action", json!({"call_id":"c","name":"read"})),
            event(
                4,
                "tool_result",
                json!({"call_id":"c","status":"succeeded","text":"ok"}),
            ),
            event(5, "assistant", json!({"turn_id":"t","text":"Same"})),
            event(6, "turn_end", json!({"turn_id":"t","reason":"done"})),
        ];
        reducer.reduce_replay(&frames, &mut view, &theme);
        reducer.reduce_replay(&frames, &mut view, &theme);
        assert_eq!(
            view.entries
                .iter()
                .map(|e| e.raw_text.as_str())
                .collect::<Vec<_>>(),
            ["Same", "ok", "Same"]
        );
        assert_ne!(view.entries[0].id, view.entries[2].id);
    }

    #[test]
    fn reconnect_after_live_commit_reconciles_journal_metadata_without_an_empty_bubble() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        for (start, turn) in [(1, "first"), (11, "second")] {
            for frame in [
                WireEvent::live("session", start, "turn_start", json!({"turn_id":turn})),
                WireEvent::live(
                    "session",
                    start + 1,
                    "text",
                    json!({"turn_id":turn,"text":"Hi"}),
                ),
                WireEvent::live(
                    "session",
                    start + 2,
                    "assistant_committed",
                    json!({"turn_id":turn,"text":"Hi"}),
                ),
            ] {
                reducer.reduce(&frame, &mut view, &theme);
            }
            // The socket closed before the live terminal. The journal
            // includes finish metadata missing from the committed frame.
            let snapshot = json!({"running":false,"live_tail":[],"replay":[
                event(start + 3, "assistant", json!({"turn_id":turn,"text":"Hi",
                    "usage":null,"finish_metadata":null})),
                event(start + 4, "turn_end", json!({"turn_id":turn,"reason":"done"}))
            ]});
            reducer
                .apply_attach_result(&snapshot, &mut view, &theme)
                .unwrap();
            reducer
                .apply_attach_result(&snapshot, &mut view, &theme)
                .unwrap();
        }
        assert_eq!(
            view.turns
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["Hi", "Hi"]
        );
        assert_eq!(view.entries.len(), 2);
        assert_ne!(view.entries[0].id, view.entries[1].id);
    }

    #[test]
    fn reconnect_after_live_commit_preserves_distinct_response_parts_in_one_turn() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &WireEvent::live("session", 1, "turn_start", json!({"turn_id":"t"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &WireEvent::live(
                "session",
                2,
                "assistant_committed",
                json!({"turn_id":"t","request_id":"r1","text":"old"}),
            ),
            &mut view,
            &theme,
        );
        reducer.apply_owned_attach_result(
            json!({"running":false,"replay":[
                event(4, "assistant", json!({"turn_id":"t","request_id":"r1","text":"updated"})),
                event(6, "assistant", json!({"turn_id":"t","request_id":"r2","text":"updated"})),
                event(7, "turn_end", json!({"turn_id":"t","reason":"done"}))
            ]}),
            &mut view,
            &theme,
        ).unwrap();
        assert_eq!(
            view.turns
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["updated", "updated"]
        );
        assert_ne!(view.entries[0].id, view.entries[1].id);
    }

    #[test]
    fn reconnect_reused_transport_numbers_preserve_new_text_and_open_tail_identity() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let live = |n, kind, payload| WireEvent::live("session", n, kind, payload);
        for event in [
            live(12, "turn_start", json!({"turn_id":"old"})),
            live(19, "phase", json!({"turn_id":"old","phase":"streaming"})),
            live(22, "phase", json!({"turn_id":"old","phase":"finalizing"})),
            live(23, "turn_end", json!({"turn_id":"old","status":"done"})),
        ] {
            reducer.reduce(&event, &mut view, &theme);
        }
        // The restarted daemon seeds from the journal/spool high water,
        // which need not cover every live notification before disconnect.
        reducer
            .apply_owned_attach_result(
                json!({"attach_revision":18,"running":false,"live_tail":[],
                    "replay":[event(17, "turn_end", json!({"turn_id":"old","status":"done"}))]}),
                &mut view,
                &theme,
            )
            .unwrap();
        reducer.reduce(
            &live(18, "turn_start", json!({"turn_id":"new"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &live(19, "phase", json!({"turn_id":"new","phase":"streaming"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.generation, GenerationState::Generating);
        let text = live(22, "text", json!({"turn_id":"new","text":"Part"}));
        reducer.reduce(&text, &mut view, &theme);
        assert_eq!(reducer.assistant_text, "Part");
        let mut tail = text.clone();
        tail.journal_n = Some(21);
        reducer
            .apply_owned_attach_result(
                json!({"attach_revision":22,"running":true,"replay":[],"live_tail":[tail]}),
                &mut view,
                &theme,
            )
            .unwrap();
        reducer.reduce(&text, &mut view, &theme);
        reducer.reduce(
            &live(23, "text", json!({"turn_id":"new","text":" two"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "Part two");
    }

    #[test]
    fn reconnect_reused_transport_numbers_reset_only_after_a_valid_snapshot() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let snapshot = json!({
            "model":"m","attach_revision":20,"queue":[],
            "composer":{"model":"m","model_revision":1,"effects_posture":"machine"},
            "replay":[event(2, "user", json!({"text":"durable"}))],"live_tail":[]
        });
        for _ in 0..3 {
            reducer
                .apply_attach_result(&snapshot, &mut view, &theme)
                .unwrap();
            assert_eq!(view.turns.len(), 1);
            assert_eq!(view.queue_depth, 0);
            assert_eq!(
                view.composer_metadata().unwrap().effects_posture,
                ComposerEffectsPosture::Machine
            );
            let permission =
                WireEvent::live("session", 20, "permissions", json!({"posture":"staged"}));
            let queue =
                WireEvent::live("session", 21, "queue_state", json!({"queue":[{"qid":"q"}]}));
            reducer.reduce(&permission, &mut view, &theme);
            reducer.reduce(&queue, &mut view, &theme);
            assert_eq!(
                view.composer_metadata().unwrap().effects_posture,
                ComposerEffectsPosture::Staged
            );
            assert_eq!(view.queue_depth, 1);
            assert!(reducer
                .apply_attach_result(&json!({"replay":null}), &mut view, &theme)
                .is_err());
            let mut conflicting = queue;
            conflicting.payload["queue"] = json!([]);
            reducer.reduce(&conflicting, &mut view, &theme);
            assert_eq!(view.queue_depth, 1, "same live identity must deduplicate");
            assert_eq!(reducer.connection_deliveries.len(), 2);
            assert_eq!(reducer.seen_revisions.len(), 3);
            assert_eq!(reducer.delivery_positions.len(), 3);
        }
    }

    #[test]
    fn reconnect_replay_and_live_tail_overlap_is_exactly_once_with_gate_snapshot() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let replay = event(7, "assistant_delta", json!({"text":"partial"}));
        let tail = replay.clone();
        reducer.reduce_replay(&[replay], &mut view, &theme);
        reducer
            .restore_snapshot(
                &[json!({
                    "gate_id":"ask-1","session_id":"session","gate_kind":"ask",
                    "description":"choose","options":["one"],"multiple":false
                })],
                &[json!({"qid":"q1","text":"queued"})],
                &mut view,
                &theme,
            )
            .unwrap();
        reducer.reduce_replay(&[tail], &mut view, &theme);
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].text, "partial");
        assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "ask-1");
        assert_eq!(reducer.queue.len(), 1);
    }

    fn gate_snapshot(id: &str) -> Value {
        json!({"gate_id":id,"session_id":"session","gate_kind":"approval",
            "description":format!("approve {id}"),"options":[],"multiple":false})
    }

    #[test]
    fn reconnect_replaces_stale_gate_and_queue_and_empty_snapshot_clears_them() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "pending_gates":[gate_snapshot("old")], "queue":[{"qid":"old-q"}],
                    "running":true,"recovery_required":true,
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        reducer
            .apply_attach_result(
                &json!({
                    "pending_gates":[gate_snapshot("new")], "queue":[{"qid":"new-q"}],
                    "running":true,"recovery_required":false,
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "new");
        assert_eq!(reducer.queue, vec![json!({"qid":"new-q"})]);
        assert!(!reducer.recovery_required);
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "gate:approval:old")
                .unwrap()
                .status
                .as_deref(),
            Some("no longer pending · outcome unknown")
        );
        reducer
            .apply_attach_result(
                &json!({
                    "pending_gates":[],"queue":[],"running":false,
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert!(reducer.pending_gate.is_none());
        assert!(reducer.queue.is_empty());
        assert_eq!(view.queue_depth, 0);
        assert_eq!(view.generation, GenerationState::Idle);
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "gate:approval:new")
                .unwrap()
                .status
                .as_deref(),
            Some("no longer pending · outcome unknown")
        );
    }

    #[test]
    fn gate_completion_preserves_identical_upserts_but_rejects_changed_reuse() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let snapshot = json!({"pending_gates":[gate_snapshot("17")]});
        reducer
            .apply_attach_result(&snapshot, &mut view, &theme)
            .unwrap();
        let gate = reducer.pending_gate.clone().unwrap();
        let generation = reducer.pending_gate_generation();
        reducer.restore_gate(gate.clone(), &mut view, &theme);
        reducer
            .apply_attach_result(&snapshot, &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.pending_gate_generation(), generation);
        assert!(reducer.complete_gate(&gate, generation, "deny", &mut view, &theme));
        assert!(reducer.pending_gate.is_none());
        assert_eq!(view.entries[0].status.as_deref(), Some("deny"));
        assert!(!reducer.complete_gate(&gate, generation, "allow", &mut view, &theme));
        assert_eq!(view.entries[0].status.as_deref(), Some("deny"));

        reducer.restore_gate(gate.clone(), &mut view, &theme);
        let generation = reducer.pending_gate_generation();
        let mut replacement = gate.clone();
        replacement.description = "new gate content".into();
        reducer.restore_gate(replacement.clone(), &mut view, &theme);
        assert!(!reducer.complete_gate(&gate, generation, "allow", &mut view, &theme));
        assert_eq!(reducer.pending_gate.as_ref(), Some(&replacement));
        assert_eq!(view.entries[0].raw_text, "new gate content");
        assert!(view.entries[0]
            .status
            .as_deref()
            .unwrap()
            .starts_with("waiting for"));
    }

    #[test]
    fn gate_snapshot_and_live_replay_upsert_one_gate_row() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let gate = gate_snapshot("ap-1");
        let snapshot = json!({"pending_gates":[gate.clone()],"queue":[]});
        reducer
            .apply_attach_result(&snapshot, &mut view, &theme)
            .unwrap();
        reducer.reduce(
            &event(1, "approve_request", gate.clone()),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &WireEvent::live("session", 10, "approve_request", gate),
            &mut view,
            &theme,
        );
        reducer
            .apply_attach_result(&snapshot, &mut view, &theme)
            .unwrap();
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| entry.id == "gate:approval:ap-1")
                .count(),
            1
        );
        assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "ap-1");
        reducer.reduce(
            &event(
                2,
                "approve_response",
                json!({"gate_id":"ap-1","decision":"deny"}),
            ),
            &mut view,
            &theme,
        );
        reducer
            .apply_attach_result(&json!({"pending_gates":[],"queue":[]}), &mut view, &theme)
            .unwrap();
        assert!(reducer.pending_gate.is_none());
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "gate:approval:ap-1")
                .unwrap()
                .status
                .as_deref(),
            Some("deny")
        );
    }

    #[test]
    fn gate_resolution_updates_the_record_before_clearing_the_pending_gate() {
        // Rank 8 (8b) ordering proof: the resolution ghost reads the
        // PROJECTED record status the frame the modal drops. That is only
        // truthful because `resolve_gate` writes the record BEFORE
        // `set_pending_gate(None)`. If that ordering ever flips, the ghost
        // would read a stale "waiting for" status and silently vanish (or
        // worse, read a local action). Pin the order through `complete_gate`.
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"pending_gates":[gate_snapshot("order-1")],"queue":[]}),
                &mut view,
                &theme,
            )
            .unwrap();
        let gate = reducer.pending_gate.clone().unwrap();
        let generation = reducer.pending_gate_generation();
        // Before: the record still reads waiting, and the gate is pending.
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == gate_entry_id(&gate.kind, &gate.gate_id))
                .and_then(|entry| entry.status.as_deref()),
            Some("waiting for operator · y allow / n deny")
        );
        assert!(reducer.pending_gate.is_some());
        assert!(reducer.complete_gate(&gate, generation, "allow", &mut view, &theme));
        // After: the record carries the daemon's word AND the gate is gone —
        // both visible in the same frame, so the ghost can classify_status
        // the projected record without a race.
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == gate_entry_id(&gate.kind, &gate.gate_id))
                .and_then(|entry| entry.status.as_deref()),
            Some("allow")
        );
        assert!(reducer.pending_gate.is_none());
        // And a refused/asynchronous resolution writes a non-success status
        // the ghost must classify as a warning family, never success.
        reducer.restore_gate(gate.clone(), &mut view, &theme);
        let generation = reducer.pending_gate_generation();
        assert!(reducer.complete_gate(&gate, generation, "timeout", &mut view, &theme));
        assert_eq!(
            crate::tool_grouping::classify_status(
                view.entries
                    .iter()
                    .find(|entry| entry.id == gate_entry_id(&gate.kind, &gate.gate_id))
                    .and_then(|entry| entry.status.as_deref())
            ),
            crate::tool_grouping::Outcome::Timeout
        );
    }

    #[test]
    fn invalid_attach_is_rejected_before_mutation_and_absent_legacy_fields_preserve_state() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"pending_gates":[gate_snapshot("keep")],
            "queue":[{"qid":"keep-q"}]}),
                &mut view,
                &theme,
            )
            .unwrap();
        let before = view.entries.len();
        for invalid in [
            json!({"replay":[event(2, "text", json!({"text":"must not enter transcript"}))],"pending_gates":[{"invalid":true}]}),
            json!({"queue":null}),
            json!({"running":"not-bool"}),
            json!(null),
        ] {
            assert!(reducer
                .apply_attach_result(&invalid, &mut view, &theme)
                .is_err());
            assert_eq!(view.entries.len(), before);
            assert!(view.turns.is_empty());
            assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "keep");
            assert_eq!(reducer.queue, vec![json!({"qid":"keep-q"})]);
        }
        reducer
            .apply_attach_result(&json!({"replay":[]}), &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "keep");
        assert_eq!(view.queue_depth, 1);
    }

    #[test]
    fn tool_result_body_replaces_action_label_and_status_in_place() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "action", json!({"call_id":"ok-1", "tool":"exec"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "tool_result",
                json!({"call_id":"ok-1", "status":"succeeded", "executed":true,
                    "text":"stdout: hello"}),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:ok-1")
            .unwrap();
        assert_eq!(row.raw_text, "stdout: hello");
        assert_eq!(row.status.as_deref(), Some("succeeded"));
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| entry.id == "activity:ok-1")
                .count(),
            1
        );
    }

    #[test]
    fn typed_exec_receipts_distinguish_timeouts_preflight_and_denials() {
        use unicode_width::UnicodeWidthStr;

        let theme = Theme::load();
        for (tool, status, executed, cause, expected) in [
            ("exec", "aborted", true, "timeout", "timeout"),
            ("exec", "uncertain", true, "timeout", "timeout (uncertain)"),
            ("exec", "uncertain", true, "uncertain", "uncertain"),
            ("exec", "rejected", false, "cancelled", "cancelled"),
            ("exec", "rejected", false, "environment", "not executed"),
            ("exec", "rejected", false, "constraint", "rejected"),
            ("exec", "denied", false, "timeout", "denied"),
            ("exec", "failed", true, "environment", "failed"),
            ("read", "rejected", false, "environment", "rejected"),
        ] {
            let action = json!({"call_id":"c","tool":tool,"arguments":{"cmd":"sample"}});
            let result = json!({"call_id":"c","tool":tool,"status":status,"executed":executed,
                "error_kind":cause,"text":"typed receipt"});
            for live in [true, false] {
                let mut view = ViewState::new(20, 24);
                let mut reducer = ProjectionReducer::default();
                if live {
                    for frame in [
                        WireEvent::live("session", 1, "tool", action.clone()),
                        WireEvent::live("session", 2, "result", result.clone()),
                    ] {
                        reducer.reduce(&frame, &mut view, &theme);
                    }
                } else {
                    reducer.reduce_replay(
                        &[
                            event(1, "action", action.clone()),
                            event(2, "tool_result", result.clone()),
                        ],
                        &mut view,
                        &theme,
                    );
                }
                assert_eq!(view.entries.len(), 1);
                let row = &view.entries[0];
                assert_eq!(row.status.as_deref(), Some(expected));
                assert_eq!(row.raw_text, "typed receipt");
                if cause == "timeout" && executed {
                    assert_eq!(classify_status(row.status.as_deref()), Outcome::Timeout);
                    let rendered = rendered_text(&view);
                    let available = 20 - 2 * crate::state::LEDGER_GUTTER;
                    assert!(rendered.lines().all(|line| line.width() <= available));
                    let text = rendered.split_whitespace().collect::<Vec<_>>().join(" ");
                    assert!(text.contains("verify the effect before retrying"), "{text}");
                    assert_eq!(text.contains("outcome unknown"), status == "uncertain");
                }
            }
        }
    }

    #[test]
    fn failed_uncertain_and_not_executed_receipts_remain_distinct_and_visible() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        for (n, call_id, status, executed, text) in [
            (1, "failed-1", "failed", Some(true), "permission denied"),
            (
                3,
                "uncertain-1",
                "uncertain",
                Some(true),
                "effect may have landed",
            ),
            (
                5,
                "skipped-1",
                "succeeded",
                Some(false),
                "cancelled before dispatch",
            ),
        ] {
            reducer.reduce(
                &event(n, "action", json!({"call_id":call_id, "tool":"exec"})),
                &mut view,
                &theme,
            );
            reducer.reduce(
                &event(
                    n + 1,
                    "tool_result",
                    json!({"call_id":call_id, "status":status,
                    "executed":executed, "text":text}),
                ),
                &mut view,
                &theme,
            );
        }
        for (call_id, text, status) in [
            ("failed-1", "permission denied", "failed"),
            ("uncertain-1", "effect may have landed", "uncertain"),
            ("skipped-1", "cancelled before dispatch", "not executed"),
        ] {
            let row = view
                .entries
                .iter()
                .find(|entry| entry.id == format!("activity:{call_id}"))
                .unwrap();
            assert_eq!(row.raw_text, text);
            assert_eq!(row.status.as_deref(), Some(status));
        }
    }

    /// Spec 6.2: a refusal keeps the daemon's word — the executed:false
    /// rewrite never touches a refused status, and a later neutral frame for
    /// the same call in the same turn cannot clobber the denial.
    #[test]
    fn denied_status_survives_the_rewrite_and_later_neutral_frames() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "action",
                json!({"call_id":"deny-1", "tool":"write",
            "arguments":{"path":"out.txt"}}),
            ),
            &mut view,
            &theme,
        );
        // A refusal with executed:false: the daemon word survives the
        // success-like rewrite untouched.
        reducer.reduce(
            &event(
                2,
                "tool_result",
                json!({"call_id":"deny-1", "status":"denied",
            "executed":false, "text":"blocked by policy"}),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:deny-1")
            .unwrap();
        assert_eq!(row.status.as_deref(), Some("denied"));
        // A later success-shaped receipt and a neutral executed:false frame
        // for the same call both pass through: the refused word sticks for
        // the turn.
        for (n, status, executed) in [(3, "succeeded", Some(true)), (4, "succeeded", Some(false))] {
            reducer.reduce(
                &event(
                    n,
                    "tool_result",
                    json!({"call_id":"deny-1", "status":status,
                "executed":executed, "text":"late frame"}),
                ),
                &mut view,
                &theme,
            );
            let row = view
                .entries
                .iter()
                .find(|entry| entry.id == "activity:deny-1")
                .unwrap();
            assert_eq!(
                row.status.as_deref(),
                Some("denied"),
                "neutral frame {n} clobbered the denial"
            );
        }
        // The refusal memory is per-turn: the next turn_start resets it.
        reducer.reduce(
            &WireEvent::live("session", 5, "turn_start", json!({"turn_id":"turn-2"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                6,
                "action",
                json!({"call_id":"deny-1", "tool":"write",
            "arguments":{"path":"out.txt"}}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                7,
                "tool_result",
                json!({"call_id":"deny-1", "status":"succeeded",
            "executed":false, "text":"fresh turn"}),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:deny-1")
            .unwrap();
        assert_eq!(
            row.status.as_deref(),
            Some("not executed"),
            "refusal memory must not leak across turns"
        );
    }

    /// §6.2: rows still running at turn_end are swept to `interrupted
    /// before receipt` instead of running forever; resolved calls and the
    /// next turn are untouched.
    #[test]
    fn turn_end_sweeps_still_running_calls_to_interrupted_before_receipt() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "action",
                json!({"call_id":"slow-1", "tool":"exec",
            "arguments":{"path":"deploy"}}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "action",
                json!({"call_id":"done-2", "tool":"read",
            "arguments":{"path":"a.rs"}}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                3,
                "tool_result",
                json!({"call_id":"done-2", "status":"succeeded",
            "executed":true, "text":"contents"}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(4, "turn_end", json!({"reason":"done", "status":"done"})),
            &mut view,
            &theme,
        );
        let swept = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:slow-1")
            .unwrap();
        assert_eq!(swept.status.as_deref(), Some("interrupted before receipt"));
        assert_eq!(
            crate::tool_grouping::classify_status(swept.status.as_deref()),
            crate::tool_grouping::Outcome::Stopped,
            "the swept call must leave the running family"
        );
        let resolved = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:done-2")
            .unwrap();
        assert_eq!(resolved.status.as_deref(), Some("succeeded"));
        // A replayed turn_end is idempotent: the sweep never touches the
        // settled rows.
        let entries_before = view.entries.len();
        reducer.reduce(
            &event(5, "turn_end", json!({"reason":"done", "status":"done"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries.len(), entries_before);
        let swept = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:slow-1")
            .unwrap();
        assert_eq!(swept.status.as_deref(), Some("interrupted before receipt"));
    }

    #[test]
    fn empty_result_preserves_action_and_unmatched_result_is_explicit() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "action",
                json!({"call_id":"empty-1", "tool":"read",
                "arguments":{"path":"a.txt"}}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "tool_result",
                json!({"call_id":"empty-1", "status":"succeeded",
                "executed":true, "text":""}),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:empty-1")
            .unwrap();
        assert_eq!(row.raw_text, "read a.txt");
        assert_eq!(row.status.as_deref(), Some("succeeded"));

        reducer.reduce(
            &event(
                3,
                "tool_result",
                json!({"call_id":"missing-1", "status":"failed",
                "executed":true, "text":"late failure"}),
            ),
            &mut view,
            &theme,
        );
        let unmatched = view
            .entries
            .iter()
            .find(|entry| entry.id.starts_with("unpaired-result:"))
            .unwrap();
        assert!(unmatched.raw_text.contains("missing-1"));
        assert!(unmatched.raw_text.contains("late failure"));
        assert_eq!(unmatched.status.as_deref(), Some("outcome unknown"));
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("unpaired tool result")));
    }

    #[test]
    fn replay_and_live_tool_result_duplicate_does_not_add_a_second_row() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let action = event(
            1,
            "action",
            json!({"turn_id":"t1", "call_id":"dup-1", "tool":"read"}),
        );
        let result = json!({"turn_id":"t1", "call_id":"dup-1", "status":"succeeded",
            "executed":true, "text":"contents", "receipt_id":"ev:42"});
        reducer.reduce(&action, &mut view, &theme);
        reducer.reduce(&event(2, "tool_result", result.clone()), &mut view, &theme);
        reducer.reduce(
            &WireEvent::live("session", 2, "tool_result", result),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| entry.id == "activity:dup-1")
                .count(),
            1
        );
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "activity:dup-1")
                .unwrap()
                .raw_text,
            "contents"
        );
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "activity:dup-1")
                .and_then(|entry| entry.receipt_id.as_deref()),
            Some("ev:42")
        );
    }

    #[test]
    fn native_result_without_receipt_is_not_dropped_or_left_running() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(&event(1, "tool", json!({"call_id":"optional-receipt", "tool":"read", "arguments":{"path":"file.rs"}})), &mut view, &theme);
        // Exact native event_to_wire result shape includes null Option fields.
        let result = event(
            2,
            "result",
            json!({
                "call_id":"optional-receipt", "tool":"read", "status":"failed",
                "executed":false, "text":"Read was refused before dispatch",
                "receipt_id":null, "error_kind":"denied", "meta":{}
            }),
        );
        reducer.reduce(&result, &mut view, &theme);
        let row = view
            .entries
            .iter()
            .find(|e| e.id == "activity:optional-receipt")
            .unwrap();
        assert_eq!(row.raw_text, "Read was refused before dispatch");
        assert_eq!(row.status.as_deref(), Some("not executed"));
        assert_eq!(row.receipt_id, None);
        assert!(reducer
            .diagnostics
            .iter()
            .all(|line| !line.contains("receipt_id ignored")));
        reducer.reduce(&result, &mut view, &theme);
        assert_eq!(view.entries.len(), 1);
    }

    #[test]
    fn null_receipt_preserves_a_known_receipt_while_updating_the_result() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "tool", json!({"call_id":"known-receipt", "tool":"read"})),
            &mut view,
            &theme,
        );
        reducer.reduce(&event(2, "result", json!({"call_id":"known-receipt", "text":"first", "status":"succeeded", "receipt_id":"receipt-1"})), &mut view, &theme);
        let followup = event(
            3,
            "result",
            json!({"call_id":"known-receipt", "text":"corrected output", "status":"succeeded", "receipt_id":null}),
        );
        reducer.reduce(&followup, &mut view, &theme);
        let row = view
            .entries
            .iter()
            .find(|e| e.id == "activity:known-receipt")
            .unwrap();
        assert_eq!(row.raw_text, "corrected output");
        assert_eq!(row.status.as_deref(), Some("succeeded"));
        assert_eq!(row.receipt_id.as_deref(), Some("receipt-1"));
        assert!(reducer.diagnostics.is_empty());
    }

    #[test]
    fn absent_receipt_id_preserves_legacy_projection_and_malformed_is_atomic() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "tool", json!({"call_id":"legacy-1", "tool":"read"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "result",
                json!({
                    "call_id":"legacy-1", "status":"succeeded", "text":"ok"
                }),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:legacy-1")
            .unwrap();
        assert_eq!(row.receipt_id, None);
        assert_eq!(row.raw_text, "ok");
        assert_eq!(row.status.as_deref(), Some("succeeded"));

        reducer.reduce(
            &event(
                3,
                "result",
                json!({
                    "call_id":"legacy-1", "status":"failed", "text":"bad", "receipt_id": 7
                }),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:legacy-1")
            .unwrap();
        assert_eq!(row.raw_text, "ok");
        assert_eq!(row.status.as_deref(), Some("succeeded"));
        assert_eq!(row.receipt_id, None);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|message| message.contains("receipt_id")));
    }

    #[test]
    fn receipt_id_is_sanitized_and_bounded_in_activity_body() {
        let theme = Theme::load();
        let mut view = ViewState::new(240, 24);
        let mut reducer = ProjectionReducer::default();
        let receipt = format!("rc\u{0000}{}", "x".repeat(RECEIPT_ID_MAX + 20));
        reducer.reduce(
            &event(1, "tool", json!({"call_id":"bounded-1", "tool":"read"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "result",
                json!({
                    "call_id":"bounded-1", "status":"succeeded", "text":"ok", "receipt_id": receipt
                }),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:bounded-1")
            .unwrap();
        let receipt_id = row.receipt_id.as_ref().unwrap();
        assert_eq!(receipt_id.chars().count(), RECEIPT_ID_MAX);
        assert!(receipt_id.starts_with("rc\u{fffd}"));
        let rendered = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.text.as_str()))
            .collect::<String>();
        assert!(rendered.contains("receipt rc\u{fffd}"));
        assert!(!rendered.contains(&"x".repeat(RECEIPT_ID_MAX + 1)));
    }

    #[test]
    fn unified_diff_counts_retained_lines_and_replay_does_not_accumulate() {
        let theme = Theme::load();
        let mut view = ViewState::new(100, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "tool", json!({"call_id":"diff-1", "tool":"edit"})),
            &mut view,
            &theme,
        );
        let diff = "--- old\n+++ new\n@@ -1,2 +1,3 @@\n-old\n+new\n+extra\n unchanged";
        let payload = json!({"call_id":"diff-1", "status":"succeeded", "text":"edited",
            "diff":diff, "meta":{"diff":"+not selected"}});
        reducer.reduce(&event(2, "result", payload.clone()), &mut view, &theme);
        reducer.reduce(
            &WireEvent::live("session", 2, "result", payload),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries.len(), 1);
        let row = &view.entries[0];
        assert_eq!(row.diff.as_deref(), Some(diff));
        assert_eq!((row.diff_additions, row.diff_deletions), (Some(2), Some(1)));
        assert!(rendered_text(&view).contains("+2 -1"));
    }

    #[test]
    fn corrected_diff_replaces_counts_and_absent_or_malformed_preserves_projection() {
        let theme = Theme::load();
        let mut view = ViewState::new(100, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "tool", json!({"call_id":"diff-2", "tool":"edit"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "result",
                json!({"call_id":"diff-2", "diff":"+one\n+two\n-old"}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                3,
                "result",
                json!({"call_id":"diff-2", "meta":{"diff":"-corrected"}}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(4, "result", json!({"call_id":"diff-2", "text":"legacy"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                5,
                "result",
                json!({"call_id":"diff-2", "text":"invalid", "diff":42}),
            ),
            &mut view,
            &theme,
        );
        let row = &view.entries[0];
        assert_eq!(row.raw_text, "legacy");
        assert_eq!(row.diff.as_deref(), Some("-corrected"));
        assert_eq!((row.diff_additions, row.diff_deletions), (Some(0), Some(1)));
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("diff ignored")));
        reducer.reduce(
            &event(5, "result", json!({"call_id":"diff-2", "diff":""})),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries[0].diff.as_deref(), Some(""));
        assert_eq!(
            (
                view.entries[0].diff_additions,
                view.entries[0].diff_deletions
            ),
            (Some(0), Some(0))
        );
    }

    #[test]
    fn diff_counts_use_only_bounded_sanitized_lines_without_header_counts() {
        let theme = Theme::load();
        let mut view = ViewState::new(100, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "tool", json!({"call_id":"diff-3", "tool":"edit"})),
            &mut view,
            &theme,
        );
        let prefix = "--- old\n+++ new\n@@ -9 +9 @@\n+added\u{001b}\n-removed\t\r\n context\n";
        let source = format!("{prefix}{}\n+omitted\n-omitted", "x".repeat(DIFF_TEXT_MAX));
        reducer.reduce(
            &event(2, "result", json!({"call_id":"diff-3", "diff":source})),
            &mut view,
            &theme,
        );
        let row = &view.entries[0];
        let retained = row.diff.as_ref().unwrap();
        assert_eq!(retained.chars().count(), DIFF_TEXT_MAX);
        assert!(retained.contains("+added\u{fffd}\n-removed\u{fffd}\u{fffd}\n"));
        assert!(retained.chars().all(|ch| !ch.is_control() || ch == '\n'));
        assert!(!retained.contains("omitted"));
        assert_eq!((row.diff_additions, row.diff_deletions), (Some(1), Some(1)));
        assert!(rendered_text(&view).contains("+1 -1"));

        reducer.reduce(
            &event(
                3,
                "result",
                json!({"call_id":"diff-3", "diff":"--- old\n+++ new\n@@ -1 +1 @@\n context"}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            (
                view.entries[0].diff_additions,
                view.entries[0].diff_deletions
            ),
            (Some(0), Some(0))
        );
    }

    #[test]
    fn canonical_tool_and_result_events_render_like_legacy_receipts() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "tool",
                json!({"call_id": "c1", "tool": "read", "arguments": {"path": "a.txt"}}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "result",
                json!({"call_id": "c1", "tool": "read", "status": "succeeded", "text": "ok"}),
            ),
            &mut view,
            &theme,
        );
        assert!(view.entries.iter().any(|entry| entry.id == "activity:c1"));
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "activity:c1")
                .and_then(|entry| entry.status.as_deref()),
            Some("succeeded")
        );
    }

    #[test]
    fn python_approval_preserves_description_full_diff_and_unknown_fields() {
        let theme = Theme::load();
        let mut view = ViewState::new(100, 24);
        let mut reducer = ProjectionReducer::default();
        let description = format!("  Run: {} command_tail  ", "long_argument ".repeat(80));
        let diff = "--- old\n+++ new\n@@ -1 +1 @@\n-old value\n+new value\n preview_tail  ";
        let wire: WireEvent = serde_json::from_value(json!({
            "event":"approve_request", "session":"session", "event_n":1,
            "id":17, "desc":description, "diff":diff,
            "future_gate_metadata":{"source":["python", 42]},
        }))
        .unwrap();
        let source = serde_json::to_value(&wire).unwrap();

        reducer.reduce(&wire, &mut view, &theme);

        let gate = reducer.pending_gate.as_ref().unwrap();
        assert_eq!(gate.gate_id, "17");
        assert_eq!(gate.kind, GateKind::Approval);
        assert_eq!(gate.description, description);
        assert_eq!(gate.preview.as_deref(), Some(diff));
        let entry = view
            .entries
            .iter()
            .find(|entry| entry.id == "gate:approval:17")
            .unwrap();
        assert_eq!(entry.raw_text, format!("{description}\n\n{diff}"));
        let displayed = rendered_text(&view);
        assert!(displayed.contains("command_tail"));
        assert!(displayed.contains("preview_tail"));
        assert_eq!(
            wire.payload["future_gate_metadata"],
            json!({"source":["python", 42]})
        );
        assert_eq!(serde_json::to_value(&wire).unwrap(), source);
    }

    #[test]
    fn python_ask_preserves_question_and_displays_numbered_options() {
        let theme = Theme::load();
        let mut view = ViewState::new(100, 24);
        let mut reducer = ProjectionReducer::default();
        let question = "  Which plan?\nKeep every choice visible.  ";
        let options = vec!["Keep all files", "Replace config.toml"];
        let wire: WireEvent = serde_json::from_value(json!({
            "event":"ask_request", "session":"session", "event_n":1,
            "id":17, "question":question, "options":options, "multiple":true,
            "future_answer_policy":{"version":3},
        }))
        .unwrap();
        let source = serde_json::to_value(&wire).unwrap();

        reducer.reduce(&wire, &mut view, &theme);

        let gate = reducer.pending_gate.as_ref().unwrap();
        assert_eq!(gate.gate_id, "17");
        assert_eq!(gate.kind, GateKind::Ask);
        assert_eq!(gate.description, question);
        assert_eq!(gate.options, options);
        assert!(gate.multiple);
        let entry = view
            .entries
            .iter()
            .find(|entry| entry.id == "gate:ask:17")
            .unwrap();
        assert_eq!(
            entry.raw_text,
            format!("{question}\n\n1. Keep all files\n2. Replace config.toml")
        );
        let displayed = rendered_text(&view);
        assert!(displayed.contains("Which plan?"));
        assert!(displayed.contains("1. Keep all files"));
        assert!(displayed.contains("2. Replace config.toml"));
        assert_eq!(wire.payload["future_answer_policy"], json!({"version":3}));
        assert_eq!(serde_json::to_value(&wire).unwrap(), source);
    }

    fn rendered_text(view: &ViewState) -> String {
        view.wrapped_lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn canonical_gate_text_takes_precedence_without_trimming_or_alias_concatenation() {
        let theme = Theme::load();
        for kind in ["approve_request", "ask_request"] {
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            reducer.reduce(
                &event(
                    1,
                    kind,
                    json!({
                        "id":1, "description":"  canonical description\n  ",
                        "question":"python question", "desc":"python description",
                        "preview":"  canonical preview\n  ", "diff":"python diff",
                    }),
                ),
                &mut view,
                &theme,
            );
            let gate = reducer.pending_gate.as_ref().unwrap();
            assert_eq!(gate.description, "  canonical description\n  ");
            assert_eq!(gate.preview.as_deref(), Some("  canonical preview\n  "));
            assert_eq!(
                view.entries[0].raw_text,
                "  canonical description\n  \n\n  canonical preview\n  "
            );
            reducer.reduce(
                &event(
                    2,
                    kind,
                    json!({
                        "id":1, "description":"", "question":"not empty", "desc":"not empty",
                        "preview":"", "diff":"not empty",
                    }),
                ),
                &mut view,
                &theme,
            );
            let gate = reducer.pending_gate.as_ref().unwrap();
            assert_eq!(gate.description, "");
            assert_eq!(gate.preview.as_deref(), Some(""));
        }
    }

    #[test]
    fn numeric_gate_ids_are_scoped_by_kind_for_rows_and_responses() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "approve_request",
                json!({"id":7, "desc":"approve change"}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "ask_request",
                json!({"id":7, "question":"choose plan", "options":["keep"]}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries.len(), 2);
        assert_eq!(view.entries[0].id, "gate:approval:7");
        assert_eq!(view.entries[0].raw_text, "approve change");
        assert_eq!(view.entries[1].id, "gate:ask:7");
        assert_eq!(view.entries[1].raw_text, "choose plan\n\n1. keep");

        reducer.reduce(
            &event(3, "approve_response", json!({"id":7, "decision":"deny"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries[0].status.as_deref(), Some("deny"));
        assert!(view.entries[1]
            .status
            .as_deref()
            .unwrap()
            .starts_with("waiting for"));
        assert_eq!(reducer.pending_gate.as_ref().unwrap().kind, GateKind::Ask);
        reducer.reduce(
            &event(4, "ask_response", json!({"id":7})),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries[0].status.as_deref(), Some("deny"));
        assert_eq!(view.entries[1].status.as_deref(), Some("answered"));
        assert!(reducer.pending_gate.is_none());

        reducer.reduce(
            &event(
                5,
                "approve_request",
                json!({"id":7, "desc":"approve again"}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(6, "ask_response", json!({"id":7})),
            &mut view,
            &theme,
        );
        assert_eq!(
            reducer.pending_gate.as_ref().unwrap().kind,
            GateKind::Approval
        );
        assert!(view.entries[0]
            .status
            .as_deref()
            .unwrap()
            .starts_with("waiting for"));
    }

    #[test]
    fn reconnect_reconciles_same_id_gates_by_kind_and_keeps_full_text() {
        let theme = Theme::load();
        let mut view = ViewState::new(100, 24);
        let mut reducer = ProjectionReducer::default();
        let approval = gate_snapshot("7");
        let ask = json!({"gate_id":"7", "session_id":"session", "gate_kind":"ask",
            "description":"choose", "preview":"full preview\n tail  ",
            "options":["  keep  ", "replace"], "multiple":false});
        reducer
            .apply_attach_result(
                &json!({"pending_gates":[approval, ask.clone()]}),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(view.entries.len(), 2);
        let ask_text = "choose\n\nfull preview\n tail  \n\n1.   keep  \n2. replace";
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "gate:ask:7")
                .unwrap()
                .raw_text,
            ask_text
        );

        reducer
            .apply_attach_result(&json!({"pending_gates":[ask]}), &mut view, &theme)
            .unwrap();
        let approval_entry = view
            .entries
            .iter()
            .find(|entry| entry.id == "gate:approval:7")
            .unwrap();
        assert_eq!(
            approval_entry.status.as_deref(),
            Some("no longer pending · outcome unknown")
        );
        let ask_entry = view
            .entries
            .iter()
            .find(|entry| entry.id == "gate:ask:7")
            .unwrap();
        assert_eq!(ask_entry.raw_text, ask_text);
        assert!(ask_entry
            .status
            .as_deref()
            .unwrap()
            .starts_with("waiting for"));
        let gate = reducer.pending_gate.as_ref().unwrap();
        assert_eq!(gate.kind, GateKind::Ask);
        assert_eq!(gate.preview.as_deref(), Some("full preview\n tail  "));
        assert_eq!(gate.options, ["  keep  ", "replace"]);
    }

    #[test]
    fn gate_correction_updates_the_existing_row_without_hiding_same_id_duplicates() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "approve_request",
                json!({"gate_id":"ap-1","description":"old"}),
            ),
            &mut view,
            &theme,
        );
        let duplicate = WireEvent::live(
            "session",
            99,
            "approve_request",
            json!({"gate_id":"ap-1","description":"old","replayed":true}),
        );
        reducer.reduce(&duplicate, &mut view, &theme);
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| entry.id == "gate:approval:ap-1")
                .count(),
            1
        );
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "gate:approval:ap-1")
                .unwrap()
                .raw_text,
            "old"
        );

        reducer.reduce(
            &WireEvent::live(
                "session",
                100,
                "approve_request",
                json!({"gate_id":"ap-1","description":"corrected"}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.entries
                .iter()
                .filter(|entry| entry.id == "gate:approval:ap-1")
                .count(),
            1
        );
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.id == "gate:approval:ap-1")
                .unwrap()
                .raw_text,
            "corrected"
        );
        assert_eq!(
            reducer.pending_gate.as_ref().unwrap().description,
            "corrected"
        );
    }

    #[test]
    fn assistant_batches_in_one_turn_are_not_collapsed_by_turn_identity() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_start", json!({"turn_id":"turn-1"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "assistant",
                json!({"turn_id":"turn-1","request_id":"r1","text":"first batch"}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                3,
                "assistant",
                json!({"turn_id":"turn-1","request_id":"r2","text":"second batch"}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &WireEvent::live(
                "session",
                4,
                "assistant_committed",
                json!({"turn_id":"turn-1","request_id":"r1","text":"first batch","replayed":true}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.turns.len(), 2);
        assert_eq!(view.turns[0].text, "first batch");
        assert_eq!(view.turns[1].text, "second batch");
    }

    #[test]
    fn attach_metadata_projects_python_top_level_fields() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "model": "python-model",
                    "owner": {"session": "parent-1", "handle": "sub_1"},
                    "view_only": true,
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(reducer.model.as_deref(), Some("python-model"));
        assert_eq!(
            reducer.owner,
            Some(json!({"session":"parent-1","handle":"sub_1"}))
        );
        assert_eq!(reducer.view_only, Some(true));
        assert_eq!(view.model.as_deref(), Some("python-model"));
        assert_eq!(view.owner.as_deref(), Some("parent-1/sub_1"));
        assert_eq!(view.view_only, Some(true));
    }

    #[test]
    fn attach_metadata_projects_nested_rust_session_fields() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "session": {
                        "session_id": "s1",
                        "model": "rust-model",
                        "owner": null,
                        "view_only": false,
                    },
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(reducer.model.as_deref(), Some("rust-model"));
        assert_eq!(reducer.owner, Some(Value::Null));
        assert_eq!(reducer.view_only, Some(false));
        assert_eq!(view.model.as_deref(), Some("rust-model"));
        assert_eq!(view.owner, None);
        assert_eq!(view.view_only, Some(false));
    }

    #[test]
    fn absent_attach_metadata_preserves_known_projection() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"model":"known","owner":"operator","view_only":true}),
                &mut view,
                &theme,
            )
            .unwrap();
        reducer
            .apply_attach_result(&json!({"queue": []}), &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.model.as_deref(), Some("known"));
        assert_eq!(reducer.owner, Some(json!("operator")));
        assert_eq!(reducer.view_only, Some(true));
        assert_eq!(view.model.as_deref(), Some("known"));
        assert_eq!(view.owner.as_deref(), Some("operator"));
        assert_eq!(view.view_only, Some(true));
    }

    #[test]
    fn malformed_attach_metadata_is_rejected_before_projection_mutation() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"model":"known","owner":"operator","view_only":false}),
                &mut view,
                &theme,
            )
            .unwrap();
        let before_entries = view.entries.len();
        for invalid in [
            json!({"model": 42, "replay": [event(2, "text", json!({"text":"no"}))]}),
            json!({"owner": ["not-an-owner"], "queue": [{"qid":"no"}]}),
            json!({"view_only": "yes", "pending_gates": []}),
            json!({"session": "not-an-object", "model": "new"}),
        ] {
            assert!(reducer
                .apply_attach_result(&invalid, &mut view, &theme)
                .is_err());
            assert_eq!(view.entries.len(), before_entries);
            assert_eq!(reducer.model.as_deref(), Some("known"));
            assert_eq!(reducer.owner, Some(json!("operator")));
            assert_eq!(reducer.view_only, Some(false));
            assert_eq!(reducer.queue, Vec::<Value>::new());
        }
    }

    #[test]
    fn context_usage_does_not_turn_legacy_or_picker_usage_into_a_percentage() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        view.model_picker = Some(crate::models::ModelPicker::loading(None));
        let ack = kepik_types::RpcResponse::ok(
            &kepik_types::RpcRequest::new("catalog", "models", json!({})),
            json!({"source":"provider","models":[{"id":"new","context_length":1000}]}),
        );
        assert_eq!(
            crate::input::acknowledge_pending_models_request(
                &mut Some(json!("catalog")),
                &mut view,
                &ack
            ),
            crate::input::ModelsAck::Updated,
        );
        reducer
            .apply_attach_result(
                &json!({"model":"new","usage":{"in":800,"out":20,"requests":4}}),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(view.usage_in, Some(800));
        assert_eq!(view.ctx_percent_label(), "–");
        reducer.reduce(
            &event(
                1,
                "usage",
                json!({"prompt_tokens":40,"completion_tokens":2}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.usage_in, Some(40));
        assert_eq!(view.ctx_percent_label(), "–");
    }

    #[test]
    fn context_usage_only_projects_the_current_request_in_live_and_replay() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.session_id = Some("session".into());
        let mut reducer = ProjectionReducer::default();
        let start = event(1, "turn_start", json!({"turn_id":"t1","model":"m"}));
        let request = event(
            3,
            "provider_request",
            json!({"turn_id":"t1","request_id":"r1","model":"m","context_n":3}),
        );
        let done = event(
            6,
            "provider_done",
            json!({
                "turn_id":"t1","request_id":"r1","model":"m","context_n":3,"context_window":200,
                "context_usage":{"input_tokens":7,"cache_read_input_tokens":80,"cache_creation_input_tokens":13,"output_tokens":300},
            }),
        );
        reducer
            .apply_attach_result(
                &json!({"model":"m","replay":[start,request,done]}),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(view.ctx_percent_label(), "50%");
        assert_eq!(
            view.usage_in, None,
            "reported context is not aggregate usage"
        );
        let mut live = WireEvent::live(
            "session",
            90,
            "provider_request",
            json!({
                "turn_id":"t1","request_id":"r2","model":"m","context_n":9,
            }),
        );
        reducer.reduce(&live, &mut view, &theme);
        assert_eq!(
            view.ctx_percent_label(),
            "–",
            "a new request has no observation yet"
        );
        let stale = WireEvent::live(
            "session",
            91,
            "provider_done",
            json!({
                "turn_id":"t1","request_id":"r1","model":"m","context_n":6,"context_window":200,
                "context_usage":{"input_tokens":100},
            }),
        );
        reducer.reduce(&stale, &mut view, &theme);
        live.session_id = "other".into();
        reducer.reduce(&live, &mut view, &theme);
        assert_eq!(view.ctx_percent_label(), "–");
        let current = event(
            12,
            "provider_done",
            json!({
                "turn_id":"t1","request_id":"r2","model":"m","context_n":9,"context_usage":{"input_tokens":0},
            }),
        );
        reducer.reduce(&current, &mut view, &theme);
        assert_eq!(
            view.ctx_percent_label(),
            "?",
            "reported zero isn't missing; the window is"
        );
        reducer.reduce(
            &event(14, "turn_start", json!({"turn_id":"t2","model":"m"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(15, "provider_done", stale.payload),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.ctx_percent_label(),
            "–",
            "late completion from another turn"
        );
    }

    #[test]
    fn context_usage_rejects_malformed_or_mismatched_facts_and_uses_exact_math() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        for event in [
            event(0, "meta", json!({"model":"m"})),
            event(1, "turn_start", json!({"turn_id":"t1"})),
            event(
                2,
                "provider_request",
                json!({"turn_id":"t1","request_id":"r1","model":"m","context_n":2}),
            ),
        ] {
            reducer.reduce(&event, &mut view, &theme);
        }
        for payload in [
            json!({"model":"other","context_window":1,"context_usage":{"input_tokens":1}}),
            json!({"model":"m","context_window":0,"context_usage":{"input_tokens":1}}),
            json!({"model":"m","context_window":1,"context_usage":{"input_tokens":1,"cache_read_input_tokens":-1}}),
        ] {
            let mut payload = payload;
            payload["turn_id"] = json!("t1");
            payload["request_id"] = json!("r1");
            payload["context_n"] = json!(2);
            reducer.reduce(&event(3, "provider_done", payload), &mut view, &theme);
            assert_eq!(view.ctx_percent_label(), "–");
        }
        reducer.reduce(&event(3,"provider_done",json!({
            "turn_id":"t1","request_id":"r1","model":"m","context_n":2,"context_window":1,
            "context_usage":{"input_tokens":u64::MAX,"cache_read_input_tokens":u64::MAX,"cache_creation_input_tokens":u64::MAX},
        })),&mut view,&theme);
        assert_eq!(
            view.ctx_percent_label(),
            format!("{}%", u128::from(u64::MAX) * 300)
        );
        reducer.reduce(
            &event(4, "meta", json!({"model":"other"})),
            &mut view,
            &theme,
        );
        reducer.reduce(&event(5, "meta", json!({"model":"m"})), &mut view, &theme);
        assert_eq!(
            view.ctx_percent_label(),
            "–",
            "switching back must not resurrect a fact"
        );
    }

    #[test]
    fn attach_context_survives_a_delayed_older_request_frame() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.session_id = Some("session".into());
        let mut reducer = ProjectionReducer::default();
        // Attach restores the CURRENT attempt (durable order 9).
        reducer
            .apply_attach_result(
                &json!({
                    "model":"m",
                    "context": {
                        "request_id":"r2",
                        "turn_id":"t1",
                        "model":"m",
                        "context_n":9,
                        "context_window":200,
                        "context_usage":{"input_tokens":100}
                    }
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(view.ctx_percent_label(), "50%");

        // A stale live copy of an OLDER attempt (durable order 3) arrives late.
        // It must not clear or replace the newer observation.
        reducer.reduce(
            &WireEvent::live(
                "session",
                91,
                "provider_request",
                json!({"turn_id":"t1","request_id":"r1","model":"m","context_n":3}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.ctx_percent_label(), "50%");
        // And the newer attempt's own start frame still clears it.
        reducer.reduce(
            &WireEvent::live(
                "session",
                92,
                "provider_request",
                json!({"turn_id":"t1","request_id":"r3","model":"m","context_n":12}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.ctx_percent_label(), "–");
    }

    #[test]
    fn context_freshness_fences_null_attach_and_preserves_new_attempts() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();

        // Both the old attempt and a later boundary are in this prefix, even
        // though the requested replay suffix includes neither one.
        reducer
            .apply_attach_result(
                &json!({"attach_revision":10,"context":null,"replay":[]}),
                &mut view,
                &theme,
            )
            .unwrap();
        let frame = |kind: &str, n: u64, request: &str, turn: &str| {
            let payload = if kind == "provider_done" {
                json!({"request_id":request,"turn_id":turn,"model":"m","context_n":n,
                    "context_window":200,"context_usage":{"input_tokens":100}})
            } else {
                json!({"request_id":request,"turn_id":turn,"model":"m","context_n":n})
            };
            // Exercise the flattened JSON form used on a real socket.
            serde_json::from_value::<WireEvent>(
                serde_json::to_value(WireEvent::live("session", n + 100, kind, payload)).unwrap(),
            )
            .unwrap()
        };
        reducer.reduce(&frame("provider_request", 3, "r1", "t1"), &mut view, &theme);
        reducer.reduce(&frame("provider_done", 3, "r1", "t1"), &mut view, &theme);
        assert_eq!(
            view.ctx_percent_label(),
            "–",
            "a pre-boundary request must not return"
        );

        // `attach_revision` is a row count: the first new request may be at
        // exactly that number. It must not be blocked by the freshness fence.
        reducer.reduce(
            &frame("provider_request", 10, "r2", "t2"),
            &mut view,
            &theme,
        );
        reducer.reduce(&frame("provider_done", 10, "r2", "t2"), &mut view, &theme);
        assert_eq!(view.ctx_percent_label(), "50%");

        // A stale attach cannot clear a newer live request.
        reducer
            .apply_attach_result(
                &json!({"attach_revision":10,"context":null,"replay":[]}),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(view.ctx_percent_label(), "50%");
    }

    #[test]
    fn context_freshness_rejects_delayed_request_before_boundary_after_null_attach() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.session_id = Some("session".into());
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"model":"m","attach_revision":10,"replay":[],"context":null}),
                &mut view,
                &theme,
            )
            .unwrap();

        let old_request: WireEvent = serde_json::from_value(json!({
            "event":"provider_request","session":"session","event_id":"e_session_4",
            "event_n":40,"request_id":"r-old","turn_id":"old","model":"m","context_n":4
        }))
        .unwrap();
        let old_done: WireEvent = serde_json::from_value(json!({
            "event":"provider_done","session":"session","event_id":"e_session_5",
            "event_n":41,"request_id":"r-old","turn_id":"old","model":"m","context_n":4,
            "context_window":200,"context_usage":{"input_tokens":100}
        }))
        .unwrap();
        reducer.reduce(&old_request, &mut view, &theme);
        reducer.reduce(&old_done, &mut view, &theme);
        assert_eq!(view.ctx_percent_label(), "–");

        let fresh: WireEvent = serde_json::from_value(json!({
            "event":"provider_request","session":"session","event_id":"e_session_11",
            "event_n":42,"request_id":"r-new","turn_id":"new","model":"m","context_n":10
        }))
        .unwrap();
        reducer.reduce(&fresh, &mut view, &theme);
        let done: WireEvent = serde_json::from_value(json!({
            "event":"provider_done","session":"session","event_id":"e_session_12",
            "event_n":43,"request_id":"r-new","turn_id":"new","model":"m","context_n":10,
            "context_window":200,"context_usage":{"input_tokens":100}
        }))
        .unwrap();
        reducer.reduce(&done, &mut view, &theme);
        assert_eq!(view.ctx_percent_label(), "50%");
    }

    #[test]
    fn context_freshness_rejects_old_turn_start_and_pre_boundary_request() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.session_id = Some("session".into());
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "model":"m","attach_revision":20,
                    "context":{"request_id":"r-new","turn_id":"t-new","model":"m","context_n":15,
                        "context_window":200,"context_usage":{"input_tokens":100}}
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        let delayed_turn: WireEvent = serde_json::from_value(json!({
            "event":"turn_start","session":"session","event_id":"e_session_6","event_n":50,
            "turn_id":"t-old","context_boundary_n":5
        }))
        .unwrap();
        reducer.reduce(&delayed_turn, &mut view, &theme);
        assert_eq!(
            view.ctx_percent_label(),
            "50%",
            "stale boundary cannot clear current observation"
        );
        let old_request: WireEvent = serde_json::from_value(json!({
            "event":"provider_request","session":"session","event_id":"e_session_8","event_n":52,
            "request_id":"r-old","turn_id":"t-old","model":"m","context_n":8
        }))
        .unwrap();
        let old_done: WireEvent = serde_json::from_value(json!({
            "event":"provider_done","session":"session","event_id":"e_session_9","event_n":53,
            "request_id":"r-old","turn_id":"t-old","model":"m","context_n":8,
            "context_window":200,"context_usage":{"input_tokens":1}
        }))
        .unwrap();
        reducer.reduce(&old_request, &mut view, &theme);
        reducer.reduce(&old_done, &mut view, &theme);
        assert_eq!(view.ctx_percent_label(), "50%");
    }

    #[test]
    fn attach_context_null_clears_stale_observation() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "model":"m",
                    "context": {
                        "request_id":"r1",
                        "turn_id":"t1",
                        "model":"m",
                        "context_n":3,
                        "context_window":200,
                        "context_usage":{"input_tokens":100}
                    }
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(view.ctx_percent_label(), "50%");
        reducer
            .apply_attach_result(&json!({"context":null}), &mut view, &theme)
            .unwrap();
        assert_eq!(view.ctx_percent_label(), "–");
    }

    #[test]
    fn attach_context_is_not_resurrected_after_new_turn_or_model_boundary() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let old = event(
            6,
            "provider_done",
            json!({
                "turn_id":"t1","request_id":"r1","model":"a","context_n":3,"context_window":200,
                "context_usage":{"input_tokens":100}
            }),
        );
        let snapshot = json!({
            "model":"a",
            "replay":[
                event(1,"turn_start",json!({"turn_id":"t1","model":"a"})),
                event(3,"provider_request",json!({"turn_id":"t1","request_id":"r1","model":"a","context_n":3})),
                old,
                event(8,"turn_start",json!({"turn_id":"t2","model":"a"})),
                event(9,"meta",json!({"model":"b"}))
            ]
        });
        reducer
            .apply_attach_result(&snapshot, &mut view, &theme)
            .unwrap();
        assert_eq!(view.ctx_percent_label(), "–");
    }

    #[test]
    fn attach_usage_projects_numeric_dimensions_and_nested_shape() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"usage":{"in":12,"out":34,"requests":2}}),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(view.usage_in, Some(12));
        assert_eq!(view.usage_out, Some(34));
        assert_eq!(view.usage_requests, Some(2));

        reducer
            .apply_attach_result(
                &json!({"session":{"usage":{"in":56,"out":78,"requests":3}}}),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(
            (view.usage_in, view.usage_out, view.usage_requests),
            (Some(56), Some(78), Some(3))
        );
    }

    #[test]
    fn malformed_attach_usage_is_rejected_before_projection_mutation() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"usage":{"in":1,"out":2,"requests":3}}),
                &mut view,
                &theme,
            )
            .unwrap();
        let before = (
            view.usage_in,
            view.usage_out,
            view.usage_requests,
            view.entries.len(),
        );
        for invalid in [
            json!({"usage":{"in": "secret", "out":2}}),
            json!({"usage": [1, 2, 3]}),
            json!({"session":{"usage":{"requests":-1}}}),
        ] {
            assert!(reducer
                .apply_attach_result(&invalid, &mut view, &theme)
                .is_err());
            assert_eq!(
                (
                    view.usage_in,
                    view.usage_out,
                    view.usage_requests,
                    view.entries.len()
                ),
                before
            );
        }
    }

    #[test]
    fn absent_usage_preserves_existing_projection() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"usage":{"in":4,"out":5,"requests":1}}),
                &mut view,
                &theme,
            )
            .unwrap();
        reducer
            .apply_attach_result(&json!({"queue":[]}), &mut view, &theme)
            .unwrap();
        assert_eq!(
            (view.usage_in, view.usage_out, view.usage_requests),
            (Some(4), Some(5), Some(1))
        );
    }

    #[test]
    fn native_usage_event_projects_numeric_dimensions_without_activity_or_state_changes() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_end", json!({"reason":"done"})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                2,
                "error",
                json!({"message":"provider failed", "terminal":true}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &event(
                3,
                "approve_request",
                json!({"gate_id":"gate-1", "description":"confirm"}),
            ),
            &mut view,
            &theme,
        );
        let generation = view.generation;
        let latest_error = view.latest_error.clone();
        let stop_reason = view.stop_reason.clone();
        let gate = reducer.pending_gate.clone();
        let entry_count = view.entries.len();
        let diagnostics = reducer.diagnostics.len();
        let usage = event(
            4,
            "usage",
            json!({
                "prompt_tokens": 12,
                "completion_tokens": 34,
                "total_tokens": 46,
                "raw": {"secret":"must not render"}
            }),
        );
        reducer.reduce(&usage, &mut view, &theme);
        assert_eq!(
            (view.usage_in, view.usage_out, view.usage_requests),
            (Some(12), Some(34), None)
        );
        assert_eq!(view.generation, generation);
        assert_eq!(view.latest_error, latest_error);
        assert_eq!(view.stop_reason, stop_reason);
        assert_eq!(reducer.pending_gate, gate);
        assert_eq!(view.entries.len(), entry_count);
        assert_eq!(reducer.diagnostics.len(), diagnostics);
        assert!(!reducer
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.contains("unknown")));
        assert!(!view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .any(|span| span.text.contains("must not render")));

        // Replay of the same native receipt is idempotent and does not add a
        // second activity row or mutate any other projection.
        reducer.reduce(&usage, &mut view, &theme);
        assert_eq!(
            (view.usage_in, view.usage_out, view.usage_requests),
            (Some(12), Some(34), None)
        );
        assert_eq!(view.entries.len(), entry_count);
        assert_eq!(reducer.diagnostics.len(), diagnostics);

        // A provider may omit a dimension. Null/missing fields preserve its
        // last known value rather than resetting it or estimating from total.
        view.usage_requests = Some(2);
        reducer.reduce(
            &event(
                5,
                "usage",
                json!({"prompt_tokens": 15, "completion_tokens": null, "total_tokens": null}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            (view.usage_in, view.usage_out, view.usage_requests),
            (Some(15), Some(34), Some(2))
        );
    }

    #[test]
    fn native_usage_malformed_frame_is_diagnosed_without_identity_consumption() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "usage",
                json!({"prompt_tokens": 7, "completion_tokens": 8}),
            ),
            &mut view,
            &theme,
        );
        let before = (
            view.usage_in,
            view.usage_out,
            view.usage_requests,
            view.entries.len(),
        );
        let malformed = event(
            2,
            "usage",
            json!({"prompt_tokens":"not-a-number", "completion_tokens": 99, "total_tokens":100}),
        );
        reducer.reduce(&malformed, &mut view, &theme);
        assert_eq!(
            (
                view.usage_in,
                view.usage_out,
                view.usage_requests,
                view.entries.len()
            ),
            before
        );
        assert_eq!(reducer.diagnostics.len(), 1);
        assert!(reducer.diagnostics[0].contains("usage ignored"));
        assert!(!view
            .entries
            .iter()
            .any(|entry| entry.id.contains("unknown")));

        // The corrected frame reuses the same receipt identity. Since the
        // malformed frame never entered `seen`, the correction is accepted.
        let corrected = event(
            2,
            "usage",
            json!({"prompt_tokens": 11, "completion_tokens": 13, "total_tokens":24}),
        );
        reducer.reduce(&corrected, &mut view, &theme);
        assert_eq!(
            (view.usage_in, view.usage_out, view.usage_requests),
            (Some(11), Some(13), None)
        );
        assert_eq!(view.entries.len(), before.3);
        assert_eq!(reducer.diagnostics.len(), 1);
    }

    #[test]
    fn turn_end_usage_updates_projection_without_exposing_raw_payload() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "turn_end",
                json!({
                    "reply":"done", "usage":{"in":10,"out":20,"requests":1},
                    "secret":"do-not-render"
                }),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            (view.usage_in, view.usage_out, view.usage_requests),
            (Some(10), Some(20), Some(1))
        );
        assert!(!view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .any(|span| span.text.contains("do-not-render")));
    }

    #[test]
    fn malformed_turn_end_usage_is_rejected_before_mutation() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "turn_end", json!({"reply":"before"})),
            &mut view,
            &theme,
        );
        let before = (
            view.turns.clone(),
            view.generation,
            view.usage_in,
            view.usage_out,
            view.usage_requests,
        );
        reducer.reduce(
            &event(
                2,
                "turn_end",
                json!({"reply":"secret", "usage":{"in":"bad"}}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.turns
                .iter()
                .map(|turn| (&turn.text, turn.is_user))
                .collect::<Vec<_>>(),
            before
                .0
                .iter()
                .map(|turn| (&turn.text, turn.is_user))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            (
                view.generation,
                view.usage_in,
                view.usage_out,
                view.usage_requests
            ),
            (before.1, before.2, before.3, before.4)
        );
    }

    #[test]
    fn todo_event_projects_exact_snapshot_without_unknown_diagnostic() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "todo",
                json!({
                    "items": [
                        {
                            "id": "task-1",
                            "text": "write tests",
                            "status": "in_progress",
                            "done_when": "cargo test passes",
                            "verified": "unit tests"
                        },
                        {"text": "review output", "status": "pending"}
                    ]
                }),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.tasks,
            vec![
                TaskItem {
                    id: Some("task-1".into()),
                    text: "write tests".into(),
                    status: "in_progress".into(),
                    done_when: Some("cargo test passes".into()),
                    verification: Some("unit tests".into()),
                },
                TaskItem {
                    id: None,
                    text: "review output".into(),
                    status: "pending".into(),
                    done_when: None,
                    verification: None,
                },
            ]
        );
        assert!(reducer
            .diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.contains("unknown")));
        assert!(view.entries.is_empty());
    }

    #[test]
    fn todo_complete_plan_and_notes_are_bounded_and_atomic() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let mut items = vec![json!({"text":"Task","status":"done"}); 31];
        let text = "é".repeat(240);
        items.push(json!({"text": text, "status":"active","done_when":text}));
        let mut notes = vec![json!({"text":"One finding"}); 23];
        notes.push(json!({"text":format!("\u{1b}{}", "é".repeat(320)), "kind":"decision"}));
        reducer.reduce(
            &event(1, "todo", json!({"items":items, "notes":notes})),
            &mut view,
            &theme,
        );
        assert_eq!(view.tasks.len(), 32);
        assert_eq!(view.tasks[31].status, "active");
        assert_eq!(view.tasks[31].text, text);
        assert_eq!(view.tasks[31].done_when.as_deref(), Some(text.as_str()));
        assert_eq!(view.working_notes.len(), 24);
        assert_eq!(view.working_notes[23].label, "Decision");
        assert_eq!(view.working_notes[23].text.chars().count(), 320);
        assert!(!view.working_notes[23].text.contains('\u{1b}'));
        reducer.reduce(
            &event(2, "todo", json!({"items":[], "notes":[{"text":123}]})),
            &mut view,
            &theme,
        );
        assert_eq!(view.tasks.len(), 32);
        assert_eq!(view.working_notes.len(), 24);
        reducer.reduce(&event(3, "todo", json!({"items":[]})), &mut view, &theme);
        assert!(view.tasks.is_empty());
        assert_eq!(view.working_notes.len(), 24);
        reducer.reduce(
            &event(4, "todo", json!({"items":[], "notes":[]})),
            &mut view,
            &theme,
        );
        assert!(view.working_notes.is_empty());
        assert!(view.entries.is_empty());
    }

    #[test]
    fn todo_from_another_session_cannot_clear_parent_tasks_or_notes() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.session_id = Some("session".into());
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "todo",
                json!({
                    "items":[{"text":"parent","status":"active"}],"notes":[{"text":"parent note"}]
                }),
            ),
            &mut view,
            &theme,
        );
        let clear = json!({"items":[], "notes":[]});
        let mut mirrored = event(2, "todo", clear.clone());
        mirrored.origin_session = Some("child".into());
        reducer.reduce(&mirrored, &mut view, &theme);
        reducer.reduce(
            &WireEvent::new("other", 3, "todo", clear),
            &mut view,
            &theme,
        );
        assert_eq!(view.tasks[0].text, "parent");
        assert_eq!(view.working_notes[0].text, "parent note");
    }

    #[test]
    fn todo_attach_replaces_replayed_plan_and_notes_together() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "replay":[{"session":"session","event":"todo","journal_n":1,
                        "items":[{"text":"old","status":"pending"}],"notes":[{"text":"old"}]}],
                    "todo":[{"text":"new","status":"active"}],
                    "working_notes":[{"id":1,"text":"latest"}]
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert!(reducer
            .apply_attach_result(
                &json!({"todo":[], "working_notes":[{"text":false}]}),
                &mut view,
                &theme,
            )
            .is_err());
        assert_eq!(view.tasks[0].text, "new");
        assert_eq!(view.working_notes[0].text, "latest");
        reducer
            .apply_attach_result(&json!({"todo":[], "working_notes":[]}), &mut view, &theme)
            .unwrap();
        assert!(view.tasks.is_empty() && view.working_notes.is_empty());
    }

    #[test]
    fn repeated_identical_todo_event_is_idempotent() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let snapshot = event(
            1,
            "todo",
            json!({"items":[{"id":"task-1","text":"write tests","status":"pending"}]}),
        );
        reducer.reduce(&snapshot, &mut view, &theme);
        let tasks = view.tasks.clone();
        let diagnostics = reducer.diagnostics.clone();
        reducer.reduce(&snapshot, &mut view, &theme);
        assert_eq!(view.tasks, tasks);
        assert_eq!(reducer.diagnostics, diagnostics);
        assert!(view.entries.is_empty());
    }

    #[test]
    fn malformed_todo_event_is_rejected_atomically() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "todo",
                json!({"items":[{"id":"kept","text":"existing task","status":"done"}]}),
            ),
            &mut view,
            &theme,
        );
        let previous_tasks = view.tasks.clone();
        reducer.reduce(
            &event(
                2,
                "todo",
                json!({"items":[{"text":"bad task","status":false}]}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.tasks, previous_tasks);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.contains("todo snapshot ignored")));
        assert!(view.entries.is_empty());
    }

    #[test]
    fn attach_and_nested_state_todo_snapshots_replace_tasks() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "todo": [{"id":"attach-1","text":"first","status":"pending"}]
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(
            view.tasks,
            vec![TaskItem {
                id: Some("attach-1".into()),
                text: "first".into(),
                status: "pending".into(),
                done_when: None,
                verification: None,
            }]
        );

        reducer
            .apply_attach_result(
                &json!({
                    "session": {
                        "todo": [{"id":"state-1","text":"replacement","status":"done"}]
                    }
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(
            view.tasks,
            vec![TaskItem {
                id: Some("state-1".into()),
                text: "replacement".into(),
                status: "done".into(),
                done_when: None,
                verification: None,
            }]
        );
    }

    #[test]
    fn review_event_projects_complete_daemon_snapshot_without_unknown_row() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "review",
                json!({
                    "verdict": "needs_work",
                    "reason": "one check remains",
                    "next_step": "run the check"
                }),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.review,
            Some(ReviewSnapshot {
                verdict: "needs_work".into(),
                reason: "one check remains".into(),
                next_step: "run the check".into(),
                review_error: None,
            })
        );
        assert!(view.entries.is_empty());
    }

    #[test]
    fn duplicate_review_event_is_idempotent() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let review = event(
            1,
            "review",
            json!({"verdict":"complete","reason":"done","next_step":""}),
        );
        reducer.reduce(&review, &mut view, &theme);
        let diagnostics = reducer.diagnostics.clone();
        reducer.reduce(&review, &mut view, &theme);
        assert_eq!(view.review.as_ref().unwrap().verdict, "complete");
        assert_eq!(reducer.diagnostics, diagnostics);
        assert!(view.entries.is_empty());
    }

    #[test]
    fn malformed_review_is_rejected_atomically_and_preserves_prior_snapshot() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "review",
                json!({"verdict":"complete","reason":"ok","next_step":""}),
            ),
            &mut view,
            &theme,
        );
        let prior = view.review.clone();
        reducer.reduce(
            &event(
                2,
                "review",
                json!({"verdict":"broken","reason":false,"next_step":"later"}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.review, prior);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("review snapshot ignored")));
        assert!(view.entries.is_empty());
    }

    #[test]
    fn attach_state_review_replaces_replay_review_snapshot() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "replay": [{"session":"session","event":"review","journal_n":1,
                        "verdict":"old","reason":"old reason","next_step":"old step"}],
                    "review": {"kind":"review","verdict":"new","reason":"latest",
                        "next_step":"continue","review_error":"none"}
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(
            view.review.as_ref().map(|review| review.verdict.as_str()),
            Some("new")
        );
        assert_eq!(
            view.review.as_ref().unwrap().review_error.as_deref(),
            Some("none")
        );
        assert!(view.entries.is_empty());
    }

    #[test]
    fn terminal_turn_end_projects_stop_reason_and_legacy_reason_replaces_prior() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();

        reducer.reduce(
            &event(1, "turn_end", json!({"stop_reason":"done"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.stop_reason.as_deref(), Some("done"));

        // A missing field does not erase the daemon's last known terminal reason.
        reducer.reduce(&event(2, "turn_end", json!({})), &mut view, &theme);
        assert_eq!(view.stop_reason.as_deref(), Some("done"));

        // Legacy Python history uses `reason`; a later terminal turn replaces,
        // rather than appends to, the projection.
        reducer.reduce(
            &event(3, "turn_end", json!({"reason":"interrupted"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.stop_reason.as_deref(), Some("interrupted"));
        assert_eq!(
            view.stop_reason
                .as_ref()
                .unwrap()
                .matches("interrupted")
                .count(),
            1
        );
    }

    #[test]
    fn malformed_terminal_stop_reason_is_atomic_and_diagnostic() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "turn_end",
                json!({"stop_reason":"done", "reply":"before"}),
            ),
            &mut view,
            &theme,
        );
        let before_turns = view.turns.clone();
        let before_generation = view.generation;
        reducer.reduce(
            &event(
                2,
                "turn_end",
                json!({"stop_reason":false, "reply":"must not apply"}),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.stop_reason.as_deref(), Some("done"));
        assert_eq!(view.turns.len(), before_turns.len());
        assert_eq!(view.turns[0].text, before_turns[0].text);
        assert_eq!(view.generation, before_generation);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("stop_reason")));
    }

    #[test]
    fn attach_without_stop_reason_preserves_terminal_projection() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.stop_reason = Some("done".into());
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(&json!({"queue":[]}), &mut view, &theme)
            .unwrap();
        assert_eq!(view.stop_reason.as_deref(), Some("done"));
    }

    #[test]
    fn attach_projects_only_in_doubt_workspace_mutations() {
        let recovery = json!({
            "in_flight_effects": [
                {"call_id": "w1", "tool": "write", "disposition": "uncertain"},
                {"call_id": "e1", "tool": "edit", "disposition": "uncertain"},
                {"call_id": "x1", "tool": "exec", "disposition": "uncertain"},
                {"call_id": "w2", "tool": "write", "disposition": "completed"}
            ]
        });
        assert_eq!(
            parse_in_doubt_calls(Some(&recovery)),
            Some(vec![
                InDoubtCall {
                    call_id: "w1".into(),
                    tool: "write".into()
                },
                InDoubtCall {
                    call_id: "e1".into(),
                    tool: "edit".into()
                }
            ])
        );
        // A summary without the field, or no summary at all, is not an empty
        // claim: the caller keeps its last known set.
        assert_eq!(parse_in_doubt_calls(None), None);
        assert_eq!(parse_in_doubt_calls(Some(&json!({}))), None);
    }

    #[test]
    fn recovery_required_is_visible_without_fabricating_a_running_turn() {
        let mut reducer = ProjectionReducer::default();
        reducer.set_recovery_required(true);
        assert!(reducer.recovery_required);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("recovery")));
        reducer.set_recovery_required(false);
        assert!(!reducer.recovery_required);
    }

    /// The recovery diagnostic names the in-doubt calls once the attach has
    /// projected them, so the operator does not have to guess which write is
    /// unresolved.
    #[test]
    fn the_recovery_diagnostic_names_the_in_doubt_calls() {
        let mut reducer = ProjectionReducer {
            recovery_in_doubt: vec![
                InDoubtCall {
                    call_id: "torn-write".into(),
                    tool: "write".into(),
                },
                InDoubtCall {
                    call_id: "torn-edit".into(),
                    tool: "edit".into(),
                },
            ],
            ..ProjectionReducer::default()
        };
        reducer.set_recovery_required(true);
        let line = reducer
            .diagnostics
            .iter()
            .find(|line| line.contains("recovery is required"))
            .expect("recovery diagnostic");
        assert!(line.contains("torn-write (write)"), "{line}");
        assert!(line.contains("torn-edit (edit)"), "{line}");
    }

    #[test]
    fn huge_tool_result_is_bounded_and_marks_omitted_output() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "tool",
                json!({"call_id":"c1","tool":"exec","arguments":{}}),
            ),
            &mut view,
            &theme,
        );
        let source = "x".repeat(crate::state::TOOL_OUTPUT_MAX + 100);
        reducer.reduce(
            &event(
                2,
                "result",
                json!({"call_id":"c1","status":"succeeded","text":source}),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:c1")
            .unwrap();
        assert_eq!(row.raw_text.chars().count(), crate::state::TOOL_OUTPUT_MAX);
        assert_eq!(row.output_omitted_chars, Some(100));
        let rendered = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(rendered.contains("100 chars omitted; full output unavailable"));
    }

    #[test]
    fn compact_receipt_projects_only_numeric_coverage_and_deduplicates() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let event = event(
            7,
            "compact",
            json!({
                "covers": 42,
                "upto_n": 99,
                "text": "secret summary",
                "facts": "secret facts"
            }),
        );
        let generation = view.generation;
        reducer.reduce(&event, &mut view, &theme);
        reducer.reduce(&event, &mut view, &theme);
        assert_eq!(view.generation, generation);
        assert_eq!(view.entries.len(), 1);
        assert!(matches!(
            view.entries[0].kind,
            crate::state::EntryKind::Compact {
                covers: Some(42),
                upto_n: Some(99)
            }
        ));
        assert!(view.entries[0].raw_text.is_empty());
        assert_eq!(view.entries[0].id, "compact:event:e_journal_session_7");
    }

    #[test]
    fn malformed_compact_is_atomic_and_does_not_consume_identity() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let malformed = event(8, "compact", json!({"covers": "bad", "upto_n": 3}));
        reducer.reduce(&malformed, &mut view, &theme);
        assert!(view.entries.is_empty());
        assert_eq!(view.generation, GenerationState::Idle);
        assert_eq!(reducer.seen.len(), 0);
        assert!(reducer
            .diagnostics
            .iter()
            .any(|line| line.contains("compact receipt ignored")));
        let corrected = event(8, "compact", json!({"covers": 2, "upto_n": 3}));
        reducer.reduce(&corrected, &mut view, &theme);
        assert_eq!(view.entries.len(), 1);
    }

    #[test]
    fn preview_regression_paired_large_output_has_bounded_body_and_structured_omission() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(1, "tool", json!({"call_id":"preview-paired","tool":"exec"})),
            &mut view,
            &theme,
        );
        let limit = crate::state::TOOL_OUTPUT_MAX;
        let source = "é".repeat(limit + 257);
        reducer.reduce(
            &event(
                2,
                "result",
                json!({"call_id":"preview-paired","status":"failed","text":source}),
            ),
            &mut view,
            &theme,
        );
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:preview-paired")
            .unwrap();
        assert_eq!(row.raw_text, "é".repeat(limit));
        assert_eq!(row.output_omitted_chars, Some(257));
        assert!(!row.raw_text.contains("chars omitted"));
        let rendered = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(rendered.contains("257 chars omitted; full output unavailable"));
    }

    #[test]
    fn preview_regression_outer_revision_replaces_huge_result_and_clears_omission() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "tool",
                json!({"call_id":"preview-corrected","tool":"exec"}),
            ),
            &mut view,
            &theme,
        );
        let mut result = event(
            2,
            "result",
            json!({
                "call_id":"preview-corrected", "status":"failed",
                "text":"x".repeat(crate::state::TOOL_OUTPUT_MAX + 311)
            }),
        );
        reducer.reduce(&result, &mut view, &theme);
        let original_id = result.server_event_id.clone();
        let original_revision = result.wire_revision.unwrap();
        assert_eq!(view.entries[0].output_omitted_chars, Some(311));

        result.payload["text"] = json!("corrected short output");
        result.wire_revision = Some(original_revision + 1);
        assert_eq!(result.server_event_id, original_id);
        assert!(result.payload.get("wire_revision").is_none());
        reducer.reduce(&result, &mut view, &theme);

        assert_eq!(view.entries.len(), 1);
        let row = &view.entries[0];
        assert_eq!(row.raw_text, "corrected short output");
        assert_eq!(row.output_omitted_chars, None);
        let rendered = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(rendered.contains("corrected short output"));
        assert!(!rendered.contains("chars omitted"));
    }

    fn assert_preview_followup_preserves_body_and_omission(followup_text: Option<&str>) {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &event(
                1,
                "tool",
                json!({"call_id":"preview-followup","tool":"exec"}),
            ),
            &mut view,
            &theme,
        );
        let limit = crate::state::TOOL_OUTPUT_MAX;
        reducer.reduce(
            &event(
                2,
                "result",
                json!({
                    "call_id":"preview-followup", "status":"failed",
                    "text":"z".repeat(limit + 419)
                }),
            ),
            &mut view,
            &theme,
        );
        let mut payload = json!({"call_id":"preview-followup","status":"uncertain"});
        if let Some(text) = followup_text {
            payload["text"] = json!(text);
        }
        reducer.reduce(&event(3, "result", payload), &mut view, &theme);
        let row = view
            .entries
            .iter()
            .find(|entry| entry.id == "activity:preview-followup")
            .unwrap();
        assert_eq!(row.raw_text, "z".repeat(limit));
        assert_eq!(row.status.as_deref(), Some("uncertain"));
        assert_eq!(
            row.output_omitted_chars,
            Some(419),
            "followup text {followup_text:?} must preserve the retained body's omission"
        );
        let rendered = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(rendered.contains("419 chars omitted; full output unavailable"));
    }

    #[test]
    fn preview_regression_missing_followup_preserves_body_and_omission() {
        assert_preview_followup_preserves_body_and_omission(None);
    }

    #[test]
    fn preview_regression_empty_followup_preserves_body_and_omission() {
        assert_preview_followup_preserves_body_and_omission(Some(""));
    }

    #[test]
    fn preview_regression_unpaired_large_output_keeps_structured_warning_receipt_and_diff() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let limit = crate::state::TOOL_OUTPUT_MAX;
        let diff = "--- old\n+++ new\n-before\n+after";
        reducer.reduce(
            &event(
                1,
                "result",
                json!({
                    "call_id":"preview-orphan", "status":"failed",
                    "text":"q".repeat(limit + 523), "receipt_id":"receipt-preview-orphan",
                    "diff":diff
                }),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(view.entries.len(), 1);
        let row = &view.entries[0];
        assert!(row.id.starts_with("unpaired-result:"));
        assert!(row.raw_text.chars().count() <= limit);
        assert!(!row.raw_text.contains("chars omitted"));
        let expected_omitted = 523 + "unpaired result for preview-orphan: ".chars().count();
        assert_eq!(row.output_omitted_chars, Some(expected_omitted));
        assert_eq!(row.receipt_id.as_deref(), Some("receipt-preview-orphan"));
        assert_eq!(row.diff.as_deref(), Some(diff));
        assert_eq!(row.diff_additions, Some(1));
        assert_eq!(row.diff_deletions, Some(1));
        assert_eq!(row.status.as_deref(), Some("outcome unknown"));
        let rendered = view
            .wrapped_lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert_eq!(
            rendered
                .matches(&format!(
                    "{expected_omitted} chars omitted; full output unavailable"
                ))
                .count(),
            1
        );
        assert!(rendered.contains("receipt-preview-orphan"));
        assert!(rendered.contains("+1 -1"));
    }

    #[test]
    fn unpaired_preview_accounts_for_label_space_and_preserves_empty_corrections() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let source = "界".repeat(crate::state::TOOL_OUTPUT_MAX + 31);
        let mut result = event(
            9,
            "result",
            json!({"call_id":"c".repeat(50_000), "text":source}),
        );
        reducer.reduce(&result, &mut view, &theme);
        let row = &view.entries[0];
        assert_eq!(row.raw_text.chars().count(), crate::state::TOOL_OUTPUT_MAX);
        let retained_output = row.raw_text.chars().filter(|c| *c == '界').count();
        assert_eq!(
            row.output_omitted_chars,
            Some(source.chars().count() - retained_output)
        );
        let original = (row.raw_text.clone(), row.output_omitted_chars);
        result.wire_revision = Some(2);
        result.payload = json!({"call_id":"c".repeat(50_000), "text":""});
        reducer.reduce(&result, &mut view, &theme);
        assert_eq!(view.entries.len(), 1);
        assert_eq!(
            (
                view.entries[0].raw_text.clone(),
                view.entries[0].output_omitted_chars
            ),
            original
        );
        result.wire_revision = Some(3);
        result.payload = json!({"call_id":"c", "text":"short corrected output"});
        reducer.reduce(&result, &mut view, &theme);
        assert_eq!(view.entries.len(), 1);
        assert!(view.entries[0].raw_text.ends_with("short corrected output"));
        assert_eq!(view.entries[0].output_omitted_chars, None);
    }

    #[test]
    fn preview_regression_delivery_positions_retain_fixed_size_fingerprints_not_source() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let marker = "source-only-never-retain-in-delivery-positions";
        let source = marker.repeat(crate::state::TOOL_OUTPUT_MAX);
        for (n, text) in [(1, "small"), (2, source.as_str())] {
            reducer.reduce(
                &event(
                    n,
                    "result",
                    json!({"call_id":"preview-fingerprint","status":"failed","text":text}),
                ),
                &mut view,
                &theme,
            );
        }
        assert_eq!(reducer.delivery_positions.len(), 2);
        let retained = format!("{:?}", reducer.delivery_positions);
        assert!(!retained.contains(marker));
        assert!(!retained.contains("small"));
        let fingerprint_lengths = reducer
            .delivery_positions
            .values()
            .map(|(fingerprint, _)| fingerprint.len())
            .collect::<Vec<_>>();
        assert_eq!(fingerprint_lengths[0], fingerprint_lengths[1]);
        assert!(fingerprint_lengths[0] > 0);
        assert!(fingerprint_lengths[0] <= 64);
    }

    #[test]
    fn preview_regression_differing_suffix_after_preview_is_not_delivery_overlap() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let prefix = "p".repeat(crate::state::TOOL_OUTPUT_MAX + 701);
        let original = event(
            1,
            "result",
            json!({
                "call_id":"preview-suffix", "status":"failed",
                "text":format!("{prefix}A")
            }),
        );
        let different = WireEvent::live(
            "session",
            1,
            "result",
            json!({
                "call_id":"preview-suffix", "status":"failed",
                "text":format!("{prefix}B")
            }),
        );
        assert_ne!(original.server_event_id, different.server_event_id);
        assert_eq!(original.event_n, different.event_n);
        assert_eq!(original.wire_revision, different.wire_revision);
        reducer.reduce(&original, &mut view, &theme);
        let first_fingerprint = reducer
            .delivery_positions
            .values()
            .next()
            .unwrap()
            .0
            .clone();
        reducer.reduce(&different, &mut view, &theme);
        assert_eq!(view.entries.len(), 2);
        assert_eq!(view.entries[0].raw_text, view.entries[1].raw_text);
        let second_fingerprint = &reducer.delivery_positions.values().next().unwrap().0;
        assert_ne!(&first_fingerprint, second_fingerprint);
    }

    #[test]
    fn machine_effects_posture_and_permissions_event_update_composer_cleanly() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({
                    "session": {"model": "gpt-6.2-sol"},
                    "composer": {
                        "model": "gpt-6.2-sol",
                        "model_revision": 4,
                        "effects_posture": "machine",
                        "planned_effort": "high"
                    },
                    "replay": [],
                    "live_tail": [],
                    "pending_gates": [],
                    "queue": [],
                    "running": false,
                    "recovery_required": false
                }),
                &mut view,
                &theme,
            )
            .unwrap();
        assert_eq!(
            view.composer_metadata().copied(),
            Some(ComposerMetadata {
                model_revision: 4,
                effects_posture: ComposerEffectsPosture::Machine,
                planned_effort: Some(ComposerEffort::High),
                inputs: None,
            })
        );

        reducer.reduce(
            &WireEvent::live(
                "session",
                1,
                "permissions",
                json!({
                    "session_id": "session",
                    "mode": "ask",
                    "override": "ask",
                    "posture": "staged"
                }),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            view.composer_metadata().copied(),
            Some(ComposerMetadata {
                model_revision: 4,
                effects_posture: ComposerEffectsPosture::Staged,
                planned_effort: Some(ComposerEffort::High),
                inputs: None,
            })
        );
        assert!(
            !view
                .entries
                .iter()
                .any(|entry| entry.raw_text.contains("unrecognized daemon event")),
            "permissions frame must not emit unknown-event warning"
        );
    }

    #[test]
    fn approve_request_and_attach_preserve_scope_metadata_for_gate_modal() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &WireEvent::live(
                "s1",
                1,
                "approve_request",
                json!({
                    "gate_id": "g-ssh",
                    "description": "ssh admin@10.42.0.10 uptime",
                    "scope_key": "ssh:10.42.0.10",
                    "scope_label": "ssh -> 10.42.0.10"
                }),
            ),
            &mut view,
            &theme,
        );
        assert_eq!(
            reducer.pending_gate_scope,
            Some(ApprovalScope {
                key: Some("ssh:10.42.0.10".into()),
                label: Some("ssh -> 10.42.0.10".into()),
            })
        );

        let mut modal = None;
        crate::gate_modal::sync_with_scope(
            &mut modal,
            reducer.pending_gate.as_ref(),
            reducer
                .pending_gate_scope
                .as_ref()
                .and_then(|s| s.key.as_deref()),
            reducer
                .pending_gate_scope
                .as_ref()
                .and_then(|s| s.label.as_deref()),
        );
        let key_a = crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('a'),
            crossterm::event::KeyModifiers::NONE,
        );
        assert_eq!(
            crate::gate_modal::handle_key(modal.as_mut().unwrap(), key_a),
            crate::gate_modal::GateKey::Send(crate::input::GateAction::AllowSimilar)
        );
    }
}
