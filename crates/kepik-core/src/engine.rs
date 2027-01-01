use crate::budget::TurnBudget;
pub use crate::cancellation::TurnCancellation;
use crate::caps::{CapabilityStore, View};
pub use crate::engine::context_pipeline::{
    build_context_spine_with, ContextPipeline, ContextSpineConfig, SharedContextPipeline,
};
use crate::engine::journal_port::SessionJournal;
use crate::engine::recovery::RecoveryRecord;
use crate::engine::resume::{ResumeBlock, ResumeConfig, ResumeOutcome};
use crate::engine_error::{EngineError, SteeringDetail};
use crate::engine_event::{
    project_phase, DeepThinkEvent, EngineEvent, PhaseObservation, PhaseProjection,
    ProviderContextStage, TurnPhase,
};
use crate::journal::Journal;
use crate::native_journal::NativeJournal;
use crate::provider::{
    ChatMessage, ChatToolCall, FinishReason, ModelLimits, ProviderClient, ProviderEvent,
    ProviderProtocol, ProviderStream, ReasoningConfig, ReasoningEffort, RequestContextUsage,
    RequestOptions, ToolCall, NATIVE_DEFAULT_OUTPUT_TOKENS,
};
use crate::resilience::{RetryBillingRisk, RetryBudget, RetryClass, RetryStage};
use crate::steering::{SeamClaimRequest, SharedSteeringPort, SteeringDelivery, SteeringQueue};
use crate::tools::registry::{EffectsScope, ToolGates};
use crate::tools::{FsTool, RejectingToolHost, RuntimeToolHost, ToolHost};
use futures_util::StreamExt;
use kepik_types::ContextUsage;
use serde_json::Value;
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::Arc;

// Engine-adjacent modules: typed errors, budget/event vocabulary, recovery
// facts, retry resilience and the scripted test provider. Re-exported at the
// crate root.
pub mod budget;

// Static, provider-neutral instructions. Keep user and tool content in their own roles.
// One composed, versioned source: `quality::prompt` (`PROMPT_VERSION`).
const PROJECT_INSTRUCTIONS: &str = crate::quality::prompt::PROJECT;
const FOLDERLESS_INSTRUCTIONS: &str = crate::quality::prompt::FOLDERLESS;

mod compaction;
/// F6a2/F6a3: the provider-boundary role mapper + the context spine
/// (`KEPIK_CONTEXT_SPINE`). Physically `engine/context_pipeline.rs`; declared
/// here since F6a3 (re-homed from lib.rs — a `pub use` there keeps the old
/// paths compiling). Re-exported at the crate root.
pub mod context_pipeline;
/// DeepThink vNext: opt-in read-only turn control and pure journal replay.
pub mod deepthink;
pub mod engine_error;
pub mod engine_event;
mod folderless_context;
pub(crate) mod journal_port;
/// A-03: detects a continuation that only repeats an effect it already ran, so
/// the turn ends with an explicit receipt instead of burning its step budget.
pub(crate) mod no_progress;
/// M-06 manual lane: builds the durable operator directive user row. The
/// engine treats it as ordinary chat text; no classifier, no marker sniffing.
pub mod operator_override;
pub mod recovery;
pub mod resilience;
pub mod resume;
/// M8a: the completion-review policy — a pure port of `kern/engine/review.py`.
/// `pub(crate)` until a later slice wires a live boundary (deepthink
/// precedent). Default-OFF: no constructor enables it.
pub mod review;
/// M8a: the review's bounded billed-call seam (`PolicyCaller`). One request,
/// no tools, explicit output budget, cancellation scoped to the call.
pub(crate) mod review_provider;
pub mod scripted_provider;
mod session_tools;
/// B4(b2): the child turn runner. It lives beside `subagents/` rather than
/// inside it because the integration tests compile `subagents/mod.rs` through
/// a `#[path]` seam; a child of `engine` keeps the private access the runner
/// needs without dragging the executor into those pure-module test crates.
pub(crate) mod subagent_exec;
pub use subagent_exec::settle_lost_subagents;
pub(crate) mod subagent_messages;
/// B4(b2): the subagent supervisor, re-homed under `engine::` so the child
/// runner can use this module's private construction context. The crate root
/// keeps a `crate::subagents` alias.
pub(crate) mod subagents;
pub(crate) mod verified_effect;
use std::time::Instant;

/// The retired implicit ceiling for a parent turn.
///
/// No longer applied: a cap now exists only when someone asked for one (an
/// explicit `KEPIK_MAX_STEPS`, a stored setting, or a child spawn contract).
/// `steps` fired zero times across 165 sessions, and every "Budget exhausted
/// (N/120 steps)" message observed was model-authored prose. Kept as the
/// documented value so a reader can find what was removed.
#[allow(dead_code)]
const DEFAULT_TURN_STEPS: u32 = 120;

/// Pressure thresholds handed to the context spine so its bands can fire.
/// Advisory only: the engine never ends a turn on either axis.
const NO_EFFECT_WARN_AT: u64 = 40;
const PLAN_STALE_WARN_AT: u64 = 40;

/// Completed results a turn may accumulate without a single new piece of
/// evidence before it stops with `axis: "progress"`.
///
/// Leaves long autonomous investigations room to explore (with strategy-pivot
/// nudges at 20 and 40 idle steps) before halting genuine stalls at 64.
const IDLE_STALL_STEPS: u32 = 64;

/// Engine advertisement is a pure selection over the canonical builtin
/// descriptors, filtered by an explicit [`EffectsScope`]. A schema reaches the
/// provider only when the host enforces a boundary (`host_advertises_read` is
/// true) and the scope admits the descriptor.
///
/// An unavailable descriptor is never advertised (it would claim a capability
/// the gate withholds), and a descriptor outside the scope is never advertised
/// even if it reports `available: true` by mistake.
fn select_advertised_tool_schemas_in_scope(
    host_advertises_read: bool,
    scope: EffectsScope,
    descriptors: Vec<crate::tools::ToolDescriptor>,
) -> Vec<crate::provider::ToolSchema> {
    if !host_advertises_read {
        return Vec::new();
    }
    descriptors
        .into_iter()
        .filter(|descriptor| descriptor.available && scope.admits(descriptor))
        .map(|descriptor| descriptor.provider_schema())
        .collect()
}

/// The one effects-scope invariant: an engine may never advertise or grant
/// more than the installed host enforces. A configured scope is a request,
/// never an authority; a host that reports [`EffectsScope::None`] narrows the
/// engine to read only. The same intersection drives provider advertisement
/// and the subagent child grant, so the two cannot disagree.
fn intersect_effects_scope(configured: EffectsScope, host: EffectsScope) -> EffectsScope {
    match (configured, host) {
        (EffectsScope::WriteEditExec, EffectsScope::WriteEditExec) => EffectsScope::WriteEditExec,
        (EffectsScope::WriteEditExec, EffectsScope::WriteEdit)
        | (EffectsScope::WriteEdit, EffectsScope::WriteEditExec)
        | (EffectsScope::WriteEdit, EffectsScope::WriteEdit) => EffectsScope::WriteEdit,
        _ => EffectsScope::None,
    }
}

/// Compatibility wrapper over the default read-only scope, retained for the
/// merged engine advertisement tests.
#[cfg(test)]
fn select_advertised_tool_schemas(
    host_advertises_read: bool,
    descriptors: Vec<crate::tools::ToolDescriptor>,
) -> Vec<crate::provider::ToolSchema> {
    select_advertised_tool_schemas_in_scope(host_advertises_read, EffectsScope::None, descriptors)
}

/// Advertisement from the canonical registry source for the given scope, not
/// an engine-local copy. Availability and effect classification are read from
/// the same descriptors that validation and dispatch consume, so the three
/// cannot drift.
#[cfg(test)]
fn advertised_tool_schemas_in_scope(
    host_advertises_read: bool,
    scope: EffectsScope,
) -> Vec<crate::provider::ToolSchema> {
    advertised_tool_schemas_with_gates(
        host_advertises_read,
        scope,
        ToolGates::default(),
        crate::tools::sandbox::NetworkMode::Isolated,
        crate::tools::WorkspaceAccess::Project,
    )
}

/// Gated advertisement: the descriptor catalog comes from the one registry
/// source with the boundary-resolved [`ToolGates`]. With every gate OFF this
/// is byte-identical to the default-scope wrapper above.
fn advertised_tool_schemas_with_gates(
    host_advertises_read: bool,
    scope: EffectsScope,
    gates: ToolGates,
    network: crate::tools::sandbox::NetworkMode,
    access: crate::tools::WorkspaceAccess,
) -> Vec<crate::provider::ToolSchema> {
    select_advertised_tool_schemas_in_scope(
        host_advertises_read,
        scope,
        crate::tools::registry::builtin_descriptors_for_access(scope, gates, network, access),
    )
}

/// Compatibility wrapper over the default read-only scope.
#[cfg(test)]
fn advertised_tool_schemas(host_advertises_read: bool) -> Vec<crate::provider::ToolSchema> {
    advertised_tool_schemas_in_scope(host_advertises_read, EffectsScope::None)
}

/// CAP-10 engine adoption: reasoning effort policy for verified
/// reasoning-capable models. `None` disables reasoning requests entirely;
/// `Some(effort)` requests that effort. The default is peak (`High`);
/// `KEPIK_REASONING_EFFORT=off|none|disabled` disables, `low|medium|high`
/// selects a level (case-insensitive, trimmed). Unrecognized values fall back
/// to the peak default, matching the KEPIK_MAX_* budget convention of ignoring
/// invalid values (see `TurnBudget::from_env`).
fn parse_reasoning_effort(value: Option<&str>) -> Option<ReasoningEffort> {
    match value
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" => Some(ReasoningEffort::High),
        "off" | "none" | "disabled" => None,
        "low" => Some(ReasoningEffort::Low),
        "medium" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        _ => Some(ReasoningEffort::High),
    }
}

fn resolve_request_reasoning(
    model: &str,
    protocol: Option<ProviderProtocol>,
    configured_effort: Option<&str>,
) -> Option<ReasoningConfig> {
    let effort = parse_reasoning_effort(configured_effort)?;
    crate::provider::verified_peak_reasoning(protocol?, model).map(|config| match config {
        ReasoningConfig::Effort(_) => ReasoningConfig::Effort(effort),
        budget => budget,
    })
}

fn request_reasoning_from_env(
    model: &str,
    protocol: Option<ProviderProtocol>,
) -> Option<ReasoningConfig> {
    resolve_request_reasoning(
        model,
        protocol,
        std::env::var("KEPIK_REASONING_EFFORT").ok().as_deref(),
    )
}

/// First-party Responses supports more exact model IDs and tiers than a
/// general Responses-compatible endpoint. Never infer support from a prefix.
/// https://developers.openai.com/api/docs/guides/latest-model
/// https://developers.openai.com/api/docs/models/gpt-5.3-codex
pub fn session_effort_levels(
    model: &str,
    protocol: ProviderProtocol,
    direct_responses: bool,
) -> &'static [&'static str] {
    if direct_responses && protocol == ProviderProtocol::OpenAiResponses {
        match model {
            "gpt-6-astra" | "gpt-6-sol" | "gpt-6-luna" | "gpt-6.1-sol" | "gpt-6.1-terra"
            | "gpt-6.2-sol" | "gpt-6.2-astra" | "gpt-6.3-astra" => {
                return &["low", "medium", "high", "xhigh", "max"]
            }
            "gpt-5.2-codex" | "gpt-5.3-codex" | "gpt-5.4" | "gpt-5.4-mini" | "gpt-5.4-nano"
            | "gpt-5.5" => return &["low", "medium", "high", "xhigh"],
            _ => {}
        }
    }
    match crate::provider::verified_peak_reasoning(protocol, model) {
        Some(ReasoningConfig::Effort(_)) => &["low", "medium", "high"],
        _ => &[],
    }
}

/// A session override takes precedence over process policy. Off omits the
/// effort request entirely, leaving the provider free to use its own default.
pub fn session_effort(
    model: &str,
    protocol: ProviderProtocol,
    direct_responses: bool,
    selection: Option<&str>,
) -> Option<ReasoningEffort> {
    let levels = session_effort_levels(model, protocol, direct_responses);
    if levels.is_empty() {
        return None;
    }
    let selected = selection.filter(|s| *s != "default");
    match selected {
        Some("xhigh") if levels.contains(&"xhigh") => Some(ReasoningEffort::XHigh),
        Some("max") if levels.contains(&"max") => Some(ReasoningEffort::Max),
        Some("low" | "medium" | "high" | "off") => parse_reasoning_effort(selected),
        _ => parse_reasoning_effort(std::env::var("KEPIK_REASONING_EFFORT").ok().as_deref()),
    }
}

/// Discrete effort the main chat request would plan for `model` under the
/// process policy. This does not validate request readiness or send anything.
pub fn planned_main_request_effort(model: &str) -> Option<&'static str> {
    match request_reasoning_from_env(model, ProviderClient::default_protocol(model).ok())? {
        ReasoningConfig::Effort(level) => Some(level.wire_name()),
        ReasoningConfig::BudgetTokens(_) | ReasoningConfig::ChatLevel(_) => None,
    }
}

#[cfg(test)]
#[test]
fn planned_reasoning_is_exact_and_route_qualified() {
    use ProviderProtocol::{Anthropic, Gemini, OpenAi, OpenAiResponses};

    assert_eq!(
        resolve_request_reasoning("gpt-6-astra", Some(OpenAiResponses), Some(" medium ")),
        Some(ReasoningConfig::Effort(ReasoningEffort::Medium))
    );
    assert_eq!(
        resolve_request_reasoning("claude-opus-4-6", Some(Anthropic), Some("low")),
        Some(ReasoningConfig::Effort(ReasoningEffort::Low))
    );
    for protocol in [Some(OpenAi), Some(Gemini), Some(Anthropic), None] {
        assert_eq!(
            resolve_request_reasoning("gpt-6-astra", protocol, Some("medium")),
            None
        );
    }
    assert_eq!(
        resolve_request_reasoning("gpt-6-astra", Some(OpenAiResponses), Some("off")),
        None
    );
    for model in ["gemini-4-neon", "gpt-6.2-sol"] {
        for protocol in [OpenAi, OpenAiResponses, Anthropic, Gemini] {
            assert_eq!(resolve_request_reasoning(model, Some(protocol), None), None);
        }
    }
}

/// One `KEPIK_MAX_OUTPUT_TOKENS` value, parsed like Python h152:
/// `0`, empty, negative, non-numeric, and non-integer values mean "no
/// override" (the provider limit applies); a positive value is clamped to at
/// least 256. Never returns `Some(0)`: `RequestOptions` refuses a zero cap.
fn parse_max_output_tokens(raw: &str) -> Option<u64> {
    let value = raw.trim().parse::<i64>().ok()?;
    if value <= 0 {
        return None;
    }
    Some((value as u64).max(256))
}

fn parse_max_output_tokens_value(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .filter(|value| *value > 0)
            .map(|value| value.max(256)),
        Value::String(text) => parse_max_output_tokens(text),
        // Booleans, floats, null, arrays, and objects are not a cap.
        _ => None,
    }
}

/// `settings.json` `KEPIK_MAX_OUTPUT_TOKENS` (settings beat the environment,
/// the same precedence the daemon catalog uses). A missing or unreadable
/// settings file is not an error: the environment then decides.
fn settings_max_output_tokens(kepik_home: &Path) -> Option<u64> {
    let raw = std::fs::read_to_string(kepik_home.join("settings.json")).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    json.get("KEPIK_MAX_OUTPUT_TOKENS")
        .and_then(parse_max_output_tokens_value)
}

/// settings > environment > provider limit (`None`).
fn resolve_max_output_tokens(settings: Option<u64>, environment: Option<&str>) -> Option<u64> {
    settings.or_else(|| environment.and_then(parse_max_output_tokens))
}

/// Keep route defaults and supported overrides unless this exact catalog
/// reports a tighter bound. Chat and stateless Responses pass no explicit
/// output field, even when the catalog reports one. Gemini gets one only when
/// the person set a limit: thinking counts against it.
fn request_output_cap(
    protocol: Option<ProviderProtocol>,
    requested: Option<u64>,
    limits: ModelLimits,
    estimated_input: Option<u64>,
) -> Option<u64> {
    let desired = match protocol {
        Some(ProviderProtocol::Anthropic) => requested.unwrap_or(NATIVE_DEFAULT_OUTPUT_TOKENS),
        Some(ProviderProtocol::OpenAiResponses | ProviderProtocol::Gemini) => requested?,
        _ => return None,
    };
    let mut cap = limits
        .max_output_tokens
        .filter(|limit| *limit != 0)
        .map_or(desired, |limit| desired.min(limit));
    if let (Some(shared), Some(input)) = (limits.context_length, estimated_input) {
        // input_allowance reserves at most a third for output. When the
        // actual adapter would ask for more than fits, reuse the final
        // projection estimate. Keep its 1024-token margin where possible,
        // without cutting into the output share on very small windows.
        let room = shared.saturating_sub(input);
        if room > 0 && cap > room {
            cap = room.saturating_sub(1024).max(room.min(shared / 3)).max(1);
        }
    }
    if cap == desired {
        requested
    } else {
        Some(cap)
    }
}

/// Room to leave for the reply when planning the input. A Gemini request
/// without a limit can use all the output its catalog reports.
fn planned_output(
    protocol: Option<ProviderProtocol>,
    requested: Option<u64>,
    limits: ModelLimits,
) -> Option<u64> {
    request_output_cap(protocol, requested, limits, None).or_else(|| {
        limits
            .max_output_tokens
            .filter(|limit| *limit != 0 && protocol == Some(ProviderProtocol::Gemini))
    })
}

fn finish_reason_name(reason: &FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::Other(_) => "other",
    }
}

/// A project child can inherit write access. Only an explicit reader can
/// follow a failed lookup. The normal spawn gates still enforce its scope.
/// Waiting changes nothing, and the children it waits for already run.
fn independent_reader(call: &ToolCall, host: &dyn ToolHost, subagents: bool) -> bool {
    if call.name == "spawn" {
        return subagents
            && (call.arguments.get("mode").is_none() || call.arguments["mode"] == "ro");
    }
    if call.name == "wait_agent" {
        return subagents;
    }
    EffectsScope::None.admits_name(&call.name)
        || host.extra_descriptors().iter().any(|d| {
            d.name == call.name
                && d.available
                && !d.approval_required
                && d.effect == crate::tools::ToolEffect::ReadOnly
        })
}

/// Chat Completions gateways sometimes number calls as `<tool>_<slot>`
/// starting over in later responses. Such a slot correlates siblings, not
/// the whole turn. The journal and subsequent tool messages use unique
/// engine IDs. Retain every dispatched intent so A -> B -> A cannot replay A.
#[derive(Default)]
struct ProviderSlot {
    numbered: bool,
    intents: HashSet<String>,
}

impl ProviderSlot {
    fn numbered(protocol: ProviderProtocol, call: &crate::provider::ToolCall) -> bool {
        protocol == ProviderProtocol::OpenAi
            && !call.name.is_empty()
            && call.id.rsplit_once('_').is_some_and(|(name, index)| {
                name == call.name && !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit())
            })
    }

    /// A slot can occur in an accepted batch without reaching dispatch.
    /// Its skipped receipt still needs a unique engine ID, but there is
    /// no effect to replay. Opaque IDs remain unique across the turn.
    fn permits(&self, protocol: ProviderProtocol, call: &crate::provider::ToolCall) -> bool {
        self.numbered && Self::numbered(protocol, call) && !self.dispatched(call)
    }

    fn dispatched(&self, call: &crate::provider::ToolCall) -> bool {
        self.intents
            .contains(&crate::tools::model::canonical_intent_fingerprint(
                &call.name,
                &call.arguments,
            ))
    }
}

/// Disposition for a command that needs replanning. Unlike the history
/// ledger, the dispatch boundary also sees pre-launch refusals, lost
/// supervision and old receipts with incomplete fields. Never parse stderr.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandFailure {
    NotStarted,
    Exited,
    Deadline,
    UnknownEffects,
}

impl CommandFailure {
    fn from_result(result: &crate::tools::ToolResult) -> Option<Self> {
        use crate::tools::{ToolErrorKind, ToolStatus};
        if result.name != "exec" {
            return None;
        }
        if !result.executed {
            return matches!(result.status, ToolStatus::Rejected | ToolStatus::Denied)
                .then_some(Self::NotStarted);
        }
        let meta = &result.meta;
        if result.error_kind == Some(ToolErrorKind::Timeout) && meta["timed_out"] == true {
            return Some(Self::Deadline);
        }
        if meta["supervision_failed"] == true {
            return Some(Self::UnknownEffects);
        }
        if matches!(result.status, ToolStatus::Failed | ToolStatus::Uncertain)
            && meta["exit_code"].as_i64().is_some_and(|code| code != 0)
            && meta["benign_exit"] != true
            && meta["cancelled"] != true
            && meta["timed_out"] != true
            && meta["cancelled_after_action"] != true
        {
            return Some(
                if result.status == ToolStatus::Failed
                    && meta["cancelled"] == false
                    && meta["timed_out"] == false
                {
                    Self::Exited
                } else {
                    Self::UnknownEffects
                },
            );
        }
        None
    }
}

/// Only the process supervisor sees the separate stderr stream, file
/// observations and termination state. A command name cannot establish a
/// benign search miss. Use the same typed outcome for dispatch and replay.
///
/// An unknown file postcondition does not erase a known process failure.
/// Stop the batch without changing the receipt or inferring anything from logs.
///
/// A remote failure aborts the batch unless the runtime qualified its
/// target read-only (`remote_read_only` meta on an `mcp_call`/`mcp_search`
/// result: an operator-configured server's complete, unambiguous MCP
/// `readOnlyHint`, or the catalog search itself, which only lists). Fixed
/// batch arguments guarantee independence of arguments, not of effects —
/// an unqualified remote tool may have partially mutated remote state, so
/// its failure still forces a replan, exactly like a local failure (a
/// missing workspace file, a non-zero or timed-out command). Qualification
/// covers remote-effect uncertainty only; it does not prove logical
/// independence when a remote check was a precondition for a local change.
fn aborts_tool_batch(result: &crate::tools::ToolResult) -> bool {
    use crate::tools::{ToolErrorKind, ToolStatus};
    // An uncertain remote call outcome (receipt persistence failure, a
    // prior action in doubt, an unknown dispatch) escapes every other
    // guard below, including `!executed`: a possibly-engaged remote
    // mutation must stop the batch before any following effect.
    if result.name == "mcp_call" && result.status == ToolStatus::Uncertain {
        return true;
    }
    // A recovered MCP failure whose `executed` flag (and possibly
    // `error_kind`) was lost or mistyped reconstructs as executed=false;
    // that incoherence must not slip past the early return below and let
    // siblings proceed. A genuine local refusal is Rejected, never Failed.
    if result.name == "mcp_call" && result.status == ToolStatus::Failed && !result.executed {
        return true;
    }
    if CommandFailure::from_result(result).is_some() {
        return true;
    }
    if !result.executed
        || matches!(
            result.error_kind,
            Some(
                ToolErrorKind::Arguments
                    | ToolErrorKind::Permission
                    | ToolErrorKind::Approval
                    | ToolErrorKind::Constraint
            )
        )
    {
        return false;
    }
    // Two distinct qualified paths: mcp_search is intrinsic (listing only,
    // no dispatch state); mcp_call additionally requires a correlated,
    // valid remote response (dispatch == responded).
    let qualified_search = result.name == "mcp_search"
        && result.error_kind == Some(ToolErrorKind::Network)
        && result.meta["remote_read_only"] == true;
    let qualified_call = result.name == "mcp_call"
        && result.error_kind == Some(ToolErrorKind::Network)
        && result.meta["remote_read_only"] == true
        && result.meta["remote_dispatch"] == "responded";
    if qualified_search || qualified_call {
        return false;
    }
    result.status == ToolStatus::Failed
}

/// P4 (note-ownership) — the announcement policy: the engine-emitted notes a
/// capability-view transition produces. Pure and total. `previous` is the view
/// observed at the prior iteration boundary (`None` before the first), and
/// `current` is the view now. All announcements are ENGINE-emitted (never a
/// model tool call); none of them changes the request shape.
fn capability_notes(previous: Option<&View>, current: &View, model: &str) -> Vec<String> {
    match (previous, current) {
        // Fenced start: the turn begins unmeasured, so the engine announces
        // the probe (Python oracle loop.py:620). Measured starts are silent.
        (None, View::Fenced) => vec![format!("probing {model} capabilities…")],
        // Mid-turn upgrade: a measured profile leaving fenced probing. With
        // native tools explicitly unavailable it stays fenced (Python parity
        // core.py:1141-1143); otherwise it upgrades and announces, while
        // vision stays held — media commands withheld — until vision is
        // measured true.
        (Some(View::Fenced), View::Measured(profile)) => {
            if profile.native_tools == Some(false) {
                vec![format!("{model} probed native-toolless — staying fenced")]
            } else {
                let mut notes = vec![format!(
                    "{model} capabilities measured — leaving fenced probing"
                )];
                if profile.vision != Some(true) {
                    notes.push(format!(
                        "{model} vision not measured — media commands withheld"
                    ));
                }
                notes
            }
        }
        // No transition to announce: a measured start, an unchanged view, a
        // re-fence, or a downgrade.
        _ => Vec::new(),
    }
}

fn active_turn_change_set(events: &[crate::journal::JournalEvent]) -> crate::quality::ChangeSet {
    let start = events
        .iter()
        .rposition(|event| event.kind() == Some("turn_end"))
        .map_or(0, |index| index + 1);
    let mut changes = crate::quality::ChangeSet::from_journal_events(&events[start..]);
    if !changes.is_empty() && start > 0 {
        let prior = crate::quality::ChangeSet::from_journal_events(&events[..start]);
        if !prior.uncertain_paths.is_empty() {
            changes.uncertain_paths.extend(prior.uncertain_paths);
            changes.protected_touches.extend(prior.protected_touches);
            changes.protected_touches.sort();
            changes.protected_touches.dedup();
        }
    }
    changes
}

/// Read up to the last `max_bytes` bytes of a settled exec output artifact
/// when the model-facing excerpt was truncated. Returns `None` if the path
/// cannot be read as a regular non-empty file so callers fall back cleanly.
fn read_output_tail(path: &Path, max_bytes: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let max_u64 = max_bytes as u64;
    let start = len.saturating_sub(max_u64);
    if start > 0 {
        file.seek(SeekFrom::Start(start)).ok()?;
    }
    let mut buf = Vec::with_capacity(len.min(max_u64) as usize);
    file.take(max_u64).read_to_end(&mut buf).ok()?;
    if buf.is_empty() {
        return None;
    }
    let mut skip = 0;
    if start > 0 {
        while skip < buf.len().min(3) && (buf[skip] & 0b1100_0000) == 0b1000_0000 {
            skip += 1;
        }
    }
    if skip >= buf.len() {
        return None;
    }
    Some(String::from_utf8_lossy(&buf[skip..]).into_owned())
}

/// Play validates and projects the same refreshed rows without copying the
/// entire journal (including large stream payloads) into a second transcript.
fn continuation_messages<E: RecoveryRecord>(
    rows: &[E],
    expected: &str,
) -> Option<Vec<ChatMessage>> {
    let end = rows.iter().rev().find(|r| r.kind() == Some("turn_end"))?;
    if expected.is_empty()
        || end.get("turn_id").and_then(Value::as_str) != Some(expected)
        || !matches!(
            end.get("reason").and_then(Value::as_str),
            Some("interrupted" | "cancelled" | "error" | "budget")
        )
        || !rows.iter().any(|r| r.kind() == Some("user"))
        || !resume::dangling_actions(rows).is_empty()
    {
        return None;
    }
    Some(project_messages(rows))
}

pub(crate) fn project_messages<E: RecoveryRecord>(events: &[E]) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    let mut batched_call_ids = HashSet::new();
    for event in events {
        match event.kind() {
            Some("subagent_message")
                if event.get("direction").and_then(serde_json::Value::as_str)
                    == Some("received") =>
            {
                if let (Some(from), Some(text)) = (
                    event.get("from_name").and_then(serde_json::Value::as_str),
                    event.get("text").and_then(serde_json::Value::as_str),
                ) {
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content: subagent_messages::quoted(from, text),
                        ..Default::default()
                    });
                }
            }
            Some("user") => {
                let text = event
                    .get("provider_text")
                    .or_else(|| event.get("text"))
                    .and_then(serde_json::Value::as_str);
                let media = event
                    .get("media")
                    .filter(
                        |value| matches!(value, serde_json::Value::Array(arr) if !arr.is_empty()),
                    )
                    .map(crate::provider::media_from_projection_value)
                    .filter(|parts| !parts.is_empty());
                let has_attachments = event
                    .get("attachments")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|arr| !arr.is_empty());
                if text.is_some() || media.is_some() || has_attachments {
                    let raw_text = text.unwrap_or_default();
                    let content =
                        if raw_text.trim().is_empty() && (media.is_some() || has_attachments) {
                            "Please inspect the attached file(s).".into()
                        } else {
                            raw_text.into()
                        };
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content,
                        tool_call_id: None,
                        tool_calls: None,
                        media,
                        ..Default::default()
                    });
                }
            }
            Some("assistant") => {
                let text = event
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let tool_calls = event
                    .get("tool_calls")
                    .and_then(serde_json::Value::as_array)
                    .map(|calls| {
                        calls
                            .iter()
                            .filter_map(|call| {
                                Some(ChatToolCall {
                                    id: call.get("id")?.as_str()?.to_owned(),
                                    name: call.get("name")?.as_str()?.to_owned(),
                                    arguments: call.get("arguments")?.clone(),
                                })
                            })
                            .collect::<Vec<_>>()
                    })
                    .filter(|calls| !calls.is_empty());
                if let Some(calls) = &tool_calls {
                    batched_call_ids.extend(calls.iter().map(|call| call.id.clone()));
                }
                let honesty_qualified = event
                    .get("honesty_qualified")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true);
                if honesty_qualified && tool_calls.is_none() {
                    if let Some(last) = messages
                        .last_mut()
                        .filter(|msg| msg.role == "assistant" && msg.tool_calls.is_none())
                    {
                        last.content = text.into();
                        continue;
                    }
                }
                if !text.is_empty() || tool_calls.is_some() {
                    messages.push(ChatMessage {
                        role: "assistant".into(),
                        content: text.into(),
                        tool_call_id: None,
                        tool_calls,
                        ..Default::default()
                    });
                }
            }
            Some("action") => {
                let Some(id) = event.get("call_id").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                if batched_call_ids.contains(id) {
                    continue;
                }
                let Some(name) = event
                    .get("tool")
                    .or_else(|| event.get("name"))
                    .and_then(serde_json::Value::as_str)
                else {
                    continue;
                };
                let arguments = event
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: String::new(),
                    tool_call_id: None,
                    tool_calls: Some(vec![ChatToolCall {
                        id: id.into(),
                        name: name.into(),
                        arguments,
                    }]),
                    ..Default::default()
                });
            }
            Some("tool_result") => {
                let call_id = event
                    .get("call_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let tool_name = event
                    .get("tool")
                    .or_else(|| event.get("name"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned);
                let text = event
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if call_id.is_some() {
                    messages.push(ChatMessage {
                        role: "tool".into(),
                        content: text.into(),
                        tool_call_id: call_id,
                        tool_name,
                        tool_calls: None,
                        ..Default::default()
                    });
                }
            }
            _ => {}
        }
    }

    // H3: a dangling action (an `action` row whose call_id has no later
    // `tool_result`) becomes an uncertain receipt in the MODEL VIEW ONLY. The
    // synthesis is appended after the assistant that finalized the batch, the
    // journal keeps the dangling `action` untouched, and no durable
    // `tool_result` is fabricated (the exact opposite of the Python synthetic
    // row; the named H5 intentional difference stays honest). Dedup by
    // call_id: a repeated action for one dangling id is one fact restated.
    let mut synthesized = HashSet::new();
    for call_id in crate::engine::resume::dangling_actions(events) {
        if !synthesized.insert(call_id.clone()) {
            continue;
        }
        // Use the action row's recorded tool name for the pinned text.
        let name = events
            .iter()
            .rev()
            .find(|event| {
                event.kind() == Some("action")
                    && event.get("call_id").and_then(serde_json::Value::as_str) == Some(&call_id)
            })
            .and_then(|event| {
                event
                    .get("tool")
                    .or_else(|| event.get("name"))
                    .and_then(serde_json::Value::as_str)
            })
            .unwrap_or("unknown");
        messages.push(ChatMessage {
            role: "tool".into(),
            content: crate::engine::resume::uncertain_receipt_text(name, &call_id),
            tool_call_id: Some(call_id),
            tool_name: Some(name.to_owned()),
            tool_calls: None,
            ..Default::default()
        });
    }
    messages
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::journal::Journal;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn play_borrows_both_journals_and_keeps_the_owned_projection_and_guards() {
        let home = tempdir().unwrap();
        let flat = Journal::new(home.path(), "play-flat").unwrap();
        let native =
            NativeJournal::create_session(home.path(), "play-native", Default::default()).unwrap();
        for mut journal in [SessionJournal::Flat(flat), SessionJournal::Native(native)] {
            let project = |journal: &SessionJournal, expected: &str| match journal {
                SessionJournal::Flat(j) => continuation_messages(j.events(), expected),
                SessionJournal::Native(j) => continuation_messages(j.events(), expected),
            };
            journal
                .emit("turn_end", json!({"turn_id":"empty","reason":"error"}))
                .unwrap();
            assert!(project(&journal, "empty").is_none());
            for (kind, fields) in [
                ("turn_start", json!({"turn_id":"t"})),
                (
                    "user",
                    json!({"text":"Inspect","provider_text":"Inspect these notes."}),
                ),
                ("stream_text", json!({"text":"x".repeat(8192)})),
                (
                    "action",
                    json!({"call_id":"c","name":"read","arguments":{"path":"notes"}}),
                ),
                ("tool_result", json!({"call_id":"c","text":"evidence"})),
                ("user", json!({"steer":true,"text":"Keep it short."})),
                ("turn_end", json!({"turn_id":"t","reason":"interrupted"})),
            ] {
                journal.emit(kind, fields).unwrap();
            }
            let prior = project_messages(&journal.read_all().unwrap());
            assert_eq!(prior.len(), 4);
            assert_eq!(project(&journal, "t"), Some(prior));
            assert!(project(&journal, "empty").is_none());
            journal
                .emit("turn_end", json!({"turn_id":"done","reason":"done"}))
                .unwrap();
            assert!(project(&journal, "done").is_none());
            assert!(project(&journal, "t").is_none());
            journal
                .emit("action", json!({"call_id":"open","name":"edit"}))
                .unwrap();
            journal
                .emit("turn_end", json!({"turn_id":"last","reason":"error"}))
                .unwrap();
            assert!(project(&journal, "last").is_none());
        }
    }

    #[test]
    fn replay_projection_preserves_batch_order_steering_and_artifacts() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "projection").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"inspect"}))
            .unwrap();
        journal
            .emit(
                "assistant",
                serde_json::json!({
                    "text":"thinking answer",
                    "thinking":"reason",
                    "thinking_signature":"sig",
                    "tool_calls":[
                        {"id":"a","name":"read","arguments":{"path":"a.txt"}},
                        {"id":"b","name":"read","arguments":{"path":"b.txt"}}
                    ]
                }),
            )
            .unwrap();
        journal
            .emit(
                "tool_result",
                serde_json::json!({"call_id":"a","text":"a result","status":"succeeded"}),
            )
            .unwrap();
        journal
            .emit(
                "tool_result",
                serde_json::json!({"call_id":"b","text":"b result","status":"succeeded"}),
            )
            .unwrap();
        journal
            .emit(
                "user",
                serde_json::json!({"text":"steer","steer":true,"steer_qid":"q1"}),
            )
            .unwrap();
        let messages = project_messages(&journal.read_all().unwrap());
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].tool_calls.as_ref().unwrap().len(), 2);
        assert_eq!(messages[1].tool_calls.as_ref().unwrap()[0].id, "a");
        assert_eq!(messages[1].tool_calls.as_ref().unwrap()[1].id, "b");
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("a"));
        assert_eq!(messages[3].tool_call_id.as_deref(), Some("b"));
        assert_eq!(messages[4].content, "steer");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeamOutcome {
    /// At least one item was claimed and delivered.
    Injected,
    /// Nothing was claimable (empty queue, or an edit/cancel race emptied
    /// it between the pending hint and the claim).
    Empty,
    /// A stop request was observed before a claim; nothing more is claimed.
    Cancelled,
}

/// M8a: what the completion-review hook tells the turn loop to do
/// (`loop.py:1022-1045`).
enum ReviewFlow {
    /// `needs_work` without asks_user: respin the same turn (requests and
    /// budget axes continuous; the review cap prevents an infinite loop).
    /// Carry a bounded hint only into the next request.
    Continue(String),
    /// End the turn with this stop reason (`done`/`blocked`/`unverified`).
    End(&'static str),
    /// The parent cancellation won the review scope: the CALLER runs the
    /// standard cancellation terminal (scoped cancel: the policy call aborts,
    /// it never cancels the parent itself).
    Cancel,
}

/// Outcome of the shared provider retry decision.
enum RetryDisposition {
    /// The retry was claimed, journaled, and its backoff slept; re-issue.
    Retry,
    /// The budget or the effect-intent guard refused another attempt.
    Terminal,
    /// A stop request won during the backoff; nothing more is requested.
    Cancelled,
}

/// Turn-scoped assistant text ownership (contract B1).
///
/// `observed` is the whole-turn accumulator: observer-only, it feeds
/// `AssistantCommitted` (the TUI replaces its live text with it) and is never
/// journaled by a cancel or fail path. `salvage` holds only the text streamed
/// since the last durable assistant commit; it is what a cancel/fail terminal
/// may journal as a partial assistant. `committed` records whether any
/// text-bearing assistant of this turn is already durable.
#[derive(Debug, Default)]
struct TurnText {
    observed: String,
    salvage: String,
    committed: bool,
}

impl TurnText {
    fn push(&mut self, text: &str) {
        self.observed.push_str(text);
        self.salvage.push_str(text);
    }

    /// Only a claimed retry replaces this attempt. Earlier tool narration
    /// stays in the cumulative commit, and a terminal failure keeps salvage.
    fn rewind_attempt(&mut self, (observed, salvage): (usize, usize)) {
        self.observed.truncate(observed);
        self.salvage.truncate(salvage);
    }

    /// Call immediately after a durable assistant emit that journaled exactly
    /// the current salvage: that text must never be appended a second time.
    fn commit(&mut self) {
        if !self.salvage.is_empty() {
            self.committed = true;
        }
        self.salvage.clear();
    }

    /// `preserved` vocabulary for an interrupted terminal: the turn keeps an
    /// assistant message if one is already durable or the salvage is about to
    /// be journaled.
    fn preserved(&self) -> Vec<String> {
        if self.committed || !self.salvage.is_empty() {
            vec!["assistant_message".into()]
        } else {
            Vec::new()
        }
    }
}

/// Provider facts observed since the last durable assistant commit (contract
/// B4). Mirrors the `TurnText` commit discipline: the buffer is cleared at every
/// durable success commit so a later cancel/error terminal never re-journals
/// facts that are already authoritative. Retries restore the pre-attempt
/// snapshot, so this buffer also supplies request-local usage to success rows.
///
/// Retention policy (M1): artifacts are typed `NotRetained` envelopes — identity,
/// canonical digest and lifecycle only; raw provider bytes are NEVER journaled
/// (`raw: None`). `finish_metadata` is carried as a field whenever a terminal is
/// emitted, but is not itself an emission trigger: a finish-metadata-only terminal
/// (discarded-batch message-stop, EOF/abnormal-finish error) stays unretained
/// pending the M7 terminal-FSM slice, pinned by the existing engine regressions.
#[derive(Debug, Default, Clone)]
struct TerminalFacts {
    thinking: String,
    usage: Option<crate::provider::Usage>,
    finish_metadata: Option<Value>,
    artifacts: Vec<kepik_types::ProviderArtifact>,
}

impl TerminalFacts {
    /// A terminal assistant is emitted iff salvage text exists or a retained
    /// fact (thinking / usage / artifact) is known. Usage-only terminals are
    /// therefore journaled rather than silently dropped (contract B4).
    fn has_retained_fact(&self) -> bool {
        !self.thinking.is_empty() || self.usage.is_some() || !self.artifacts.is_empty()
    }

    /// Call immediately after a durable success assistant emit: these facts are
    /// now authoritative and must never be appended a second time by a terminal.
    fn commit(&mut self) {
        *self = Self::default();
    }
}

/// B4(b3) — one attempt's token tally.
///
/// Provider usage frames differ by route: OpenAI/Gemini report a cumulative
/// `total_tokens`, while Anthropic splits input (`message_start`) and output
/// (`message_delta`) across frames. Taking per-dimension maxima and then the
/// larger of `total` and `prompt + completion` counts each dimension once and
/// never double-counts a cumulative frame. A route that reports nothing stays
/// at zero: usage is never estimated.
#[derive(Debug, Default)]
struct TokenTally {
    prompt: u64,
    completion: u64,
    total: u64,
}

impl TokenTally {
    fn observe(&mut self, usage: &crate::provider::Usage) -> u64 {
        self.prompt = self.prompt.max(usage.prompt_tokens.unwrap_or(0));
        self.completion = self.completion.max(usage.completion_tokens.unwrap_or(0));
        self.total = self.total.max(usage.total_tokens.unwrap_or(0));
        self.total.max(self.prompt.saturating_add(self.completion))
    }
}

/// Observed usage for a journal or a turn. Count one receipt per request
/// and one disjoint journal range per child. Neither assistant snapshots
/// nor running subagent progress are additional charges.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ObservedUsageTotals {
    /// An absent count is unknown. A reported zero remains explicit.
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// Terminal provider_done and context_review receipts, even without usage.
    pub requests: u64,
    /// Distinct witnessed attempts, including errors and interruptions.
    pub attempts: u64,
    /// Attempts with valid context usage, including partial stream samples.
    pub observations: u64,
    pub partial: bool,
}

impl ObservedUsageTotals {
    fn merge(&mut self, other: Self) {
        fn add(total: &mut Option<u64>, next: Option<u64>) {
            if let Some(value) = next {
                *total = Some(total.unwrap_or_default().saturating_add(value));
            }
        }
        // Cache reporting can be consistently absent across a route.
        self.partial |= other.partial
            || (self.observations > 0
                && other.observations > 0
                && self.cache_read_tokens.is_some() != other.cache_read_tokens.is_some());
        add(&mut self.input_tokens, other.input_tokens);
        add(&mut self.output_tokens, other.output_tokens);
        add(&mut self.cache_read_tokens, other.cache_read_tokens);
        self.requests = self.requests.saturating_add(other.requests);
        self.attempts = self.attempts.saturating_add(other.attempts);
        self.observations = self.observations.saturating_add(other.observations);
    }

    fn observe(&mut self, usage: &ContextUsage, cache_read_tokens: Option<u64>) {
        self.merge(Self {
            input_tokens: Some(u64::try_from(usage.total_input_tokens()).unwrap_or(u64::MAX)),
            output_tokens: usage.output_tokens,
            cache_read_tokens,
            observations: 1,
            partial: usage.output_tokens.is_none(),
            ..Self::default()
        });
    }
}

/// Half-open positions in the child's own journal. Play can reuse a handle,
/// call ID and session while appending a new span of work.
#[derive(serde::Serialize, serde::Deserialize)]
struct ChildUsage {
    begin: usize,
    end: usize,
    #[serde(flatten)]
    totals: ObservedUsageTotals,
}

pub fn observed_journal_usage(events: &[crate::journal::JournalEvent]) -> ObservedUsageTotals {
    observed_usage(events.iter().map(|event| &event.fields))
}

pub fn observed_usage_totals(events: &[Value]) -> ObservedUsageTotals {
    observed_usage(events.iter().filter_map(Value::as_object))
}

fn observed_usage<'a>(
    events: impl Iterator<Item = &'a serde_json::Map<String, Value>>,
) -> ObservedUsageTotals {
    let mut totals = ObservedUsageTotals::default();
    // Forks retain the original request evidence for context sizing. Only
    // skip that prefix for accounting. A subagent starts with its own work
    // and a project continuation copies dialogue without provider receipts.
    let mut events = events.peekable();
    if let Some(meta) = events.peek().filter(|row| {
        row.get("kind").and_then(Value::as_str) == Some("meta")
            && row.get("parent").is_some_and(Value::is_string)
            && row.get("continued_from") != row.get("parent")
            && (row.contains_key("forked_event_count")
                || row.get("subagent") != Some(&Value::Bool(true)))
    }) {
        let copied = meta
            .get("forked_event_count")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());
        // Consume the header and exactly the copied rows. Legacy forks
        // without a boundary cannot attribute a request to either session.
        if copied.is_none_or(|n| events.nth(n).is_none()) {
            totals.partial = true;
            return totals;
        }
    }
    let mut children = ObservedUsageTotals::default();
    let mut open_children = HashSet::new();
    let mut ranges = std::collections::BTreeMap::new();
    let mut done_ids = HashSet::new();
    let mut attempt_ids = HashSet::new();
    let mut usage_rows = 0_u64;
    for event in events {
        let kind = event.get("kind").and_then(Value::as_str);
        let id = event.get("request_id").and_then(Value::as_str);
        match kind {
            Some("provider_request" | "provider_error" | "provider_cancelled") => {
                if let Some(id) = id {
                    attempt_ids.insert(id);
                } else {
                    totals.partial = true;
                }
                totals.partial |= kind == Some("provider_cancelled");
            }
            Some("provider_done" | "context_review") => {
                if let Some(id) = id {
                    attempt_ids.insert(id);
                    if !done_ids.insert(id) {
                        continue;
                    }
                } else {
                    // Older anonymous receipts still carry usable dimensions.
                    totals.attempts += 1;
                    totals.partial = true;
                }
                totals.requests += 1;
                if event.contains_key("usage") {
                    usage_rows += 1;
                }
                let cached = event
                    .get("usage")
                    .and_then(|usage| usage.get("cache_read_tokens"))
                    .and_then(Value::as_u64);
                if let Some(usage) = event
                    .get("context_usage")
                    .and_then(|raw| serde_json::from_value::<ContextUsage>(raw.clone()).ok())
                {
                    totals.observe(&usage, cached);
                } else {
                    // Legacy receipts may carry a cache counter without a
                    // valid input split. It does not establish an observation.
                    totals.merge(ObservedUsageTotals {
                        cache_read_tokens: cached,
                        partial: true,
                        ..ObservedUsageTotals::default()
                    });
                }
                totals.partial |= event.get("usage_suppressed") == Some(&Value::Bool(true))
                    || (kind == Some("context_review")
                        && matches!(
                            event.get("action").and_then(Value::as_str),
                            Some(
                                "cancelled"
                                    | "timeout"
                                    | "provider_error"
                                    | "protocol_error"
                                    | "incomplete"
                                    | "missing_done"
                                    | "output_too_large"
                            )
                        ));
            }
            Some("subagent_spawn" | "subagent_finish") => {
                let Some(child) = event
                    .get("child_session_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    totals.partial = true;
                    continue;
                };
                if kind == Some("subagent_spawn") {
                    totals.partial |= !open_children.insert(child);
                    continue;
                }
                open_children.remove(child);
                let Some(ChildUsage {
                    begin,
                    end,
                    totals: usage,
                }) = event
                    .get("child_usage")
                    .and_then(|raw| serde_json::from_value(raw.clone()).ok())
                else {
                    // Legacy finish rows lack split counters and a replay key.
                    totals.partial = true;
                    continue;
                };
                if begin >= end
                    || usage.requests > usage.attempts
                    || usage.observations > usage.attempts
                    || (usage.observations > 0) != usage.input_tokens.is_some()
                    || (usage.observations == 0 && usage.output_tokens.is_some())
                    || (usage.observations == usage.attempts
                        && usage.cache_read_tokens > usage.input_tokens)
                {
                    totals.partial = true;
                    continue;
                }
                // Accepted ranges are disjoint, so only the last range
                // starting before end can intersect this one.
                if let Some((&(sid, start), &(stop, previous))) =
                    ranges.range(..(child, end)).next_back()
                {
                    if sid == child && stop > begin {
                        totals.partial |= (start, stop, previous) != (begin, end, usage);
                        continue;
                    }
                }
                ranges.insert((child, begin), (end, usage));
                children.partial |= usage.attempts > usage.observations
                    || usage.attempts > usage.requests
                    || (usage.observations > 0 && usage.output_tokens.is_none());
                children.merge(usage);
            }
            Some("review_cancelled") => totals.partial = true,
            Some("review") => {
                // A local gate refusal made no remote call. Other quality
                // reviews have no per-attempt receipts.
                totals.partial |= event.get("review_error").and_then(Value::as_str)
                    != Some(review::CONTEXT_GATE_ERROR);
            }
            _ => {}
        }
    }
    totals.attempts += attempt_ids.len() as u64;
    totals.partial |= totals.attempts > totals.requests
        || !open_children.is_empty()
        || (usage_rows > 0 && usage_rows < totals.requests);
    totals.merge(children);
    totals
}

/// Explicit per-request artifact cap (contract B4 / M1 retention policy). Beyond
/// the cap, accumulation stops and ONE overflow marker envelope records how many
/// further artifacts were dropped — never a silent drop.
const MAX_PROVIDER_ARTIFACTS_PER_REQUEST: usize = 4096;

/// Canonical JSON bytes: object keys sorted recursively. The workspace enables
/// `serde_json/preserve_order`, so `to_vec` alone would hash WIRE key order; the
/// artifact digest must be stable under key reordering, so canonicalize first.
fn canonical_json_bytes(value: &Value) -> Vec<u8> {
    fn sort_keys(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let sorted: std::collections::BTreeMap<String, Value> = map
                    .iter()
                    .map(|(key, child)| (key.clone(), sort_keys(child)))
                    .collect();
                Value::Object(sorted.into_iter().collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_vec(&sort_keys(value)).expect("canonical JSON is serializable")
}

/// `sha256:{hex}` over the canonical JSON form of the raw artifact value.
fn canonical_artifact_digest(raw: &Value) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{:x}", Sha256::digest(canonical_json_bytes(raw)))
}

/// Build a typed `NotRetained` provider-artifact envelope. Deterministic identity
/// (`{request_id}:a{ordinal}`), provider/route from the resolved request protocol,
/// canonical digest, and `raw: None` — no provider bytes enter the journal.
/// Binding/usage/terminal envelope mapping is M3 work and stays `None` here.
fn provider_artifact_envelope(
    model: &str,
    raw: &Value,
    request_id: &str,
    protocol: ProviderProtocol,
    ordinal: usize,
) -> kepik_types::ProviderArtifact {
    let (provider, route) = match protocol {
        ProviderProtocol::OpenAi => ("openai", "chat_completions"),
        ProviderProtocol::OpenAiResponses => ("openai", "responses"),
        ProviderProtocol::Anthropic => ("anthropic", "messages"),
        ProviderProtocol::Gemini => ("gemini", "stream_generate_content"),
    };
    let mut identity_extra = std::collections::BTreeMap::new();
    if let Some(item_id) = raw
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        identity_extra.insert("provider_item_id".into(), serde_json::json!(item_id));
    }
    kepik_types::ProviderArtifact {
        schema_version: kepik_types::PROVIDER_ARTIFACT_SCHEMA_VERSION,
        identity: kepik_types::ProviderArtifactIdentity {
            artifact_id: format!("{request_id}:a{ordinal}"),
            provider: provider.into(),
            route: route.into(),
            model: model.to_string(),
            request_id: Some(request_id.to_string()),
            response_id: None,
            extra: identity_extra,
        },
        lifecycle: kepik_types::ProviderArtifactLifecycle::NotRetained,
        replay: kepik_types::ProviderArtifactReplayDisposition::Never,
        digest: canonical_artifact_digest(raw),
        binding: None,
        raw: None,
        usage: None,
        terminal: None,
        extra: std::collections::BTreeMap::new(),
    }
}

/// Accumulate one observed artifact into the per-commit buffer, enforcing the
/// explicit overflow cap. The first `MAX_PROVIDER_ARTIFACTS_PER_REQUEST` artifacts
/// become envelopes; the next appends ONE marker (digest of the first overflowing
/// value) whose `overflow_count` is updated in place for every further drop.
fn accumulate_provider_artifact(
    model: &str,
    facts: &mut TerminalFacts,
    raw: &Value,
    request_id: &str,
    protocol: ProviderProtocol,
    ordinal: &mut usize,
) {
    if facts.artifacts.len() < MAX_PROVIDER_ARTIFACTS_PER_REQUEST {
        let envelope = provider_artifact_envelope(model, raw, request_id, protocol, *ordinal);
        *ordinal += 1;
        facts.artifacts.push(envelope);
        return;
    }
    if let Some(last) = facts.artifacts.last_mut() {
        if last.extra.get("overflow_marker").and_then(Value::as_bool) == Some(true) {
            let count = last
                .extra
                .get("overflow_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            last.extra
                .insert("overflow_count".into(), serde_json::json!(count + 1));
            return;
        }
    }
    let mut marker = provider_artifact_envelope(
        model,
        raw,
        request_id,
        protocol,
        MAX_PROVIDER_ARTIFACTS_PER_REQUEST,
    );
    marker
        .extra
        .insert("overflow_marker".into(), serde_json::json!(true));
    marker
        .extra
        .insert("overflow_count".into(), serde_json::json!(1));
    facts.artifacts.push(marker);
}

/// Fixed-schema terminal assistant (contract B4): cancel and error terminals
/// carry the SAME nine keys so no metadata fact is silently dropped and the two
/// paths agree on field vocabulary. `interrupted` distinguishes cancel (true)
/// from error (false); absent facts are null/empty, never omitted.
fn terminal_assistant_fields(
    text: &str,
    turn_id: &str,
    interrupted: bool,
    facts: &TerminalFacts,
) -> Value {
    serde_json::json!({
        "text": text,
        "turn_id": turn_id,
        "partial": true,
        "interrupted": interrupted,
        "thinking": facts.thinking,
        "thinking_signature": null,
        "usage": facts.usage,
        "finish_metadata": facts.finish_metadata,
        "provider_artifacts": facts.artifacts,
    })
}

pub struct Engine {
    client: ProviderClient,
    journal: SessionJournal,
    // Absent for dialogue without a project. No fallback to the process cwd.
    workspace_files: Option<FsTool>,
    tool_host: Box<dyn ToolHost>,
    model: String,
    messages: Vec<ChatMessage>,
    /// Local queue returned by [`Engine::steering_queue`]. It is the claim
    /// port unless [`Engine::with_steering_port`] installed another one.
    steering: SteeringQueue,
    /// The only steering claim authority this engine consults.
    steering_port: SharedSteeringPort,
    test_budget: Option<TurnBudget>,
    /// F6a3: the context spine (`KEPIK_CONTEXT_SPINE`). `None` = OFF (the
    /// legacy route keeps today's bytes); `Some` = the shared assembly
    /// pipeline used once per iteration, never inside the daemon's
    /// `spawn_turn_task`.
    context_spine: Option<SharedContextPipeline>,
    /// H3 RED-test-4 mirror of the live per-turn [`RetryBudget`] (D1: the
    /// assertion reshaped to `remaining()`, not `remaining_billed()`). Set at
    /// `run_turn_loop` entry and updated on every claim, so the test getter
    /// reads the budget the turn actually uses — never a separate copy.
    #[cfg(test)]
    turn_retry_budget: Option<RetryBudget>,
    /// `KEPIK_HOME` for the flat journal, used to resolve `settings.json`
    /// request settings (`KEPIK_MAX_OUTPUT_TOKENS`). `None` for native
    /// journals: the native constructor deliberately selects no KEPIK_HOME,
    /// so native turns fall back to the process environment.
    settings_home: Option<std::path::PathBuf>,
    /// P4 (note-ownership): per-endpoint capability store, ADDITIVE and
    /// `None` in every production constructor — an engine without a store
    /// keeps the pre-P4 shape (no note rows, no capability stamp,
    /// byte-identical journals; P3 handles daemon-side store wiring). With a
    /// store, note announcement rows/events and the additive `"capability"`
    /// stamp on `provider_request` rows fire. READ-ONLY consumer: the probe
    /// layer lands in a later lane and no probe symbol ever appears in an
    /// engine module.
    caps: Option<Arc<CapabilityStore>>,
    /// Test-only probe for the steering seams (contract B5): called with
    /// `(seam, None)` just before the cancellation check that guards each
    /// claim, and with `(seam, Some(qid))` after each claimed item is fully
    /// journaled.
    #[cfg(test)]
    seam_hook: Option<SeamHook>,
    /// M8a completion review. Constructor-injected and DEFAULT OFF in every
    /// constructor: a turn never bills a review unless a boundary (daemon or
    /// CLI, not this crate) opts in. Python's review is default-ON; the
    /// inversion is a recorded intentional difference.
    review: review::ReviewConfig,
    /// Immutable snapshot for the selected route. The daemon owns discovery.
    /// No re-probe during retries or in a child task.
    model_limits: ModelLimits,
    /// Explicit effects scope this engine advertises. Defaults to
    /// [`EffectsScope::None`] (read only) in every production constructor; the
    /// trusted daemon boundary may opt into [`EffectsScope::WriteEdit`] only
    /// after constructing a host that enforces exactly that scope.
    effects_scope: EffectsScope,
    /// B4(b1): the daemon-resolved `KEPIK_SUBAGENTS` advertisement gate.
    /// DEFAULT `false` in every constructor; `kepik-core` never reads the
    /// environment for this decision. With it ON the engine advertises and
    /// executes `spawn` (B4(b2)).
    subagents: bool,
    /// Advisory handoffs are enabled explicitly at the product boundary.
    model_compaction: bool,
    session_skills: Option<crate::SkillCatalog>,
    /// B4(b2): how many levels of delegation this engine already is. A child
    /// engine is `parent + 1`; `resolve_spawn` refuses at depth 2. The product
    /// boundary constructs roots at 0 and never reads this from the
    /// environment.
    subagent_depth: u8,
    /// Only a validated, versioned child assignment selects a working method.
    child_method: subagents::ChildMethod,
    /// Present only on participants of one active read-only sibling batch.
    peer: Option<subagent_messages::Peer>,
    /// B4(b3): the child turn's step cap from the resolved spawn contract.
    /// It overrides the steps axis of this turn's budget (the request and
    /// wall-clock axes keep their configured values). `None` on every root:
    /// the product boundary never sets it, only the child runner does.
    turn_step_cap: Option<u32>,
    /// Present only on descendants in a batch with a finite request limit.
    child_requests: Option<budget::ChildRequests>,
    session_effort: Option<String>,
    /// B4(b3): the child turn's token cap (input+output, summed from the
    /// provider usage samples the turn actually observed). `None` on roots and
    /// when the spawn declared none; the runner validates the value.
    turn_token_cap: Option<u64>,
    /// Test-only alternate provider endpoint for review calls. Production
    /// constructors leave this absent; the daemon boundary does not gain a
    /// second provider in this OFF-until-gates slice.
    #[cfg(test)]
    review_client: Option<ProviderClient>,
    deepthink: Option<DeepThinkOptIn>,
    child_delta_buffer: Option<subagent_exec::ChildDeltaBuffer>,
}

struct DeepThinkOptIn {
    caller: Arc<dyn deepthink::DeepThinkCaller>,
    falsifier: Arc<dyn deepthink::ColdRoomFalsifier>,
    scratch_root: Option<std::path::PathBuf>,
}

#[cfg(test)]
type SeamHook = Box<dyn Fn(&str, Option<&str>) + Send + Sync>;

impl Engine {
    pub fn new(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        base_url: &str,
        api_key: &str,
        model: &str,
    ) -> Result<Self, EngineError> {
        let workspace = std::env::current_dir()?;
        Self::new_with_workspace(kepik_home, session_id, &workspace, base_url, api_key, model)
    }

    pub fn new_with_workspace(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
    ) -> Result<Self, EngineError> {
        Self::new_with_workspace_and_steering(
            kepik_home,
            session_id,
            workspace,
            base_url,
            api_key,
            model,
            SteeringQueue::default(),
        )
    }

    /// Embedding constructor with the DEFAULT spine posture (ON) and no
    /// environment read. `KEPIK_CONTEXT_SPINE` belongs to the product boundary
    /// (`DaemonConfig`), which passes its resolved decision through
    /// [`Self::new_with_workspace_spine`]. This constructor cannot silently
    /// disagree with the operator because it never looks at the flag; a caller
    /// that must honor the operator's config uses the `_spine` variant.
    pub fn new_with_workspace_and_steering(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        steering: SteeringQueue,
    ) -> Result<Self, EngineError> {
        Self::build_with_workspace_and_steering(
            kepik_home,
            session_id,
            workspace,
            || ProviderClient::new(base_url, api_key),
            model,
            steering,
            true,
        )
        .map(|engine| engine.with_local_endpoint(is_loopback_base_url(base_url)))
    }

    /// Daemon-owned spine decision: the product config resolves
    /// `KEPIK_CONTEXT_SPINE` once and passes the result here, so construction
    /// never re-reads the environment behind the operator's back.
    pub fn new_with_workspace_spine(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        use_spine: bool,
    ) -> Result<Self, EngineError> {
        Self::build_with_workspace_and_steering(
            kepik_home,
            session_id,
            workspace,
            || ProviderClient::new(base_url, api_key),
            model,
            SteeringQueue::default(),
            use_spine,
        )
        .map(|engine| engine.with_local_endpoint(is_loopback_base_url(base_url)))
    }

    /// Provider-explicit variant of [`Self::new_with_workspace_spine`].
    pub fn new_with_workspace_and_provider_spine(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        client: ProviderClient,
        model: &str,
        use_spine: bool,
    ) -> Result<Self, EngineError> {
        Self::build_with_workspace_and_steering(
            kepik_home,
            session_id,
            workspace,
            || client,
            model,
            SteeringQueue::default(),
            use_spine,
        )
    }

    /// Differential fixtures that compare storage backends need the exact
    /// legacy request bytes: the flat constructor with the spine explicitly
    /// disabled, without touching the process environment.
    #[cfg(test)]
    fn new_with_workspace_without_spine(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
    ) -> Result<Self, EngineError> {
        Self::build_with_workspace_and_steering(
            kepik_home,
            session_id,
            workspace,
            || ProviderClient::new(base_url, api_key),
            model,
            SteeringQueue::default(),
            false,
        )
    }

    /// Construct a plain-chat engine using the supplied provider client as-is.
    /// An explicit protocol on the client takes precedence over environment
    /// and model-name hints. The default tool host rejects tool calls.
    ///
    /// Like [`Self::new_with_workspace_and_steering`] this takes the DEFAULT
    /// spine posture (ON) and reads no environment; the `_spine` variant is
    /// the one that honors an operator-resolved decision.
    pub fn new_with_workspace_and_provider(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        client: ProviderClient,
        model: &str,
    ) -> Result<Self, EngineError> {
        Self::build_with_workspace_and_steering(
            kepik_home,
            session_id,
            workspace,
            || client,
            model,
            SteeringQueue::default(),
            true,
        )
    }

    fn build_with_workspace_and_steering(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        make_client: impl FnOnce() -> ProviderClient,
        model: &str,
        steering: SteeringQueue,
        use_spine: bool,
    ) -> Result<Self, EngineError> {
        Self::build_chat(
            kepik_home.as_ref(),
            session_id,
            Some(workspace.as_ref()),
            make_client,
            model,
            steering,
            use_spine,
        )
    }

    /// Resume a conversation with journal history but no workspace capability,
    /// project context assembly, tool host or child file access.
    pub fn folderless_chat(
        kepik_home: &Path,
        session_id: &str,
        client: ProviderClient,
        model: &str,
    ) -> Result<Self, EngineError> {
        Self::build_chat(
            kepik_home,
            session_id,
            None,
            || client,
            model,
            SteeringQueue::default(),
            false,
        )
    }

    fn build_chat(
        kepik_home: &Path,
        session_id: &str,
        workspace: Option<&Path>,
        make_client: impl FnOnce() -> ProviderClient,
        model: &str,
        steering: SteeringQueue,
        use_spine: bool,
    ) -> Result<Self, EngineError> {
        let journal = if workspace.is_some() {
            Journal::new(kepik_home, session_id)?
        } else {
            Journal::open_existing(kepik_home, session_id)?
        };
        if journal.is_folderless()? != workspace.is_none() {
            return Err(io::Error::other("Session workspace does not match this chat.").into());
        }
        // Keep legacy provider construction after the fallible journal open.
        let client = make_client();
        let fs = workspace.map(FsTool::new).transpose()?;
        // F6a3: the spine decision was resolved ONCE by the product boundary
        // (`DaemonConfig`) and arrives as `use_spine`; construction never
        // re-reads KEPIK_CONTEXT_SPINE, so a mid-process env change cannot
        // diverge from the operator's config. OFF yields `None` (the legacy
        // route keeps today's bytes and the engine does no extra IO).
        let context_spine = match &fs {
            Some(files) => {
                build_context_spine_with(use_spine, kepik_home, files.workspace_root(), session_id)?
            }
            None => None,
        };

        // Reload existing messages from journal if any
        let messages = project_messages(journal.events());

        Ok(Self {
            client,
            journal: SessionJournal::Flat(journal),
            workspace_files: fs,
            tool_host: Box::new(RejectingToolHost),
            model: model.to_string(),
            messages,
            steering_port: std::sync::Arc::new(steering.clone()),
            steering,
            test_budget: None,
            settings_home: Some(kepik_home.to_path_buf()),
            context_spine,
            caps: None,
            #[cfg(test)]
            turn_retry_budget: None,
            #[cfg(test)]
            seam_hook: None,
            review: review::ReviewConfig::default(),
            model_limits: ModelLimits::default(),
            effects_scope: EffectsScope::None,
            subagents: false,
            session_skills: None,
            subagent_depth: 0,
            child_method: subagents::ChildMethod::default(),
            model_compaction: false,
            peer: None,
            turn_step_cap: None,
            child_requests: None,
            session_effort: None,
            turn_token_cap: None,
            #[cfg(test)]
            review_client: None,
            deepthink: None,
            child_delta_buffer: None,
        })
    }

    pub fn new_with_tool_host(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        tool_host: RuntimeToolHost,
    ) -> Result<Self, EngineError> {
        Self::new_with_tool_host_and_steering(
            kepik_home,
            session_id,
            workspace,
            base_url,
            api_key,
            model,
            tool_host,
            SteeringQueue::default(),
        )
    }

    /// Construct an engine with an explicit scoped [`ToolHost`] and
    /// [`EffectsScope`].
    ///
    /// The advertised scope is intersected with `tool_host.advertises_effects()`:
    /// a host that reports [`EffectsScope::None`] never advertises `write`/`edit`
    /// even if a caller passes [`EffectsScope::WriteEdit`]. Default daemon
    /// posture remains [`EffectsScope::None`] via [`Self::new_with_workspace`].
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_scoped_tool_host(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        tool_host: Box<dyn ToolHost>,
        effects_scope: EffectsScope,
    ) -> Result<Self, EngineError> {
        Self::new_with_scoped_tool_host_and_steering(
            kepik_home,
            session_id,
            workspace,
            base_url,
            api_key,
            model,
            tool_host,
            effects_scope,
            SteeringQueue::default(),
        )
    }

    /// Embedding constructor with the DEFAULT spine posture (ON) and no
    /// environment read; see [`Self::new_with_workspace_and_steering`]. The
    /// daemon uses [`Self::new_with_scoped_tool_host_and_steering_spine`].
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_scoped_tool_host_and_steering(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        tool_host: Box<dyn ToolHost>,
        effects_scope: EffectsScope,
        steering: SteeringQueue,
    ) -> Result<Self, EngineError> {
        Self::new_with_scoped_tool_host_and_steering_spine(
            kepik_home,
            session_id,
            workspace,
            base_url,
            api_key,
            model,
            tool_host,
            effects_scope,
            steering,
            true,
        )
    }

    /// Daemon-owned spine decision for the scoped tool host.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_scoped_tool_host_and_steering_spine(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        tool_host: Box<dyn ToolHost>,
        effects_scope: EffectsScope,
        steering: SteeringQueue,
        use_spine: bool,
    ) -> Result<Self, EngineError> {
        Self::new_with_provider_and_scoped_host(
            kepik_home,
            session_id,
            workspace,
            || ProviderClient::new(base_url, api_key),
            model,
            tool_host,
            effects_scope,
            steering,
            use_spine,
        )
        .map(|engine| engine.with_local_endpoint(is_loopback_base_url(base_url)))
    }

    /// Build the selected provider exactly once after validating the journal.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_provider_and_scoped_host(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        make_client: impl FnOnce() -> ProviderClient,
        model: &str,
        tool_host: Box<dyn ToolHost>,
        effects_scope: EffectsScope,
        steering: SteeringQueue,
        use_spine: bool,
    ) -> Result<Self, EngineError> {
        let effective_scope =
            intersect_effects_scope(effects_scope, tool_host.advertises_effects());
        let journal = Journal::new(&kepik_home, session_id)?;
        if journal.is_folderless()? {
            return Err(
                io::Error::other("A chat without a project cannot use a workspace host.").into(),
            );
        }
        let client = make_client();
        let fs = match tool_host.project_workspace() {
            Some(files) => files.clone(),
            None => FsTool::new(&workspace)?,
        };
        // F6a3: `use_spine` is the daemon-resolved decision; this constructor
        // performs no environment read (see `build_context_spine_with`).
        let context_spine = build_context_spine_with(
            use_spine,
            kepik_home.as_ref(),
            fs.workspace_root(),
            session_id,
        )?;
        let messages = project_messages(journal.events());
        Ok(Self {
            client,
            journal: SessionJournal::Flat(journal),
            workspace_files: Some(fs),
            tool_host,
            model: model.to_string(),
            messages,
            steering_port: std::sync::Arc::new(steering.clone()),
            steering,
            test_budget: None,
            settings_home: Some(kepik_home.as_ref().to_path_buf()),
            context_spine,
            caps: None,
            #[cfg(test)]
            turn_retry_budget: None,
            #[cfg(test)]
            seam_hook: None,
            review: review::ReviewConfig::default(),
            model_limits: ModelLimits::default(),
            effects_scope: effective_scope,
            subagents: false,
            session_skills: None,
            subagent_depth: 0,
            child_method: subagents::ChildMethod::default(),
            model_compaction: false,
            peer: None,
            turn_step_cap: None,
            child_requests: None,
            session_effort: None,
            turn_token_cap: None,
            #[cfg(test)]
            review_client: None,
            deepthink: None,
            child_delta_buffer: None,
        })
    }

    /// Embedding constructor with the DEFAULT spine posture (ON) and no
    /// environment read; see [`Self::new_with_workspace_and_steering`]. The
    /// daemon uses [`Self::new_with_tool_host_spine`].
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_tool_host_and_steering(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        tool_host: RuntimeToolHost,
        steering: SteeringQueue,
    ) -> Result<Self, EngineError> {
        Self::new_with_tool_host_spine(
            kepik_home, session_id, workspace, base_url, api_key, model, tool_host, steering, true,
        )
    }

    /// Daemon-owned spine decision for the read-only runtime tool host.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_tool_host_spine(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        tool_host: RuntimeToolHost,
        steering: SteeringQueue,
        use_spine: bool,
    ) -> Result<Self, EngineError> {
        Self::new_with_scoped_tool_host_and_steering_spine(
            kepik_home,
            session_id,
            workspace,
            base_url,
            api_key,
            model,
            Box::new(tool_host),
            EffectsScope::None,
            steering,
            use_spine,
        )
    }

    /// Open an EXISTING native session for the engine (SYN-08, M2 substrate).
    ///
    /// The caller owns:
    /// - creation: `NativeJournal::create_session` (strict, explicit, staged);
    ///   this constructor never creates a directory, journal, or lock file;
    /// - the recovery boundary: `recover_native_journal`, `turn_is_open`,
    ///   `inspect_native_restore_intent` (the responsibilities the daemon
    ///   holds today for flat sessions);
    /// - the turn lease: `NativeJournal::try_acquire_turn_lease`.
    ///
    /// Effects stay quarantined: engine-owned receipts via `RejectingToolHost`.
    /// A receipt-owning `RuntimeToolHost` over native state is M6 work and is
    /// not accepted here. Native state remains staged/import-only; this
    /// constructor selects no KEPIK_HOME and no daemon authority.
    pub fn new_native_with_workspace(
        journal: NativeJournal,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
    ) -> Result<Self, EngineError> {
        Self::new_native_with_workspace_and_steering(
            journal,
            workspace,
            base_url,
            api_key,
            model,
            SteeringQueue::default(),
        )
    }

    /// [`Self::new_native_with_workspace`] with an explicit local steering
    /// queue. The durable actor-backed steering port over native sessions is
    /// daemon native-boundary work (N4/M9), not part of this seam.
    pub fn new_native_with_workspace_and_steering(
        journal: NativeJournal,
        workspace: impl AsRef<Path>,
        base_url: &str,
        api_key: &str,
        model: &str,
        steering: SteeringQueue,
    ) -> Result<Self, EngineError> {
        let client = ProviderClient::new(base_url, api_key);
        let fs = FsTool::new(workspace)?;
        // The native constructor selects no KEPIK_HOME (staged/import-only
        // authority); the spine stays OFF on the native path until the gated
        // cutover. The flag is still parsed so an INVALID value fails
        // construction uniformly instead of silently enabling nothing.
        let _ = ContextSpineConfig::from_env()
            .map_err(|text| EngineError::ContextSpine { message: text })?;
        // Zero-copy projection straight over native events (NativeEvent
        // already implements RecoveryRecord). Never consults `legacy`.
        let messages = project_messages(journal.events());
        Ok(Self {
            client,
            journal: SessionJournal::Native(journal),
            workspace_files: Some(fs),
            tool_host: Box::new(RejectingToolHost),
            model: model.to_string(),
            messages,
            steering_port: std::sync::Arc::new(steering.clone()),
            steering,
            test_budget: None,
            settings_home: None,
            context_spine: None,
            caps: None,
            #[cfg(test)]
            turn_retry_budget: None,
            #[cfg(test)]
            seam_hook: None,
            review: review::ReviewConfig::default(),
            model_limits: ModelLimits::default(),
            effects_scope: EffectsScope::None,
            subagents: false,
            session_skills: None,
            subagent_depth: 0,
            child_method: subagents::ChildMethod::default(),
            model_compaction: false,
            peer: None,
            turn_step_cap: None,
            child_requests: None,
            session_effort: None,
            turn_token_cap: None,
            #[cfg(test)]
            review_client: None,
            deepthink: None,
            child_delta_buffer: None,
        })
    }

    #[cfg(test)]
    fn with_parts(
        journal: Journal,
        fs: FsTool,
        client: ProviderClient,
        tool_host: Box<dyn ToolHost>,
        model: impl Into<String>,
    ) -> Self {
        Self::with_parts_spine(journal, fs, client, tool_host, model, None)
    }

    /// Explicit-parts constructor: a journal, filesystem capability, provider
    /// client, tool host and spine decision. The test-only [`Self::with_parts`]
    /// and the B4(b2) child runner both use it; production roots never do.
    pub(crate) fn with_parts_spine(
        journal: Journal,
        fs: FsTool,
        client: ProviderClient,
        tool_host: Box<dyn ToolHost>,
        model: impl Into<String>,
        context_spine: Option<SharedContextPipeline>,
    ) -> Self {
        let steering = SteeringQueue::default();
        Self {
            client,
            journal: SessionJournal::Flat(journal),
            workspace_files: Some(fs),
            tool_host,
            model: model.into(),
            messages: Vec::new(),
            steering_port: std::sync::Arc::new(steering.clone()),
            steering,
            test_budget: None,
            settings_home: None,
            context_spine,
            caps: None,
            #[cfg(test)]
            turn_retry_budget: None,
            #[cfg(test)]
            seam_hook: None,
            review: review::ReviewConfig::default(),
            model_limits: ModelLimits::default(),
            effects_scope: EffectsScope::None,
            subagents: false,
            session_skills: None,
            subagent_depth: 0,
            child_method: subagents::ChildMethod::default(),
            model_compaction: false,
            peer: None,
            turn_step_cap: None,
            child_requests: None,
            session_effort: None,
            turn_token_cap: None,
            #[cfg(test)]
            review_client: None,
            deepthink: None,
            child_delta_buffer: None,
        }
    }

    #[cfg(test)]
    fn with_parts_and_budget(
        journal: Journal,
        fs: FsTool,
        client: ProviderClient,
        tool_host: Box<dyn ToolHost>,
        model: impl Into<String>,
        budget: TurnBudget,
    ) -> Self {
        let steering = SteeringQueue::default();
        Self {
            client,
            journal: SessionJournal::Flat(journal),
            workspace_files: Some(fs),
            tool_host,
            model: model.into(),
            messages: Vec::new(),
            steering_port: std::sync::Arc::new(steering.clone()),
            steering,
            test_budget: Some(budget),
            settings_home: None,
            context_spine: None,
            caps: None,
            turn_retry_budget: None,
            seam_hook: None,
            review: review::ReviewConfig::default(),
            model_limits: ModelLimits::default(),
            effects_scope: EffectsScope::None,
            subagents: false,
            session_skills: None,
            subagent_depth: 0,
            child_method: subagents::ChildMethod::default(),
            model_compaction: false,
            peer: None,
            turn_step_cap: None,
            child_requests: None,
            session_effort: None,
            turn_token_cap: None,
            review_client: None,
            deepthink: None,
            child_delta_buffer: None,
        }
    }

    /// F6a4 — freeze the context window this turn's requests are measured
    /// against. The caller resolves a positive limit attributable to the exact
    /// endpoint, credential scope, model, and route this engine dispatches to
    /// (the daemon owns that catalog); a zero limit is stored as unknown so no
    /// meaningless window ever reaches the wire. The value is never
    /// re-resolved mid-turn, and a missing value stays missing: the engine
    /// performs no probe and no later substitution from another endpoint.
    pub fn with_context_window(self, window: Option<u64>) -> Self {
        self.with_model_limits(ModelLimits {
            fallback_window: window.filter(|w| *w > 0),
            ..ModelLimits::default()
        })
    }

    /// Install the selected route's separate input, shared and output limits.
    pub fn with_model_limits(mut self, mut limits: ModelLimits) -> Self {
        // Google lists an input limit only, but Gemini 4 counts the reply in
        // the same window. Leaving room for it costs other models little.
        if limits.context_length.is_none()
            && self.client.resolved_protocol(&self.model).ok() == Some(ProviderProtocol::Gemini)
        {
            limits.context_length = limits.max_input_tokens;
        }
        self.model_limits = limits;
        if let Some(spine) = &self.context_spine {
            // An unknown model limit also clears a previous model's budget.
            spine.set_catalog_limits(limits);
        }
        self
    }

    /// Mark whether this engine targets a local loopback provider endpoint
    /// (`127.0.0.1`, `localhost`, `[::1]`), capping unpinned default economic
    /// targets at `65,536` tokens so local GPUs stay responsive.
    pub fn with_local_endpoint(self, is_local: bool) -> Self {
        if let Some(spine) = &self.context_spine {
            spine.set_local_endpoint(is_local);
        }
        self
    }

    /// Select the explicit effects scope this engine advertises. Defaults to
    /// [`EffectsScope::None`] (read only) in every production constructor; the
    /// trusted daemon boundary opts into [`EffectsScope::WriteEdit`] only after
    /// constructing a host that enforces exactly that scope. There is no path
    /// from untrusted input to this setter.
    pub fn with_effects_scope(mut self, scope: EffectsScope) -> Self {
        self.effects_scope = scope;
        self
    }

    /// B4(b1): install the daemon-resolved subagent advertisement gate.
    /// DEFAULT `false`. With it OFF the `spawn` descriptor is absent from the
    /// provider advertisement and from `enabled_tools`; with it ON the engine
    /// advertises and executes `spawn`. `kepik-core` never reads the environment
    /// for this decision — only the trusted daemon boundary calls this.
    pub fn with_subagents(mut self, enabled: bool) -> Self {
        self.subagents = enabled && self.workspace_files.is_some();
        self
    }

    /// Session snapshot for clients. Replacing the previous value also
    /// makes a reconnect or a replay of a terminal event idempotent.
    pub fn observed_session_usage(&self) -> ObservedUsageTotals {
        observed_journal_usage(&self.journal.evidence_events())
    }

    /// Allow the current model to review older history under context pressure.
    /// A disabled engine never creates or replays model handoffs.
    pub fn with_model_compaction(mut self, enabled: bool) -> Self {
        self.model_compaction = enabled;
        self
    }

    /// B4(b2): the delegation depth of this engine. Roots are 0 (the default);
    /// a child engine is built at `parent + 1`, and `resolve_spawn` refuses to
    /// spawn from depth 2. Not environment-derived.
    pub fn with_subagent_depth(mut self, depth: u8) -> Self {
        self.subagent_depth = depth;
        self
    }

    /// Bind the daemon-selected client before starting the turn.
    pub fn with_session_provider(mut self, client: ProviderClient) -> Self {
        self.client = client;
        self
    }

    /// Apply a session-local override for the main request only.
    pub fn with_session_effort(mut self, selection: Option<&str>) -> Self {
        self.session_effort = selection.map(str::to_owned);
        self
    }

    /// A positive value installs a fixed cap (always used for children).
    /// Zero opts the parent into progress-based turns, subject to all
    /// explicit environment limits.
    pub fn with_step_cap(mut self, steps: u32) -> Self {
        self.turn_step_cap = Some(steps);
        self
    }

    /// B4(b3): install the child turn's token cap. Usage is summed from the
    /// provider's reported samples; the turn stops with a durable `budget`
    /// row (`axis: "tokens"`) as soon as the observed total exceeds the cap,
    /// before any further request is billed.
    pub(crate) fn with_token_cap(mut self, tokens: u64) -> Self {
        self.turn_token_cap = Some(tokens);
        self
    }

    /// Explicitly replace the normal provider/tool loop with the read-only
    /// DeepThink turn controller. Adapters are trusted and have no access to
    /// the engine's workspace tool host. A scratch root, if supplied, must be
    /// pre-existing and disjoint from the workspace and the session directory.
    pub fn with_deepthink(
        mut self,
        caller: Arc<dyn deepthink::DeepThinkCaller>,
        falsifier: Arc<dyn deepthink::ColdRoomFalsifier>,
        scratch_root: Option<std::path::PathBuf>,
    ) -> Self {
        self.deepthink = Some(DeepThinkOptIn {
            caller,
            falsifier,
            scratch_root,
        });
        self
    }

    /// Product-boundary completion review. The daemon resolves
    /// `KEPIK_REVIEW`/`KEPIK_REVIEW_MODEL` once and passes the resulting config;
    /// every public constructor still defaults to OFF. Review calls use the
    /// session provider unless a dedicated review client is installed.
    pub fn with_completion_review(mut self, config: review::ReviewConfig) -> Self {
        self.review = config;
        self
    }

    /// M8a: opt this test engine into the completion review and (optionally)
    /// point review calls at a second provider endpoint. Production
    /// boundaries construct the engine through the public constructors and
    /// keep the review OFF; this builder exists only so the policy can be
    /// exercised without daemon wiring.
    #[cfg(test)]
    fn with_review(mut self, config: review::ReviewConfig, client: Option<ProviderClient>) -> Self {
        self.review = config;
        self.review_client = client;
        self
    }

    #[cfg(test)]
    fn with_settings_home(mut self, home: impl AsRef<Path>) -> Self {
        self.settings_home = Some(home.as_ref().to_path_buf());
        self
    }

    #[cfg(test)]
    fn set_seam_hook(&mut self, hook: impl Fn(&str, Option<&str>) + Send + Sync + 'static) {
        self.seam_hook = Some(Box::new(hook));
    }

    /// The scope this engine actually enforces right now: the configured
    /// scope intersected with the scope the installed host reports. The host
    /// can flip to [`EffectsScope::None`] mid-session (a DeepThink thinking
    /// lock), so this is recomputed at each decision rather than cached.
    /// Advertisement and the subagent grant both read it, so they cannot
    /// disagree.
    fn effective_effects_scope(&self) -> EffectsScope {
        intersect_effects_scope(self.effects_scope, self.tool_host.advertises_effects())
    }

    /// A child can inherit the host's approval-free grant only while the
    /// effective engine scope permits writes.
    fn project_files_for_child(&self, scope: EffectsScope) -> Option<&FsTool> {
        if scope.admits_name("write") {
            self.tool_host.project_workspace()
        } else {
            None
        }
    }

    /// CAP-10 engine adoption: request peak reasoning for verified
    /// reasoning-capable models ([`crate::provider::verified_peak_reasoning`]).
    /// The effort policy is configurable via `KEPIK_REASONING_EFFORT` (default
    /// peak; `off` disables; `low`/`medium`/`high` select a level). A disabled
    /// policy, an unknown model, or a protocol-resolution failure all produce
    /// default options, preserving the pre-capability request shape; a
    /// resolution failure still surfaces through the existing provider setup
    /// error path when the request is attempted. On Chat Completions and Gemini
    /// only the person's own choice, among the levels known for this model, is
    /// sent.
    fn reasoning_request_options(&self) -> RequestOptions {
        let protocol = self.client.resolved_protocol(&self.model).ok();
        let effective_scope = self.effective_effects_scope();
        let mut tools = advertised_tool_schemas_with_gates(
            self.tool_host.advertises_read(),
            effective_scope,
            ToolGates {
                subagents: self.subagents,
            },
            self.tool_host.exec_network(),
            self.tool_host.workspace_access(),
        );
        if self.tool_host.advertises_read() {
            if let Some(name) = self.tool_host.reference_name() {
                if let Some(list) = tools.iter_mut().find(|t| t.name == "list_dir") {
                    list.description = format!(
                        "List one level. Extra read-only folder: {name}/. Keep this prefix in read, list_dir, glob and grep paths. No shell access."
                    );
                }
            }
            for desc in self.tool_host.extra_descriptors() {
                if desc.available {
                    tools.push(desc.provider_schema());
                }
            }
        }
        if let Some(catalog) = &self.session_skills {
            tools.retain(|t| t.name != "load_skill" && t.name != "update_plan");
            if let Some(desc) = catalog.tool_descriptor() {
                tools.push(desc.provider_schema());
            }
            tools.push(crate::tools::registry::plan_descriptor().provider_schema());
        }
        // The clarification gate is engine-owned state, not an effect: it is
        // pushed after the effects-scope filter and only when the installed
        // host can actually deliver a question. No posture can remove it.
        if self.tool_host.can_ask() {
            tools.retain(|t| t.name != "ask");
            tools.push(crate::tools::registry::ask_descriptor().provider_schema());
        }
        if let Some(peer) = &self.peer {
            tools.extend(peer.schema());
        }
        let chat = self
            .client
            .chat_reasoning(&self.model)
            .filter(|_| {
                matches!(
                    protocol,
                    Some(ProviderProtocol::OpenAi | ProviderProtocol::Gemini)
                )
            })
            .and_then(|control| control.select(self.session_effort.as_deref()))
            .map(ReasoningConfig::ChatLevel);
        RequestOptions {
            tools,
            max_output_tokens: self.max_output_tokens_setting(protocol),
            reasoning: protocol
                .filter(|_| chat.is_none())
                .and_then(|protocol| {
                    session_effort(
                        &self.model,
                        protocol,
                        self.client.uses_stateless_responses(),
                        self.session_effort.as_deref(),
                    )
                })
                .map(ReasoningConfig::Effort)
                .or(chat),
        }
    }

    /// Before compaction all tool batches are still here. Give replay at
    /// most a quarter of the input budget, then price only surviving calls.
    fn returned_reasoning_reserve(&self, output: Option<u64>) -> u64 {
        let tokens = self.client.returned_tokens(&self.model, &self.messages);
        if tokens == 0 {
            return 0;
        }
        let window = context_pipeline::ContextWindow::for_chat(self.model_limits);
        window.replay_reserve(output, tokens)
    }

    /// Settings precede environment overrides. A catalog can only narrow
    /// the request on an adapter with a supported wire field.
    fn max_output_tokens_setting(&self, protocol: Option<ProviderProtocol>) -> Option<u64> {
        if protocol == Some(ProviderProtocol::OpenAi)
            || (protocol == Some(ProviderProtocol::OpenAiResponses)
                && self.client.uses_stateless_responses())
        {
            return None;
        }
        let settings = self
            .settings_home
            .as_deref()
            .and_then(settings_max_output_tokens);
        let environment = std::env::var("KEPIK_MAX_OUTPUT_TOKENS").ok();
        resolve_max_output_tokens(settings, environment.as_deref())
    }

    pub fn steering_queue(&self) -> SteeringQueue {
        self.steering.clone()
    }

    /// H3 RED test 4: the retry budget the current turn is actually using
    /// (D1). `remaining()` counts attempts still available — NOT billed
    /// attempts (the brief's `remaining_billed()` name was a misnomer; a used
    /// retry may have been unbilled). The per-request budgets are rebuilt for
    /// every turn, while the objective ceiling is seeded from the journal's
    /// `retry` rows since the last user instruction, so a resume cannot re-arm
    /// a retry storm.
    #[cfg(test)]
    pub(crate) fn retry_budget(&self) -> RetryBudget {
        self.turn_retry_budget
            .expect("retry_budget() is only valid during/after a turn loop")
    }

    /// Observation-layer projection of the current durable journal
    /// (construction/reopen, and the shared seam later slices reuse): `Idle`
    /// when no start-of-turn row exists, otherwise the state the last durable
    /// boundary entered. Derived, never authoritative: no control-flow
    /// decision may read a phase object.
    pub fn phase_projection(&self) -> io::Result<PhaseProjection> {
        Ok(match &self.journal {
            SessionJournal::Flat(journal) => project_phase(journal.events()),
            SessionJournal::Native(journal) => project_phase(journal.events()),
        })
    }

    /// H3 shared projection seam: the ONE function live turns and resumed
    /// turns use (live == resumed). Dangling `action` rows gain a synthesized
    /// uncertain tool receipt in the MODEL VIEW ONLY (never journaled, never
    /// re-run). F6a3's projection reuses this seam. (`#[cfg(test)]` because
    /// the resumed path is the only current production caller.)
    #[cfg(test)]
    pub(crate) fn project_messages(&self) -> io::Result<Vec<ChatMessage>> {
        Ok(project_messages(&self.journal.read_all()?))
    }

    /// Engine-level open-turn resumption (H3).
    ///
    /// Gating predicate over [`RecoverySummary`] + the durable journal, built
    /// from the production environment ([`ResumeConfig::from_env`]) and the
    /// production clock ([`ResumeConfig::now`]); on success the resumed turn
    /// continues through the SAME [`Engine::run_turn_loop`] a live turn uses,
    /// with NO new user row and a rebuilt projected view.
    ///
    /// Refusals NEVER write a `turn_end` (an open turn stays honest; a lie is
    /// worse than an open turn): blocking facts go to a `note` row for
    /// operator review, and a racing resume is refused
    /// ([`ResumeBlock::LeaseHeld`]), never concurrent. An expired journal
    /// (staleness = liveness: `now - max(ts)` over ALL events) is closed
    /// honestly with `turn_end { reason: "resume_expired" }` carrying the
    /// exact Python-formatted detail bytes; NO provider call is made on a
    /// silent journal.
    pub async fn resume_open_turn(
        &mut self,
        emit: &mut (impl FnMut(EngineEvent) + Send),
    ) -> Result<ResumeOutcome, EngineError> {
        self.resume_open_turn_with_config(ResumeConfig::from_env(), ResumeConfig::now(), emit)
            .await
    }

    /// [`Self::resume_open_turn`] with an explicit staleness configuration and
    /// an injected wall clock (D2: the resume module reads no environment; the
    /// production callsite supplies `ResumeConfig::from_env`/`ResumeConfig::now`).
    pub async fn resume_open_turn_with_config(
        &mut self,
        config: ResumeConfig,
        now: f64,
        emit: &mut (impl FnMut(EngineEvent) + Send),
    ) -> Result<ResumeOutcome, EngineError> {
        // The SAME lease a fresh turn takes. A racing resume is refused before
        // any read or write; nothing is journaled on the way out.
        let _lease = match self.journal.try_acquire_turn_lease() {
            Ok(lease) => lease,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Ok(ResumeOutcome::Refused {
                    reasons: vec![ResumeBlock::LeaseHeld],
                })
            }
            Err(error) => return Err(error.into()),
        };

        self.journal.refresh()?;
        // The gate reads the durable rows (liveness max-ts over ALL events)
        // and the facts-only recovery summary through the one shared port.
        let events = self.journal.read_all()?;
        let summary = self.journal.recover()?;
        let outcome = crate::engine::resume::gate_open_turn(&summary, &events, config, now);
        // This seam projects interrupted thinking from the journal but does
        // not reissue its calls. Never fall into normal dispatch for it.
        if outcome == ResumeOutcome::Resuming
            && events
                .iter()
                .rev()
                .find(|event| event.kind() == Some("turn_start"))
                .and_then(|event| event.get("deepthink"))
                == Some(&Value::Bool(true))
        {
            return Ok(ResumeOutcome::Refused {
                reasons: vec![ResumeBlock::NotResumable],
            });
        }
        match outcome {
            ResumeOutcome::Resuming => {
                // One projection seam: the view a resumed turn reuses is the
                // same projection a fresh/live turn builds (live == resumed).
                // Dangling actions surface here as uncertain receipts in the
                // MODEL VIEW ONLY; the journal keeps the `action` untouched.
                let home = self.flat_home_and_session().map(|(home, _)| home);
                if let (Some(home), SessionJournal::Flat(journal)) = (home, &mut self.journal) {
                    settle_lost_subagents(&home, journal)?;
                }
                let events = self.journal.read_all()?;
                self.messages = project_messages(&events);
                self.client.begin_provider_turn(&self.model, &self.messages);
                let turn_id = summary
                    .turn_id
                    .unwrap_or_else(|| format!("turn_{}", uuid::Uuid::new_v4().simple()));
                // Steering is another user row inside the same open turn.
                let open = &events[events
                    .iter()
                    .rposition(|e| e.kind() == Some("turn_end"))
                    .map_or(0, |i| i + 1)..];
                let turn_start_n = open
                    .iter()
                    .rfind(|event| event.kind() == Some("turn_start"))
                    .or_else(|| open.iter().find(|event| event.kind() == Some("user")))
                    .and_then(|event| event.get("n").and_then(Value::as_i64))
                    .unwrap_or(0);
                self.run_turn_loop(
                    &turn_id,
                    turn_start_n,
                    self.turn_budget(),
                    &[],
                    &TurnCancellation::default(),
                    emit,
                )
                .await?;
                Ok(ResumeOutcome::Resuming)
            }
            ResumeOutcome::Expired {
                ref age_s,
                ref detail,
            } => {
                // Honest close of a silent journal: the caller asked for no
                // provider call and no re-open; the turn is closed with the
                // Python-formatted detail. No provider request is issued.
                let turn_id = summary.turn_id;
                self.observe_phase(emit, TurnPhase::Closing, 0)?;
                self.journal.emit(
                    "turn_end",
                    serde_json::json!({
                        "reason": "resume_expired",
                        "detail": detail,
                        "turn_id": turn_id,
                    }),
                )?;
                emit(EngineEvent::TurnEnded {
                    reason: "resume_expired".into(),
                    axis: None,
                });
                self.observe_phase(emit, TurnPhase::Failed, 0)?;
                Ok(ResumeOutcome::Expired {
                    age_s: *age_s,
                    detail: detail.clone(),
                })
            }
            ResumeOutcome::Refused { reasons } => {
                // A note row names the blocking facts for the operator; never
                // a turn_end. The held lease is dropped after the note (the
                // refused turn cannot race another resume mid-review).
                if !reasons.contains(&ResumeBlock::LeaseHeld) {
                    let facts = reasons
                        .iter()
                        .map(|reason| format!("{reason:?}"))
                        .collect::<Vec<_>>()
                        .join("; ");
                    self.journal.emit(
                        "note",
                        serde_json::json!({
                            "kind": "resume",
                            "text": format!("resume refused: {facts}; operator review required"),
                        }),
                    )?;
                }
                Ok(ResumeOutcome::Refused { reasons })
            }
        }
    }

    /// Replace the steering claim authority. The daemon installs its durable
    /// actor-backed port here so the engine holds no second queue truth;
    /// [`Engine::steering_queue`] then no longer feeds the seams.
    pub fn with_steering_port(mut self, port: SharedSteeringPort) -> Self {
        self.steering_port = port;
        self
    }

    /// Emit one phase observation over the durable journal (H1, observation
    /// layer; derived-never-authoritative).
    ///
    /// `journal_n` is the dense durable-row count at emission time: a refresh
    /// first absorbs rows a receipt-owning tool host appended through its own
    /// journal handle, so `kinds[0..journal_n]` always contains the phase's
    /// witness. `receipt_count` is the running number of durable `tool_result`
    /// rows in this turn. No control-flow decision may read this observation
    /// or any phase derived from it.
    /// F6a4 — announce this attempt's request-scoped context observation.
    /// Witness-durable-then-emit: the caller has already written the row named
    /// by `stage`, and `journal_n` is the durable row count including it, so a
    /// client can order the frame against replay without the transport
    /// sequence advancing the transcript cursor.
    #[allow(clippy::too_many_arguments)]
    fn observe_provider_context(
        &mut self,
        emit: &mut impl FnMut(EngineEvent),
        stage: ProviderContextStage,
        request_id: &str,
        turn_id: &str,
        context_n: u64,
        omission: Option<(u64, Option<kepik_types::InputImageOmission>)>,
        context_usage: Option<ContextUsage>,
    ) -> Result<(), EngineError> {
        self.journal.refresh()?;
        emit(EngineEvent::ProviderContext {
            stage,
            request_id: request_id.to_owned(),
            turn_id: turn_id.to_owned(),
            context_n,
            omitted_input_media_n: omission.map(|(n, _)| n),
            input_image_omission: omission.and_then(|(_, counts)| counts),
            model: self.model.clone(),
            context_window: self.model_limits.window(),
            context_usage,
        });
        Ok(())
    }

    fn observe_phase(
        &mut self,
        emit: &mut impl FnMut(EngineEvent),
        phase: TurnPhase,
        receipt_count: u64,
    ) -> Result<(), EngineError> {
        self.journal.refresh()?;
        emit(EngineEvent::Phase(PhaseObservation {
            phase,
            journal_n: self.journal.event_count() as u64,
            receipt_count,
        }));
        Ok(())
    }

    /// P4 — journal a kind `"note"` announcement row `{"text": ...}` FIRST,
    /// then emit its [`EngineEvent::Note`] twin (witness-durable-then-emit,
    /// mirroring [`Engine::observe_phase`]). Engine-emitted only: the
    /// anti-ceremony announcement channel, never a model tool call.
    fn emit_note(
        &mut self,
        text: &str,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<(), EngineError> {
        self.journal
            .emit("note", serde_json::json!({ "text": text }))?;
        emit(EngineEvent::Note {
            text: text.to_string(),
        });
        Ok(())
    }

    /// Later turns send the same attachment again. Saying once that it was
    /// not seen is enough until the user attaches something new.
    fn noted_for_latest_media(&self, text: &str) -> bool {
        self.journal
            .evidence_events()
            .iter()
            .rev()
            .take_while(|row| {
                row.get("media")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty)
            })
            .any(|row| {
                row.kind() == Some("note") && row.get("text").and_then(Value::as_str) == Some(text)
            })
    }

    fn announce_account(
        &mut self,
        from: u32,
        to: u32,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<(), EngineError> {
        // A confirmed switch changes the authority for limits too. Keep
        // the planning window for this model, but never send the previous
        // account's output ceiling to its replacement. The in-flight
        // projection remains frozen and the next step reuses this estimate.
        self.model_limits = ModelLimits {
            fallback_window: self.model_limits.window(),
            ..ModelLimits::default()
        };
        if let Some(spine) = &self.context_spine {
            spine.set_catalog_limits(self.model_limits);
        }
        self.emit_note(&format!(
            "Account #{from} reached its usage limit. Switched to account #{to} on the same provider and model."
        ), emit)
    }

    fn switch_after_refusal(
        &mut self,
        error: &crate::provider::ProviderError,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<bool, EngineError> {
        let Some(limit) = error.account_limit() else {
            return Ok(false);
        };
        let Ok(Some((from, to))) =
            self.client
                .resolve_account(&self.model, &self.messages, Some(limit), true)
        else {
            // Preserve the typed original refusal when no eligible account
            // remains or the current selection could not be verified.
            return Ok(false);
        };
        self.announce_account(from, to, emit)?;
        Ok(true)
    }

    async fn run_deepthink_turn(
        &mut self,
        turn_id: &str,
        prompt: &str,
        cancellation: &TurnCancellation,
        emit: &mut (impl FnMut(EngineEvent) + Send),
    ) -> Result<(), EngineError> {
        use crate::tools::scratch_cas::{ScratchLimits, SessionScratch};

        let files = self
            .workspace_files
            .as_ref()
            .ok_or_else(|| io::Error::other("DeepThink requires a project."))?;
        let opt_in = self.deepthink.as_ref().expect("DeepThink opt-in checked");
        let scratch = opt_in
            .scratch_root
            .as_ref()
            .map(|root| {
                SessionScratch::open(
                    root,
                    turn_id,
                    &[
                        files.workspace_root(),
                        self.journal
                            .events_path()
                            .parent()
                            .expect("session journal has a parent"),
                    ],
                    ScratchLimits::default(),
                )
            })
            .transpose()
            .map_err(io::Error::other);
        let scratch = match scratch {
            Ok(scratch) => scratch,
            Err(error) => return self.fail_turn(error.into(), turn_id, 0, emit),
        };
        let signals = opt_in.caller.depth_signals(prompt);
        // The controller borrows the journal and the emitter through these
        // closures; scope them so `self` and `emit` are free again after the
        // thinking loop for the terminal rows.
        let outcome = {
            let mut persist = |kind: &str, payload| {
                let durable = self.journal.emit(kind, payload)?.to_value();
                emit(EngineEvent::DeepThink(DeepThinkEvent::from_payload(
                    durable.clone(),
                )));
                Ok(durable)
            };
            let mut save = |text: &str| {
                scratch
                    .as_ref()
                    .map(|scratch| {
                        let blob = scratch
                            .put_blob(text.as_bytes())
                            .map_err(io::Error::other)?;
                        Ok(serde_json::json!({
                            "path": blob.rel_path, "digest": blob.sha256,
                            "bytes": blob.size_bytes, "provenance_tag": blob.provenance_tag,
                        }))
                    })
                    .transpose()
            };
            let mut controller = deepthink::Controller::new(
                turn_id.to_owned(),
                deepthink::route_depth(signals),
                &mut persist,
                &mut save,
            );
            controller
                .run(
                    prompt,
                    opt_in.caller.as_ref(),
                    opt_in.falsifier.as_ref(),
                    signals,
                    cancellation.now_cancelled(),
                )
                .await?
        };
        if outcome.reason == "interrupted" {
            return self.cancel_turn(
                &TurnText::default(),
                &TerminalFacts::default(),
                turn_id,
                0,
                emit,
            );
        }
        if let Some(report) = outcome.report {
            let assistant = self.journal.emit(
                "assistant",
                serde_json::json!({
                    "text": report, "turn_id": turn_id,
                }),
            )?;
            let text = assistant
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            self.messages.push(ChatMessage {
                role: "assistant".into(),
                content: text.clone(),
                ..Default::default()
            });
            emit(EngineEvent::AssistantDelta { text: text.clone() });
            emit(EngineEvent::AssistantCommitted { text });
        }
        self.observe_phase(emit, TurnPhase::Closing, 0)?;
        self.journal.emit(
            "turn_end",
            serde_json::json!({"reason": outcome.reason, "turn_id": turn_id}),
        )?;
        emit(EngineEvent::TurnEnded {
            reason: outcome.reason.into(),
            axis: None,
        });
        self.observe_phase(
            emit,
            if outcome.reason == "done" {
                TurnPhase::Complete
            } else {
                TurnPhase::Failed
            },
            0,
        )
    }

    /// P4 — the capability view for this engine's model, or `None` when no
    /// store is attached (the pre-P4, always-fenced shape: no notes and no
    /// stamp). READ-ONLY: [`CapabilityStore::view`] is pure/total/fail-open.
    fn boundary_view(&self) -> Option<View> {
        self.caps.as_ref().map(|store| store.view(&self.model))
    }

    /// P4 — attach the per-endpoint capability store (ADDITIVE). It is absent
    /// in every production constructor; daemon-side wiring matures at P3/M9.
    /// With a store, capability announcement notes and the additive
    /// `"capability"` stamp on `provider_request` rows fire.
    pub fn set_capabilities(&mut self, store: Arc<CapabilityStore>) {
        self.caps = Some(store);
    }

    pub async fn chat(&mut self, prompt: &str) -> Result<String, EngineError> {
        self.chat_with_attachments(prompt, Vec::new(), Vec::new())
            .await
    }

    pub async fn chat_with_attachments(
        &mut self,
        prompt: &str,
        media: Vec<crate::provider::MediaPart>,
        attachments: Vec<serde_json::Value>,
    ) -> Result<String, EngineError> {
        let mut response = String::new();
        self.chat_events_cancellable_with_attachments(
            prompt,
            prompt,
            media,
            attachments,
            &TurnCancellation::default(),
            |event| match event {
                EngineEvent::AssistantDelta { text } => response.push_str(&text),
                EngineEvent::AssistantCommitted { text } => response = text,
                _ => {}
            },
        )
        .await?;
        Ok(response)
    }

    pub async fn chat_stream(
        &mut self,
        prompt: &str,
        mut on_event: impl FnMut(ProviderEvent) + Send,
    ) -> Result<String, EngineError> {
        let mut response = String::new();
        self.chat_events(prompt, |event| {
            if let EngineEvent::Provider(provider_event) = &event {
                on_event(provider_event.clone());
            }
            match event {
                EngineEvent::AssistantDelta { text } => response.push_str(&text),
                EngineEvent::AssistantCommitted { text } => response = text,
                _ => {}
            }
        })
        .await?;
        Ok(response)
    }

    pub async fn chat_events(
        &mut self,
        prompt: &str,
        emit: impl FnMut(EngineEvent) + Send,
    ) -> Result<(), EngineError> {
        self.chat_events_cancellable(prompt, &TurnCancellation::default(), emit)
            .await
    }

    pub async fn chat_events_cancellable(
        &mut self,
        prompt: &str,
        cancellation: &TurnCancellation,
        emit: impl FnMut(EngineEvent) + Send,
    ) -> Result<(), EngineError> {
        self.chat_events_cancellable_with_attachments(
            prompt,
            prompt,
            Vec::new(),
            Vec::new(),
            cancellation,
            emit,
        )
        .await
    }

    pub async fn chat_events_cancellable_with_attachments(
        &mut self,
        prompt: &str,
        effective_prompt: &str,
        media: Vec<crate::provider::MediaPart>,
        attachments: Vec<serde_json::Value>,
        cancellation: &TurnCancellation,
        mut emit: impl FnMut(EngineEvent) + Send,
    ) -> Result<(), EngineError> {
        if prompt.trim().is_empty() && media.is_empty() && attachments.is_empty() {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "Prompt cannot be empty.").into(),
            );
        }
        let provider_prompt = if effective_prompt.trim().is_empty() {
            "Please inspect the attached file(s)."
        } else {
            effective_prompt
        };
        let _deepthink_lease = if self.deepthink.is_some() {
            let lease = self.journal.try_acquire_turn_lease()?;
            self.journal.refresh()?;
            if self.journal.turn_is_open() {
                return Err(
                    io::Error::new(io::ErrorKind::WouldBlock, "A turn is already open.").into(),
                );
            }
            Some(lease)
        } else {
            None
        };
        let turn_id = format!("turn_{}", uuid::Uuid::new_v4().simple());
        // A newly allocated turn must never inherit private provider state,
        // even if the previous journal ended before its terminal row.
        if self.messages.is_empty() && !self.journal.turn_is_open() {
            self.messages = self.journal.projected_messages();
        }
        self.client.begin_provider_turn(&self.model, &self.messages);
        let mut turn_fields = serde_json::json!({ "model": self.model, "turn_id": turn_id });
        if self.deepthink.is_some() {
            turn_fields["deepthink"] = Value::Bool(true);
        }
        // The number of the turn's own first row bounds its receipts for the
        // review. A row count would be lower in a journal with gaps.
        let started = self.journal.emit("turn_start", turn_fields)?;
        let turn_boundary_n = started.n().unwrap_or_default();
        emit(EngineEvent::TurnStarted {
            turn_id: turn_id.clone(),
            context_boundary_n: turn_boundary_n,
        });
        let mut user_fields = serde_json::json!({ "text": prompt, "turn_id": turn_id });
        if provider_prompt != prompt {
            user_fields["provider_text"] = Value::String(provider_prompt.into());
        }
        if !attachments.is_empty() {
            user_fields["attachments"] = Value::Array(attachments);
        }
        if !media.is_empty() {
            user_fields["media"] = serde_json::to_value(&media)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        }
        let user_event = self.journal.emit("user", user_fields)?;
        // H1 observation: Starting is emitted only after its witness rows
        // (`turn_start` AND the prompt `user`) are durable (journal_n == 2).
        self.observe_phase(&mut emit, TurnPhase::Starting, 0)?;
        emit(EngineEvent::UserAccepted {
            text: prompt.into(),
            event_n: user_event.n().unwrap_or_default(),
        });
        self.messages.push(ChatMessage {
            role: "user".into(),
            content: provider_prompt.into(),
            tool_call_id: None,
            tool_calls: None,
            media: (!media.is_empty()).then_some(media),
            ..Default::default()
        });

        if self.deepthink.is_some() {
            return self
                .run_deepthink_turn(&turn_id, provider_prompt, cancellation, &mut emit)
                .await;
        }
        self.run_turn_loop(
            &turn_id,
            turn_boundary_n as i64,
            self.turn_budget(),
            &[],
            cancellation,
            &mut emit,
        )
        .await
    }

    fn turn_budget(&self) -> TurnBudget {
        let mut budget = self.test_budget.unwrap_or_else(TurnBudget::from_env);
        if let Some(steps) = self.turn_step_cap.filter(|steps| *steps > 0) {
            budget.max_steps = Some(steps);
        }
        budget
    }

    /// Continue a closed, interrupted objective with the current model. The daemon
    /// holds the session lease. No synthetic user row or retry of pending effects.
    pub async fn continue_events_cancellable(
        &mut self,
        expected: &str,
        cancellation: &TurnCancellation,
        mut emit: impl FnMut(EngineEvent) + Send,
    ) -> Result<(), EngineError> {
        self.journal.refresh()?;
        let messages = match &self.journal {
            _ if self.deepthink.is_some() || self.journal.turn_is_open() => None,
            SessionJournal::Flat(journal) => continuation_messages(journal.events(), expected),
            SessionJournal::Native(journal) => continuation_messages(journal.events(), expected),
        }
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "This turn cannot be continued.",
            )
        })?;
        let budget = self.turn_budget();
        let mut readers = self.interrupted_readers(expected);
        // These are optional continuations, with no pending provider calls.
        // Only create actions for readers that fit this new turn.
        if let Some(capacity) = budget.child_capacity(0) {
            readers.truncate(capacity as usize);
        }
        self.messages = messages;
        let id = format!("turn_{}", uuid::Uuid::new_v4().simple());
        let started = self.journal.emit(
            "turn_start",
            serde_json::json!({"model":self.model,"turn_id":id,"continued_from_turn":expected}),
        )?;
        let boundary = started.n().unwrap_or_default();
        emit(EngineEvent::TurnStarted {
            turn_id: id.clone(),
            context_boundary_n: boundary,
        });
        self.observe_phase(&mut emit, TurnPhase::Starting, 0)?;
        if readers.is_empty() {
            self.client.begin_provider_turn(&self.model, &self.messages);
        }
        self.run_turn_loop(
            &id,
            boundary as i64,
            budget,
            &readers,
            cancellation,
            &mut emit,
        )
        .await
    }

    /// The provider/tool continuation loop shared by LIVE and RESUMED turns
    /// (H3). The live turn calls this after its prologue (`turn_start` +
    /// prompt `user` rows); a resumed turn calls it directly with the
    /// reconstructed view and NO new user row. Play may already have spent
    /// part of its request allowance on resumed readers. Other entry points
    /// start at zero. The objective retry ceiling is tracked separately.
    async fn run_turn_loop(
        &mut self,
        turn_id: &str,
        turn_start_n: i64,
        budget: TurnBudget,
        readers: &[subagent_exec::Reader],
        cancellation: &TurnCancellation,
        mut emit: &mut (impl FnMut(EngineEvent) + Send),
    ) -> Result<(), EngineError> {
        let mut children =
            subagent_exec::Children::new(self.child_requests.clone(), budget.child_capacity(0));
        children.deadline = budget.max_seconds.and_then(|seconds| {
            tokio::time::Instant::now().checked_add(std::time::Duration::from_secs(seconds))
        });
        self.restore_reports(turn_id, &mut children);
        let requests = 0;
        if !readers.is_empty()
            && !cancellation.is_cancelled()
            && !cancellation.message_stop_requested()
        {
            let calls: Vec<_> = readers.iter().map(|r| r.call.clone()).collect();
            let results = self
                .dispatch_group(
                    &calls,
                    readers,
                    turn_id,
                    cancellation,
                    &mut emit,
                    &mut children,
                )
                .await;
            let receipts = match results {
                Ok(results) => {
                    let count = results.len() as u64;
                    for result in results {
                        emit(EngineEvent::ToolResult(result));
                    }
                    count
                }
                Err(error) => {
                    children.shutdown(&mut self.journal, &mut emit).await?;
                    return self.fail_turn_with_artifacts(
                        error,
                        turn_id,
                        "",
                        &TerminalFacts::default(),
                        0,
                        &mut emit,
                    );
                }
            };
            self.journal.refresh()?;
            self.messages = self.journal.projected_messages();
            // Play has already finished a batch. A stop at this boundary
            // must not spend the request reserved for the parent.
            if cancellation.message_stop_requested() {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.cancel_turn(
                    &TurnText::default(),
                    &TerminalFacts::default(),
                    turn_id,
                    receipts,
                    &mut emit,
                );
            }
        }
        if !readers.is_empty() {
            self.client.begin_provider_turn(&self.model, &self.messages);
            children
                .drive(&mut self.journal, emit, std::future::ready(()))
                .await?;
        }
        let result = Box::pin(self.run_foreground(
            turn_id,
            turn_start_n,
            budget,
            requests,
            cancellation,
            emit,
            &mut children,
        ))
        .await;
        // I/O failures can bypass the ordinary terminal paths.
        children.shutdown(&mut self.journal, emit).await?;
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_foreground(
        &mut self,
        turn_id: &str,
        turn_start_n: i64,
        budget: TurnBudget,
        mut requests: u32,
        cancellation: &TurnCancellation,
        mut emit: &mut (dyn FnMut(EngineEvent) + Send + '_),
        children: &mut subagent_exec::Children,
    ) -> Result<(), EngineError> {
        self.tool_host.set_turn_id(turn_id);
        let mut media_notice = Some(crate::provider::MediaNotice::default());
        if let (Some(spine), Some(slate)) = (&self.context_spine, self.tool_host.file_slate()) {
            spine.set_file_slate(slate);
        }
        let mut text = TurnText::default();
        let mut facts = TerminalFacts::default();
        let mut completed = false;
        let mut boundary_final = false;
        let mut final_text = String::new();
        // Settlement counts calls, not distinct provider labels.
        let mut accepted_calls = 0_usize;
        let mut seen_call_ids = std::collections::HashMap::<String, ProviderSlot>::new();
        // A successful tool between two malformed batches is real progress.
        // Never retry consecutive bad batches, or grow the turn without bound.
        let identity_limit = if self.subagent_depth == 0 { 3 } else { 1 };
        let mut identity_repairs = 0;
        let mut awaiting_valid_result = false;
        let mut settled_calls = 0_usize;
        // A-03: command counts and the single replan allowance span this turn.
        let mut no_progress = no_progress::NoProgress::new();
        let mut next_hint = None;
        let mut receipts: u64 = 0;
        // P4 — the capability view observed at the previous iteration
        // boundary (`None` before the first), driving announcement notes.
        let mut last_view: Option<View> = None;
        // A resumed turn must not re-arm a retry storm. Count the `retry` rows
        // the journal already holds for this objective (since the last user
        // row) and seed the monotonic ceiling with them. Live chat writes
        // the user after turn_start. Recovery can also have retries after
        // that instruction, while Play adds no new user row.
        let prior_retries = {
            let rows = self.journal.evidence_events();
            // Gemini distinguishes failed receipts even in older turns. Only
            // the public status survives a restart, never private signatures.
            if matches!(
                self.client.resolved_protocol(&self.model),
                Ok(ProviderProtocol::Gemini)
            ) {
                use serde::Deserialize;
                for row in rows.iter().filter(|row| row.kind() == Some("tool_result")) {
                    if let (Some(id), Some(status)) = (
                        row.get("call_id").and_then(Value::as_str),
                        row.get("status")
                            .and_then(|v| crate::ToolStatus::deserialize(v).ok()),
                    ) {
                        self.client.note_tool_status(id, status);
                    }
                }
            }
            let mut total = 0_u32;
            for row in rows.iter().rev() {
                match row.kind() {
                    Some("user") if row.get("steer") != Some(&Value::Bool(true)) => break,
                    Some("objective") => break,
                    Some("retry") => total = total.saturating_add(1),
                    _ => {}
                }
            }
            total
        };
        let mut retry_budget = RetryBudget::for_turn_with_prior(prior_retries);
        #[cfg(test)]
        {
            // D1 RED-test-4 mirror: the live turn's budget, readable through
            // [`Engine::retry_budget`]. The per-request budgets are fresh, but
            // the objective ceiling carries the journal's prior retries.
            self.turn_retry_budget = Some(retry_budget);
        }
        // No implicit total-step ceiling. A cap exists only when someone asked
        // for one: an explicit `KEPIK_MAX_STEPS`, a stored step setting, or a
        // sub-agent spawn contract. Everything else is bounded by the idle
        // detector, which stops a turn that stops learning instead of a turn
        // that merely took many steps.
        //
        // Evidence: across 165 sessions the `steps` axis fired ZERO times, and
        // the four "Budget exhausted (N/120 steps)" messages were model-authored
        // prose (`kind:"assistant"`), not journal stops.
        // Progress is measured on EVERY turn, not only on an adaptive child.
        // Before this, `ProgressWindow` was `None` on every parent turn, so the
        // only "no new evidence" detector in the codebase never ran in the
        // product — which is how a 13-hour session spent 50.6M input tokens on
        // 95 turns without anything noticing it was making no progress.
        let mut progress = Some(no_progress::ProgressWindow::default());
        let started = Instant::now();
        let child_requests = self.child_requests.clone();
        let root_pool = (self.subagents && self.subagent_depth == 0)
            .then(|| children.pool.clone())
            .flatten();
        // Advisory checks also cover backoff, peer notes and replans. Claim
        // the actual slot at dispatch, since a sibling can use it meanwhile.
        let check_budget = |iteration, requests| {
            budget.check(iteration, requests, started).or_else(|| {
                child_requests
                    .as_ref()
                    .is_some_and(|pool| pool.remaining() == 0)
                    .then_some("requests")
            })
        };
        // B4(b3): the child turn's token accounting. `tokens_used` sums each
        // attempt's observed maximum (see [`TokenTally`]); `attempt_tokens` is
        // the delta already folded for the current attempt and resets when a
        // new request starts. Only provider-reported usage is counted — an
        // attempt that reports nothing is not estimated.
        let token_cap = self.turn_token_cap;
        let mut tokens_used = 0_u64;
        // Both are assigned at the top of every request attempt, before any
        // usage sample can be read.
        let mut attempt_tokens;
        let mut attempt_tally;
        // M8a: completion reviews billed this turn (Python `_completion_reviews`,
        // reset per turn at core.py:1863). The two-review cap reads it.
        let mut completion_reviews = 0_u32;
        // M8a: the terminal stop reason. `done` unless the completion review
        // returned `blocked`/`unverified` (loop.py:1041-1045).
        let mut stop_reason: &'static str = "done";
        // CAP-10 engine adoption: peak reasoning for verified models, resolved
        // once per turn (the env policy is stable for the turn). Unknown models
        // and a disabled policy keep the default request shape.
        let mut request_options = self.reasoning_request_options();
        let protocol = self.client.resolved_protocol(&self.model).ok();
        let requested_output = request_options.max_output_tokens;
        let mut plan = self
            .session_skills
            .as_ref()
            .map(|_| self.journal.plan_snapshot());
        let mut recovery_hint = None;
        let mut last_failure_hint: Option<String> = None;
        let (turn_at, manual_resume, mut handoff_attempted) = {
            let rows = self.journal.evidence_events();
            // An imported journal can have sparse or missing event numbers,
            // so never use the number of the open turn as its position.
            let start = rows
                .iter()
                .rposition(|row| {
                    row.kind() == Some("turn_start")
                        && row.get("turn_id").and_then(Value::as_str) == Some(turn_id)
                })
                .unwrap_or(rows.len());
            // Play starts a linked turn. Even that turn may already have
            // results if interrupted readers finished before the parent.
            let linked = rows
                .get(start)
                .and_then(|row| row.get("continued_from_turn"))
                .and_then(Value::as_str);
            let tail = rows.get(start.saturating_add(1)..).unwrap_or_default();
            // Even a failed review spends the open turn's attempt. A linked
            // turn has its own ID and a fresh opportunity to review history.
            let attempted = tail.iter().any(|row| {
                row.kind() == Some("context_review")
                    && row.get("turn_id").and_then(Value::as_str) == Some(turn_id)
            });
            let recovered = tail.iter().any(|row| row.kind() == Some("tool_result"));
            let resume = if recovered {
                Some((&rows[..], turn_id))
            } else {
                linked.map(|id| (&rows[..start], id))
            };
            if let Some((history, previous)) = resume {
                if let Some(plan) = &plan {
                    no_progress.resume_plan(plan, history, previous);
                }
                // Restore detection of repeated work on both paths. Only
                // recovery of an open turn needs a separate receipt summary.
                let mut hint = String::new();
                no_progress.resume_observations(history, previous, &mut hint);
                if linked.is_none() && !hint.is_empty() {
                    recovery_hint = Some(hint);
                }
            }
            (start, linked.is_some(), attempted)
        };
        // A user can withdraw delegation with /solo at a steering seam.
        // Keep the measured tool catalog identical to the dispatched one.
        let mut schemas: Vec<_> = request_options
            .tools
            .iter()
            .map(|t| serde_json::json!(t))
            .collect();
        // The last boundary records exhaustion before billing another request.
        // Every batch already requested can finish and journal its receipts.
        'iteration: for iteration in 0..=budget.max_steps.unwrap_or(u32::MAX) {
            if cancellation.is_cancelled() {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
            }
            // A message-stop that arrived during a previous iteration must
            // prevent any further provider request (contract B2): the turn
            // ends with its committed work intact and no new request starts.
            if iteration > 0 && cancellation.message_stop_requested() {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
            }
            if let (Some(pool), Some(limit)) = (&root_pool, budget.max_requests) {
                pool.restrict(limit.saturating_sub(1).saturating_sub(requests));
                requests = requests.max(limit.saturating_sub(1).saturating_sub(pool.remaining()));
                if pool.remaining() == 0 && requests < limit {
                    children.deliver(self, turn_id, &mut emit, false).await?;
                }
            }
            if let Some(axis) = check_budget(iteration, requests) {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.stop_for_budget(
                    turn_id,
                    axis,
                    serde_json::json!({"steps": iteration, "max_steps": budget.max_steps}),
                    requests,
                    receipts,
                    &mut emit,
                );
            }
            if progress
                .as_ref()
                .is_some_and(|window| window.stalled(iteration))
            {
                // Report the window that actually fired (`IDLE_STALL_STEPS`).
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.stop_for_budget(
                    turn_id,
                    "progress",
                    serde_json::json!({
                        "steps": iteration,
                        "steps_without_progress": IDLE_STALL_STEPS,
                    }),
                    requests,
                    receipts,
                    &mut emit,
                );
            }
            if let Some((sig, count)) = no_progress.repeated_error_stall() {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.stop_for_budget(
                    turn_id,
                    "progress",
                    serde_json::json!({
                        "steps": iteration,
                        "error_signature": sig,
                        "error_repeats": count,
                    }),
                    requests,
                    receipts,
                    &mut emit,
                );
            }
            // B4(b3): a child token cap is checked between attempts, so a
            // reported overrun never bills the next request.
            if let Some(cap) = token_cap.filter(|cap| tokens_used > *cap) {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.stop_for_token_budget(
                    turn_id,
                    tokens_used,
                    cap,
                    requests,
                    receipts,
                    &mut emit,
                );
            }
            // Seam A (contract B5): under any stop request nothing is claimed,
            // so queued steering stays pending. A hard cancel, or a message-stop
            // after a completed iteration, also ends the turn here. At iteration
            // 0 a message-stop still lets the current message be produced.
            let steering = self
                .inject_steering(turn_id, "A", cancellation, &mut emit)
                .await?;
            if steering == SeamOutcome::Cancelled && (cancellation.is_now() || iteration > 0) {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
            }
            if self.subagents
                && request_options.tools.iter().any(|t| t.name == "spawn")
                && self.solo_for_turn(turn_id)
            {
                children.withdraw(self, turn_id, &mut emit).await?;
                request_options
                    .tools
                    .retain(|t| !matches!(t.name.as_str(), "spawn" | "wait_agent"));
                schemas.retain(|t| t["name"] != "spawn" && t["name"] != "wait_agent");
            }
            if steering == SeamOutcome::Injected {
                no_progress.reset_advice();
                next_hint = None;
                recovery_hint = None;
                last_failure_hint = None;
            }
            let plan_age = plan
                .as_ref()
                .map_or(0, |p| no_progress.plan_age(p, iteration));
            // Measured, never estimated: completed results since the last
            // independent piece of evidence. This is the line that tells the
            // model it is spinning; it is advisory and never stops a turn.
            let no_effect = progress
                .as_ref()
                .map_or(0, |window| window.no_effect(iteration));
            let mut progress_hint = next_hint.take().or_else(|| {
                // Play retries the conversation without adding a prompt.
                // New work can trigger the usual guidance on later requests.
                if manual_resume && iteration == 0 {
                    return None;
                }
                (plan_age >= 5 && plan_age.is_multiple_of(5) && (plan_age / 5).is_power_of_two())
                    .then(|| format!("Plan unchanged for {plan_age} steps. Use existing results to distinguish verified work, open questions and blockers. Update the plan only if its state changed. Choose the next missing check or explain what prevents it."))
            });
            if matches!(no_effect, 20 | 40) && !(manual_resume && iteration == 0) {
                let pivot = format!(
                    "No new files, edits, or distinct outputs observed for {no_effect} steps. Pause, re-examine your assumptions, read the primary source or logs directly, and switch to a different approach instead of repeating similar actions."
                );
                progress_hint = Some(match progress_hint {
                    Some(hint) => format!("{pivot} {hint}"),
                    None => pivot,
                });
            }
            if let Some(resume) = recovery_hint.take() {
                progress_hint = Some(match progress_hint {
                    Some(hint) => format!("{resume} {hint}"),
                    None => resume,
                });
            }
            self.receive_peer_messages(turn_id)?;
            // H1 observations (derived, never authoritative): the seam is
            // evaluated (Boundary) and the pre-request decision for this
            // iteration is made (Preparing). Both share the current durable
            // prefix and journal nothing of their own.
            self.observe_phase(&mut emit, TurnPhase::Boundary, receipts)?;
            self.observe_phase(&mut emit, TurnPhase::Preparing, receipts)?;
            // Per-iteration: a review `continue` respins here, so the hook's
            // boundary flag from the previous exit must not leak.
            boundary_final = false;
            // P4 (note-ownership): resolve the capability view ONCE for this
            // iteration (None without a store: pre-P4 shape, byte-identical
            // journals), announce any transition, and stamp every request of
            // this iteration with the SAME resolved view — a mid-turn store
            // update is observed at the NEXT iteration boundary.
            let iteration_view = if let Some(current) = self.boundary_view() {
                let texts = capability_notes(last_view.as_ref(), &current, &self.model);
                last_view = Some(current.clone());
                for text in texts {
                    self.emit_note(&text, &mut emit)?;
                }
                Some(current)
            } else {
                None
            };
            // F6a3 context spine: assembled ONCE PER ITERATION (never inside
            // the request retry loop below — a retry re-sends the SAME
            // prepared view). Order pin: steering (Seam A) -> phase
            // observations -> assembly -> Streaming. The P4 capability
            // announcement above is journaled before assembly, so the spine
            // reads the note row in its durable prefix (merge-slot order
            // decision, 20 November 2026: the announcement is part of the
            // boundary observation and the assembled view stays a faithful
            // projection of the durable prefix at request time). The mutex
            // guard lives inside `assemble` and is dropped before this block's
            // next `.await`. A project with the spine off keeps the legacy
            // route. An assembly/projection fault fails the turn with ONE
            // `context_spine` error row: no fallback, no retry, and no
            // provider request is ever issued for the failed iteration.
            // A child turn reuses the composed project prompt with the
            // subagent question policy: same authority, but no user to ask.
            let static_instructions = if self.subagent_depth > 0 {
                self.child_method.system(crate::quality::prompt::SUBAGENT)
            } else {
                std::borrow::Cow::Borrowed(PROJECT_INSTRUCTIONS)
            };
            let planned_output = planned_output(protocol, requested_output, self.model_limits);
            let reserve = context_pipeline::RequestReserve {
                output: planned_output,
                replay: self.returned_reasoning_reserve(planned_output),
                media: self.client.media_tokens(&self.model),
            };
            let mut prepared = if let Some(spine) = self.context_spine.clone() {
                // Publish the live counters the engine owns so the assembled
                // view carries the budget-pressure line (steps/requests left)
                // the model reads each iteration. Without this the model
                // cannot tell a nearly-spent turn from a fresh one.
                let snapshot = self.journal.read_context_snapshot()?;
                let observed = observed_usage_totals(snapshot.raw_events());
                spine.set_turn_budget_view(
                    Some(crate::memory::slate_legacy::TurnBudgetView {
                        step: u64::from(iteration),
                        steps: u64::from(budget.max_steps.unwrap_or_default()),
                        seconds: budget.max_seconds.unwrap_or(0),
                        seconds_left: budget
                            .max_seconds
                            .map(|limit| limit.saturating_sub(started.elapsed().as_secs()))
                            .unwrap_or(0),
                        requests: u64::from(requests),
                        requests_max: u64::from(budget.max_requests.unwrap_or(0)),
                        no_effect: u64::from(no_effect),
                        no_effect_max: Some(NO_EFFECT_WARN_AT),
                        steps_since_todo: u64::from(plan_age),
                        plan_stale_max: PLAN_STALE_WARN_AT,
                        observed_input_tokens: observed.input_tokens,
                        observed_cache_read_tokens: observed.cache_read_tokens,
                        observed_output_tokens: observed.output_tokens,
                        observed_requests: observed.requests,
                        observed_partial: observed.partial,
                        progress_hint: progress_hint.clone(),
                    }),
                    self.model_compaction && self.subagent_depth == 0,
                );
                let previous_selection =
                    crate::memory::context_assembly::last_economic_selection_pair(
                        snapshot.raw_events(),
                    );
                let current_protocol = self
                    .client
                    .resolved_protocol(&self.model)
                    .ok()
                    .map(|protocol| protocol.as_str());
                let current_route = self.client.route_fingerprint(&self.model);
                match spine.assemble(
                    snapshot,
                    turn_id,
                    &schemas,
                    static_instructions.as_ref(),
                    reserve,
                    Some(&self.journal),
                    context_pipeline::RouteIdentity {
                        model: &self.model,
                        protocol: current_protocol,
                        route: Some(&current_route),
                    },
                ) {
                    Ok(prepared) => {
                        no_progress.evict_call_ids(prepared.stats.evicted_call_ids());
                        // W131 rehearsal: the only test writer that can supply
                        // this proposal has already read back the span bytes.
                        // Use the journal's append path before provider setup.
                        #[cfg(test)]
                        prepared.append_rehearsed_episode(&mut self.journal)?;
                        // Economic selection persistence: when the assembly
                        // extended the selection, journal it as a note so the
                        // next assembly reapplies it instead of re-deriving
                        // evictions from raw size (real hysteresis).
                        if let Some(target) = prepared.stats.pressure.economic_target {
                            let selection = &prepared.stats.pressure.economic_selection;
                            let pair_changed = previous_selection.as_ref().is_none_or(
                                |(prev_target, prev_selection)| {
                                    *prev_target != target || *prev_selection != *selection
                                },
                            );
                            if !selection.is_empty() && pair_changed {
                                self.journal.emit(
                                    "note",
                                    serde_json::json!({
                                        "economic_cleared": selection,
                                        "economic_target": target,
                                    }),
                                )?;
                            }
                        }
                        Some(prepared)
                    }
                    Err(error) => {
                        children.shutdown(&mut self.journal, &mut emit).await?;
                        return self.fail_turn(
                            EngineError::ContextSpine {
                                message: error.to_string(),
                            },
                            turn_id,
                            receipts,
                            &mut emit,
                        );
                    }
                }
            } else {
                None
            };
            // Plan and progress reminders are request-only. Never append
            // them to the dialogue reused after a later project grant.
            let request_tail = || {
                let mut tail = Vec::new();
                if let Some(context) = plan.as_ref().and_then(session_tools::plan_context) {
                    tail.push(ChatMessage {
                        role: "user".into(),
                        content: context,
                        ..Default::default()
                    });
                }
                if let Some(hint) = &progress_hint {
                    tail.push(ChatMessage {
                        role: "user".into(),
                        content: format!("<system-note>{hint}</system-note>"),
                        ..Default::default()
                    });
                }
                tail
            };
            let mut chat = self
                .workspace_files
                .is_none()
                .then(|| context_pipeline::ContextWindow::for_chat(self.model_limits))
                .map(|window| {
                    folderless_context::prepare(
                        &self.messages,
                        &self.journal.evidence_events(),
                        turn_at,
                        request_tail(),
                        &schemas,
                        window,
                        reserve,
                    )
                })
                .transpose()?;
            // The local view and its active request already fit. An optional
            // model handoff can spend only spare history space. Reuse it across
            // transport retries exactly like the underlying projection.
            if self.model_compaction && self.subagent_depth == 0 {
                let turn = compaction::Turn {
                    id: turn_id,
                    budget,
                    iteration,
                    started,
                    cancellation,
                    requests: &mut requests,
                    tokens: &mut tokens_used,
                    attempted: &mut handoff_attempted,
                };
                // Only price replay when a handoff has somewhere to go.
                // Seat::place measures the actual card, including its envelope.
                let allowance = |window: context_pipeline::ContextWindow,
                                 projection: &crate::provider::ProjectedRequest,
                                 assembled,
                                 target| {
                    let returned = if reserve.replay == 0 {
                        0
                    } else {
                        self.client
                            .returned_tokens(&self.model, &projection.messages)
                    };
                    window.handoff_allowance(reserve, assembled, target, returned)
                };
                if let Some(view) = &mut prepared {
                    let stats = &mut view.stats.pressure;
                    if let Some(fold) = &stats.fold_proposal {
                        if let Some(insert) = view.after_episode {
                            let available = allowance(
                                view.window,
                                &view.projection,
                                stats.available,
                                stats.economic_target,
                            );
                            let seat = compaction::Seat {
                                projection: &mut view.projection,
                                insert,
                                cut: fold.end,
                                tokens: &mut stats.final_tokens,
                                available,
                            };
                            if let Some(kind) = children
                                .keep_running(self.apply_model_compaction(turn, seat))
                                .await?
                            {
                                if stats.final_tokens > stats.available {
                                    stats.available = available;
                                }
                                stats.rungs.push(kind.to_owned());
                            }
                        }
                    }
                } else if let Some(view) = &mut chat {
                    if let Some((cut, insert, assembled)) = view.history_slot {
                        let available = allowance(
                            context_pipeline::ContextWindow::for_chat(self.model_limits),
                            &view.projection,
                            assembled,
                            None,
                        );
                        let seat = compaction::Seat {
                            projection: &mut view.projection,
                            cut,
                            insert,
                            available,
                            tokens: &mut view.tokens,
                        };
                        if let Some(kind) = children
                            .keep_running(self.apply_model_compaction(turn, seat))
                            .await?
                        {
                            if view.tokens > assembled {
                                view.budget["available"] = available.into();
                            }
                            if let Some(rungs) = view.budget["rungs"].as_array_mut() {
                                rungs.push(kind.into());
                            }
                        }
                    }
                }
                if cancellation.is_cancelled()
                    || (iteration > 0 && cancellation.message_stop_requested())
                {
                    children.shutdown(&mut self.journal, &mut emit).await?;
                    return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                }
            }
            let legacy;
            let projection = if let Some(view) = &prepared {
                &view.projection
            } else if let Some(view) = &chat {
                &view.projection
            } else {
                // A project with the spine explicitly off still carries the
                // composed prompt, including when session tools are off.
                let mut messages = self.messages.clone();
                messages.extend(request_tail());
                legacy = crate::provider::ProjectedRequest {
                    system: static_instructions.into_owned(),
                    messages,
                    ..Default::default()
                };
                &legacy
            };
            let projected_input = prepared
                .as_ref()
                .map(|view| view.stats.pressure.final_tokens)
                .or_else(|| chat.as_ref().map(|view| view.tokens));
            let economic_stats = prepared
                .as_ref()
                .map(|prepared| prepared.stats.pressure.clone());
            let mut iteration_text = String::new();
            let mut tool_calls = Vec::new();
            let mut finished;
            let mut finish_reason;
            let mut artifact_ordinal = 0_usize;
            // F6a4 — the context observation of the attempt that completes.
            // Declared outside the request loop (like `finished` above) so it
            // survives the `break` that ends it, and RESET at every attempt
            // start below: a retry, a tool continuation, and a later turn each
            // report only what their own attempt observed.
            let mut attempt_context;
            // F6a4 — the durable order of THIS attempt's request row. It
            // identifies the attempt across its start and completion frames
            // and is never the transcript replay cursor.
            let mut attempt_context_n;
            // A retry reuses this projection. Report the affected user row
            // only on its first dispatch, both live and in durable replay.
            let mut omitted_input_media = prepared
                .as_ref()
                .and_then(|view| {
                    let pressure = &view.stats.pressure;
                    Some((
                        pressure.omitted_input_media_n?,
                        pressure.input_image_omission,
                    ))
                })
                .or_else(|| {
                    let view = chat.as_ref()?;
                    Some((view.omitted_input_media_n?, view.input_image_omission))
                });
            // A transport retry is still the same logical request. Never
            // hand partial output from a previous attempt to a new account.
            let mut may_have_output = false;
            retry_budget.begin_request();
            let (request_id, protocol) = 'request: loop {
                if cancellation.is_now() {
                    children.shutdown(&mut self.journal, &mut emit).await?;
                    return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                }
                // Attempt-start snapshot (D2): a retry re-runs the request, so
                // the failed attempt's salvage text and observed facts must
                // never be appended a second time by the next attempt. Roll
                // back to this state whenever a retry is claimed.
                let attempt_text = (text.observed.len(), text.salvage.len());
                let attempt_facts = facts.clone();
                attempt_context = RequestContextUsage::default();
                // A retry is a new attempt: its usage tally starts empty, while
                // the turn total keeps what earlier attempts already reported.
                attempt_tally = TokenTally::default();
                attempt_tokens = 0;
                if let Some(axis) = budget.check(iteration, requests, started) {
                    children.shutdown(&mut self.journal, &mut emit).await?;
                    return self.stop_for_budget(
                        turn_id,
                        axis,
                        Value::Null,
                        requests,
                        receipts,
                        &mut emit,
                    );
                }
                if let Some(cap) = token_cap.filter(|cap| tokens_used > *cap) {
                    children.shutdown(&mut self.journal, &mut emit).await?;
                    return self.stop_for_token_budget(
                        turn_id,
                        tokens_used,
                        cap,
                        requests,
                        receipts,
                        &mut emit,
                    );
                }
                if child_requests.as_ref().is_some_and(|pool| !pool.claim()) {
                    children.shutdown(&mut self.journal, &mut emit).await?;
                    return self.stop_for_budget(
                        turn_id,
                        "requests",
                        Value::Null,
                        requests,
                        receipts,
                        &mut emit,
                    );
                }
                // A sibling can retire this account between attempts. Select
                // before recording the exact cap in the request row. A
                // retry keeps the projection and its estimate unchanged.
                let selection = self.client.resolve_account(
                    &self.model,
                    &self.messages,
                    None,
                    !may_have_output
                        && accepted_calls == settled_calls
                        && !cancellation.is_cancelled()
                        && !cancellation.message_stop_requested(),
                );
                if let Ok(Some((from, to))) = &selection {
                    self.announce_account(*from, *to, &mut emit)?;
                }
                let returned = self
                    .client
                    .returned_tokens(&self.model, &projection.messages);
                let mut reasoning_replay = Value::Null;
                let estimated_input = if returned == 0 {
                    projected_input
                } else {
                    let window = prepared.as_ref().map_or_else(
                        || context_pipeline::ContextWindow::for_chat(self.model_limits),
                        |view| view.window,
                    );
                    // A legacy project without a context spine has no input
                    // estimate. Keep its half-window limit on the actual batch.
                    let room = match projected_input {
                        Some(tokens) => window.input_room(planned_output).saturating_sub(tokens),
                        None => window.tokens() / 2,
                    };
                    let (returned, omitted) =
                        self.client
                            .fit_returned(&self.model, &projection.messages, room);
                    reasoning_replay =
                        serde_json::json!({"tokens": returned, "newly_omitted": omitted});
                    projected_input.map(|tokens| tokens.saturating_add(returned))
                };
                request_options.max_output_tokens = request_output_cap(
                    protocol,
                    requested_output,
                    self.model_limits,
                    estimated_input,
                );
                if let (Some(pool), Some(limit)) = (&root_pool, budget.max_requests) {
                    // A context review can have used a slot since the last projection.
                    pool.restrict(limit.saturating_sub(1).saturating_sub(requests));
                    requests = if pool.claim() {
                        limit - 1 - pool.remaining()
                    } else {
                        limit
                    };
                } else {
                    requests = requests.saturating_add(1);
                }
                let request_id = format!("req_{}", uuid::Uuid::new_v4().simple());
                let mut request_fields = serde_json::json!({
                    "request_id": request_id,
                    "turn_id": turn_id,
                    "iteration": iteration,
                    "retry": retry_budget.total_retries(),
                    "request_number": requests,
                    "model": self.model,
                });
                if let Some(view) = &prepared {
                    request_fields["projection"] = view.projection.projection_metrics();
                    request_fields["context_budget"] = view.budget_metrics();
                    request_fields["estimated_input_tokens"] = estimated_input.into();
                } else if let Some(view) = &chat {
                    request_fields["context_budget"] = view.budget.clone();
                    request_fields["estimated_input_tokens"] = estimated_input.into();
                }
                if let Some(cap) = request_options.max_output_tokens {
                    request_fields["max_output_tokens"] = cap.into();
                }
                if !reasoning_replay.is_null() {
                    request_fields["reasoning_replay"] = reasoning_replay;
                }
                // P4 (note-ownership): additive capability stamp, present only
                // when a store is attached.
                // `recovery.rs` matches this row by kind (never by field set).
                if let Some(view) = &iteration_view {
                    let stamp = match view {
                        View::Fenced => "fenced",
                        View::Measured(_) => "measured",
                    };
                    request_fields
                        .as_object_mut()
                        .expect("provider_request fields are an object")
                        .insert("capability".into(), Value::String(stamp.into()));
                }
                let omission = omitted_input_media.take();
                if let Some((n, counts)) = omission {
                    request_fields["omitted_input_media_n"] = n.into();
                    if let Some(counts) = counts {
                        request_fields["input_image_omission"] = serde_json::json!(counts);
                    }
                }
                let request_event = self.journal.emit("provider_request", request_fields)?;
                let context_n = request_event
                    .n()
                    .unwrap_or_else(|| self.journal.event_count().saturating_sub(1) as u64);
                attempt_context_n = context_n;
                // F6a4: this attempt started, so no earlier attempt's
                // observation is current any more. Emitted after the request
                // row is durable; the completion frame below may follow.
                self.observe_provider_context(
                    &mut emit,
                    ProviderContextStage::Request,
                    &request_id,
                    turn_id,
                    context_n,
                    omission,
                    None,
                )?;
                // H1 observation: Streaming is emitted only after its witness
                // row (`provider_request`) is durable (journal_n == 3 on the
                // first attempt; one emission per attempt, retries included).
                self.observe_phase(&mut emit, TurnPhase::Streaming, receipts)?;
                let setup = tokio::select! {
                    // A latched immediate stop wins over a ready provider, even
                    // if more frames are already buffered. Message stops still
                    // wait for the boundary of the current message.
                    biased;
                    _ = cancellation.now_cancelled() => {
                        self.record_provider_cancelled(&request_id, turn_id, "setup")?;
                        children.shutdown(&mut self.journal,&mut emit).await?;
                        return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                    }
                    setup = children.drive(&mut self.journal,&mut emit,async {
                        selection?;
                        // Resolve inside the setup future so a resolution
                        // failure keeps the existing setup error path (journal
                        // + retry classification), exactly as stream_chat did.
                        let protocol = self.client.resolved_protocol(&self.model)?;
                        let stream = self.client
                            .stream_chat_projected_with_notice(
                                protocol,
                                self.model.clone(),
                                projection,
                                &request_options,
                                media_notice.as_ref(),
                            )
                            .await?;
                        Ok::<(ProviderStream, ProviderProtocol), crate::provider::ProviderError>(
                            (stream, protocol),
                        )
                    }) => setup?,
                };
                let (mut stream, protocol) = match setup {
                    Ok((stream, protocol)) => (stream, protocol),
                    Err(error) => {
                        self.journal.emit(
                            "provider_error",
                            serde_json::json!({
                                "request_id": request_id,
                                "turn_id": turn_id,
                                "stage": "setup",
                                "error": error.to_string(),
                            }),
                        )?;
                        if cancellation.is_now() {
                            children.shutdown(&mut self.journal, &mut emit).await?;
                            return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                        }
                        if !may_have_output
                            && !cancellation.is_cancelled()
                            && !cancellation.message_stop_requested()
                            && accepted_calls == settled_calls
                            && self.switch_after_refusal(&error, &mut emit)?
                        {
                            continue 'request;
                        }
                        may_have_output |= error.may_have_output_on_retry();
                        let ceiling_reached = retry_budget.objective_ceiling_reached();
                        let Some((class, stage)) = error.setup_retry_class_for_objective(
                            accepted_calls,
                            retry_budget.total_retries(),
                            may_have_output,
                            ceiling_reached,
                        ) else {
                            let message = if ceiling_reached {
                                format!(
                                    "retry ceiling reached for this objective ({prior_retries} retries already journaled, {} in total): {error}",
                                    prior_retries.saturating_add(retry_budget.total_retries())
                                )
                            } else {
                                format!("provider stream could not start: {error}")
                            };
                            children.shutdown(&mut self.journal, &mut emit).await?;
                            return self.fail_turn(
                                EngineError::ProviderSetup {
                                    provider_code: error.diagnostic_code(),
                                    http_status: error.http_status(),
                                    attempt: retry_budget.total_retries(),
                                    request_id: request_id.clone(),
                                    source: error.to_string(),
                                    classification: error.terminal_classification(),
                                    message,
                                },
                                turn_id,
                                receipts,
                                &mut emit,
                            );
                        };
                        let step = retry_budget.delay_step(stage);
                        let mut delay = error.retry_delay(class, step);
                        if stage == RetryStage::SetupTimeout && accepted_calls == settled_calls {
                            if cancellation.message_stop_requested() {
                                children.shutdown(&mut self.journal, &mut emit).await?;
                                return self
                                    .cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                            }
                            if let Some(axis) = check_budget(iteration, requests) {
                                children.shutdown(&mut self.journal, &mut emit).await?;
                                return self.stop_for_budget(
                                    turn_id,
                                    axis,
                                    Value::Null,
                                    requests,
                                    receipts,
                                    &mut emit,
                                );
                            }
                            // Wake for an explicit turn deadline even on a long Retry-After.
                            // The top of the request loop checks the budget before sending.
                            if let Some(limit) = budget.max_seconds {
                                delay = delay.min(
                                    std::time::Duration::from_secs(limit)
                                        .saturating_sub(started.elapsed()),
                                );
                            }
                        }
                        match self
                            .retry_after_provider_error(
                                stage,
                                &error.to_string(),
                                class,
                                error.http_status(),
                                error.setup_retry_billing_risk(),
                                delay,
                                &mut retry_budget,
                                // Setup stage: this attempt produced no
                                // stream and no calls, so replaying it
                                // cannot duplicate an effect. The only
                                // barrier is unsettled prior calls —
                                // unlike the stream stage, where the
                                // blanket non-Responses barrier stays.
                                accepted_calls != settled_calls,
                                cancellation,
                                turn_id,
                                children,
                                &mut emit,
                            )
                            .await?
                        {
                            RetryDisposition::Retry => {
                                text.rewind_attempt(attempt_text);
                                facts = attempt_facts.clone();
                                continue 'request;
                            }
                            RetryDisposition::Cancelled => {
                                children.shutdown(&mut self.journal, &mut emit).await?;
                                return self
                                    .cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                            }
                            RetryDisposition::Terminal => {
                                let message = if retry_budget.ceiling_hit() {
                                    format!(
                                        "retry ceiling reached for this objective ({prior_retries} retries already journaled, {} in total): {error}",
                                        prior_retries.saturating_add(retry_budget.total_retries())
                                    )
                                } else {
                                    format!(
                                        "provider stream could not start after {} retries: {error}",
                                        retry_budget.total_retries()
                                    )
                                };
                                children.shutdown(&mut self.journal, &mut emit).await?;
                                return self.fail_turn(
                                    EngineError::ProviderSetup {
                                        provider_code: error.diagnostic_code(),
                                        http_status: error.http_status(),
                                        attempt: retry_budget.total_retries(),
                                        request_id: request_id.clone(),
                                        source: error.to_string(),
                                        classification: error.terminal_classification(),
                                        message,
                                    },
                                    turn_id,
                                    receipts,
                                    &mut emit,
                                );
                            }
                        }
                    }
                };
                // Fresh attempt-local state: a retry must not append the
                // failed attempt's text or half-assembled tool calls to the
                // successful answer. A terminal interruption retains the
                // current attempt instead of rewinding it.
                iteration_text.clear();
                tool_calls.clear();
                finished = false;
                finish_reason = None;
                let mut reasoning_since: Option<Instant> = None;
                loop {
                    let event = tokio::select! {
                        // Use the same immediate-stop precedence as setup.
                        biased;
                        _ = cancellation.now_cancelled() => {
                            self.flush_child_delta()?;
                            self.record_provider_cancelled(&request_id, turn_id, "stream")?;
                            children.shutdown(&mut self.journal,&mut emit).await?;
                            return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                        }
                        event = children.drive(&mut self.journal,&mut emit,stream.next()) => event?,
                    };
                    if let Some(text) = media_notice.as_ref().and_then(|notice| notice.text()) {
                        if !self.noted_for_latest_media(&text) {
                            self.emit_note(&text, &mut emit)?;
                        }
                        media_notice = None;
                    }
                    let Some(event) = event else { break };
                    let mut provider_event = match event {
                        Ok(event) => event,
                        Err(error) => {
                            self.flush_child_delta()?;
                            if cancellation.is_cancelled() {
                                self.record_provider_cancelled(&request_id, turn_id, "stream")?;
                                children.shutdown(&mut self.journal, &mut emit).await?;
                                return self
                                    .cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                            }
                            self.journal.emit(
                                "provider_error",
                                serde_json::json!({
                                    "request_id": request_id,
                                    "turn_id": turn_id,
                                    "stage": "stream",
                                    "error": error.to_string(),
                                }),
                            )?;
                            if !may_have_output
                                && !cancellation.message_stop_requested()
                                && accepted_calls == settled_calls
                                && self.switch_after_refusal(&error, &mut emit)?
                            {
                                continue 'request;
                            }
                            may_have_output |= error.may_have_output_on_retry();
                            let Some(class) = error.retry_class() else {
                                children.shutdown(&mut self.journal, &mut emit).await?;
                                return self.fail_turn_with_artifacts(
                                    EngineError::ProviderStream {
                                        provider_code: error.diagnostic_code(),
                                        http_status: error.http_status(),
                                        message: format!("provider stream failed: {error}"),
                                        classification: error.terminal_classification(),
                                    },
                                    turn_id,
                                    &text.salvage,
                                    &facts,
                                    receipts,
                                    &mut emit,
                                );
                            };
                            match self
                                .retry_after_provider_error(
                                    RetryStage::Stream,
                                    &error.to_string(),
                                    class,
                                    error.http_status(),
                                    error.stream_retry_billing_risk(),
                                    error.retry_delay(class, retry_budget.retries_used()),
                                    &mut retry_budget,
                                    error.effect_risk(accepted_calls, settled_calls),
                                    cancellation,
                                    turn_id,
                                    children,
                                    &mut emit,
                                )
                                .await?
                            {
                                RetryDisposition::Retry => {
                                    text.rewind_attempt(attempt_text);
                                    facts = attempt_facts.clone();
                                    continue 'request;
                                }
                                RetryDisposition::Cancelled => {
                                    children.shutdown(&mut self.journal, &mut emit).await?;
                                    return self
                                        .cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                                }
                                RetryDisposition::Terminal => {
                                    children.shutdown(&mut self.journal, &mut emit).await?;
                                    return self.fail_turn_with_artifacts(
                                        EngineError::ProviderStream {
                                            provider_code: error.diagnostic_code(),
                                            http_status: error.http_status(),
                                            message: format!(
                                                "provider stream failed after {} retries: {error}",
                                                retry_budget.total_retries()
                                            ),
                                            classification: error.terminal_classification(),
                                        },
                                        turn_id,
                                        &text.salvage,
                                        &facts,
                                        receipts,
                                        &mut emit,
                                    );
                                }
                            }
                        }
                    };
                    may_have_output = true;
                    if let ProviderEvent::Text(delta) = &provider_event {
                        iteration_text.push_str(delta);
                        text.push(delta);
                        if self.subagent_depth > 0 && !delta.is_empty() {
                            self.spool_child_delta(turn_id, None, delta)?;
                        }
                        emit(EngineEvent::AssistantDelta {
                            text: delta.clone(),
                        });
                    }
                    if let ProviderEvent::Thinking {
                        text,
                        signature,
                        summary,
                    } = &mut provider_event
                    {
                        // Only the protocol's turn-local collector may retain a signature.
                        *signature = None;
                        facts.thinking.push_str(text);
                        if !text.is_empty() {
                            let since = *reasoning_since.get_or_insert_with(Instant::now);
                            let elapsed_ms =
                                u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX);
                            if self.subagent_depth > 0 {
                                self.spool_child_delta(
                                    turn_id,
                                    Some((&request_id, *summary, elapsed_ms)),
                                    text,
                                )?;
                            }
                            emit(EngineEvent::ReasoningDelta {
                                request_id: request_id.clone(),
                                text: text.clone(),
                                summary: *summary,
                                elapsed_ms,
                            });
                        }
                    }
                    if let ProviderEvent::Usage(usage) = &provider_event {
                        facts.usage = Some(usage.clone());
                        // F6a4: fold this sample into the attempt's one
                        // observation. The resolved protocol decides how the
                        // sample's dimensions compose (see
                        // [`RequestContextUsage::absorb`]).
                        attempt_context.absorb(protocol, usage);
                        // B4(b3): fold only the attempt's growing maximum into
                        // the turn total, so cumulative or repeated provider
                        // samples are never double-counted.
                        let attempt_total = attempt_tally.observe(usage);
                        if attempt_total > attempt_tokens {
                            tokens_used =
                                tokens_used.saturating_add(attempt_total - attempt_tokens);
                            attempt_tokens = attempt_total;
                        }
                    }
                    if let ProviderEvent::FinishMetadata(metadata) = &provider_event {
                        facts.finish_metadata = Some(metadata.clone());
                    }
                    if let ProviderEvent::Error(message) = &provider_event {
                        self.flush_child_delta()?;
                        emit(EngineEvent::Provider(provider_event.clone()));
                        self.journal.emit(
                            "provider_error",
                            serde_json::json!({
                                "request_id": request_id,
                                "turn_id": turn_id,
                                "stage": "provider",
                                "error": message,
                            }),
                        )?;
                        // Python classifies `stage=provider` (a provider-side
                        // fault such as a leaked-only generation) as a server
                        // class and retries it through the bounded path.
                        match self
                            .retry_after_provider_error(
                                RetryStage::Provider,
                                message,
                                RetryClass::Server,
                                None,
                                RetryBillingRisk::Unknown,
                                RetryClass::Server.delay(retry_budget.retries_used()),
                                &mut retry_budget,
                                accepted_calls != 0,
                                cancellation,
                                turn_id,
                                children,
                                &mut emit,
                            )
                            .await?
                        {
                            RetryDisposition::Retry => {
                                text.rewind_attempt(attempt_text);
                                facts = attempt_facts.clone();
                                continue 'request;
                            }
                            RetryDisposition::Cancelled => {
                                children.shutdown(&mut self.journal, &mut emit).await?;
                                return self
                                    .cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                            }
                            RetryDisposition::Terminal => {
                                children.shutdown(&mut self.journal, &mut emit).await?;
                                return self.fail_turn_with_artifacts(
                                    EngineError::ProviderMessage {
                                        message: message.clone(),
                                    },
                                    turn_id,
                                    &text.salvage,
                                    &facts,
                                    receipts,
                                    &mut emit,
                                );
                            }
                        }
                    }
                    if let ProviderEvent::Artifact(raw) = &provider_event {
                        // M1 retention policy: record a typed NotRetained envelope
                        // (identity + canonical digest + lifecycle). Raw provider
                        // bytes are NEVER journaled here — protected storage and
                        // BoundedRaw/ProtectedRef journaling are later signed gates.
                        accumulate_provider_artifact(
                            &self.model,
                            &mut facts,
                            raw,
                            &request_id,
                            protocol,
                            &mut artifact_ordinal,
                        );
                        continue;
                    }
                    if let ProviderEvent::ToolCall(call) = &provider_event {
                        self.flush_child_delta()?;
                        tool_calls.push(call.clone());
                    }
                    if let ProviderEvent::Finish(reason) = &provider_event {
                        self.flush_child_delta()?;
                        finished = true;
                        finish_reason = Some(reason.clone());
                    }
                    emit(EngineEvent::Provider(provider_event));
                }
                self.flush_child_delta()?;
                if cancellation.is_now() {
                    self.record_provider_cancelled(&request_id, turn_id, "stream")?;
                    children.shutdown(&mut self.journal, &mut emit).await?;
                    return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                }
                break (request_id, protocol);
            };
            if !finished {
                self.journal.emit(
                    "provider_error",
                    serde_json::json!({
                        "request_id": request_id,
                        "turn_id": turn_id,
                        "stage": "completion",
                        "error": "provider stream ended without a finish event",
                    }),
                )?;
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.fail_turn_with_artifacts(
                    EngineError::ProviderIncomplete {
                        message: "provider stream ended without a finish event".into(),
                    },
                    turn_id,
                    &text.salvage,
                    &facts,
                    receipts,
                    &mut emit,
                );
            }
            // F6a4: the completion witness carries the attempt's observation
            // additively — the request identity it belongs to, the model this
            // attempt dispatched, the window frozen at dispatch (absent when
            // none was attributable), and the reported input when the provider
            // gave one. An absent observation means the provider reported no
            // input for this attempt; it is never another attempt's counters.
            let mut done_fields = serde_json::json!({
                "request_id": request_id,
                "turn_id": turn_id,
                "context_n": attempt_context_n,
                "model": self.model,
                "finish_reason": finish_reason.as_ref().map(finish_reason_name),
            });
            {
                let fields = done_fields
                    .as_object_mut()
                    .expect("provider_done fields are an object");
                if let Some(window) = self.model_limits.window() {
                    fields.insert("context_window".into(), Value::from(window));
                }
                if let Ok(protocol) = self.client.resolved_protocol(&self.model) {
                    fields.insert("protocol".into(), Value::from(protocol.as_str()));
                }
                fields.insert(
                    "route".into(),
                    Value::from(self.client.route_fingerprint(&self.model)),
                );
                if let Some(usage) = attempt_context.observation() {
                    fields.insert(
                        "context_usage".into(),
                        serde_json::to_value(usage).expect("ContextUsage serializes to JSON"),
                    );
                }
                // Inclusive cache breakdowns (OpenAI/Gemini) cannot ride
                // ContextUsage without double-counting; the normalized
                // observation carries them separately, one per request_id.
                if let Some(normalized) = attempt_context.observation_normalized() {
                    fields.insert(
                        "usage".into(),
                        serde_json::to_value(normalized)
                            .expect("NormalizedUsage serializes to JSON"),
                    );
                } else if attempt_context.normalized_suppressed() {
                    fields.insert("usage_suppressed".into(), Value::Bool(true));
                }
                // Economic decision telemetry for THIS request's assembly
                // (budget counters live in the volatile tail; this row is
                // the durable record the next assemblies price against).
                if let Some(pressure) = &economic_stats {
                    if !pressure.rungs.is_empty() {
                        fields.insert(
                            "rungs".into(),
                            serde_json::to_value(&pressure.rungs).expect("rungs serialize to JSON"),
                        );
                    }
                    if let Some(target) = pressure.economic_target {
                        let micro = &pressure.micro_compact;
                        fields.insert(
                            "economic".into(),
                            serde_json::json!({
                                "target": target,
                                "protected_tokens": micro.economic_protected_tokens,
                                "high": micro.economic_high_tokens,
                                "low": micro.economic_low_tokens,
                                "stable_tokens": micro.economic_stable_tokens,
                                "candidate_tokens": micro.economic_candidate_tokens,
                                "marginal_gain": micro.economic_marginal_gain,
                                "minimum_gain": micro.economic_minimum_gain,
                                "lost_suffix_tokens": micro.economic_lost_suffix_tokens,
                                "cache_ratio": micro.economic_cache_ratio,
                                "remaining_requests": micro.economic_remaining_requests,
                                "decision": pressure.economic_decision,
                                "physical_evicted_protected": micro.physical_evicted_protected,
                                "final_tokens": pressure.final_tokens,
                                "fits": pressure.fits,
                                "static_floor_error": pressure.static_floor_error,
                                "tools_hash": pressure.economic_tools_hash,
                                "prefix_hash": pressure.economic_prefix_hash,
                            }),
                        );
                    }
                }
            }
            self.journal.emit("provider_done", done_fields)?;
            retry_budget.note_healthy_request();
            #[cfg(test)]
            {
                self.turn_retry_budget = Some(retry_budget);
            }
            // F6a4: this attempt's observation is complete and current.
            self.observe_provider_context(
                &mut emit,
                ProviderContextStage::Done,
                &request_id,
                turn_id,
                attempt_context_n,
                None,
                attempt_context.observation(),
            )?;
            // H1 observation: stream loop ended, `provider_done` durable.
            self.observe_phase(&mut emit, TurnPhase::Finalizing, receipts)?;
            // B4(b3): the attempt's reported usage may already exceed the
            // child cap. Stop before tool dispatch or a follow-up request is
            // billed; the budget row names the observed total.
            if let Some(cap) = token_cap.filter(|cap| tokens_used > *cap) {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.stop_for_token_budget(
                    turn_id,
                    tokens_used,
                    cap,
                    requests,
                    receipts,
                    &mut emit,
                );
            }
            // P10: `content_filter` (and every other provider-specific finish
            // reason) completes the turn with its partial text, exactly as the
            // Python oracle does. Only an explicit truncation (`length`) stays
            // a failed turn: the answer is known-incomplete and a silent
            // success would misrepresent it.
            if !matches!(
                finish_reason,
                Some(FinishReason::Stop | FinishReason::ToolCalls | FinishReason::Other(_))
            ) {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.fail_turn_with_artifacts(
                    EngineError::ProviderAbnormalFinish {
                        finish_reason: format!("{finish_reason:?}"),
                        message: format!("provider did not complete normally: {finish_reason:?}; pending tools were not executed"),
                    },
                    turn_id,
                    &text.salvage,
                    &facts,
                    receipts,
                    &mut emit,
                );
            }
            if matches!(finish_reason, Some(FinishReason::ToolCalls)) && tool_calls.is_empty() {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.fail_turn_with_artifacts(
                    EngineError::ProviderToolContinuation {
                        message: "provider requested tool continuation without any completed calls"
                            .into(),
                    },
                    turn_id,
                    &text.salvage,
                    &facts,
                    receipts,
                    &mut emit,
                );
            }
            // Validate atomically. A rejected prefix must never count as a
            // dispatched call when checking for unsettled effects next time.
            let mut batch_ids = HashSet::with_capacity(tool_calls.len());
            if tool_calls.iter().any(|call| {
                call.id.trim().is_empty()
                    || !batch_ids.insert(call.id.as_str())
                    || seen_call_ids.get(&call.id).is_some_and(|prior| {
                        accepted_calls != settled_calls || !prior.permits(protocol, call)
                    })
            }) {
                // Discard the whole batch. Distinguish broken correlation for
                // new work from a replay of already dispatched intents. Neither
                // is executable, but new work can be requested afresh after progress.
                let can_replan = if self.subagent_depth == 0 {
                    tool_calls.iter().any(|call| {
                        !seen_call_ids
                            .get(&call.id)
                            .is_some_and(|prior| prior.dispatched(call))
                    })
                } else {
                    self.effective_effects_scope() == EffectsScope::None
                };
                if can_replan
                    && !awaiting_valid_result
                    && identity_repairs < identity_limit
                    && settled_calls > 0
                    && accepted_calls == settled_calls
                    && facts.artifacts.is_empty()
                    && !cancellation.is_cancelled()
                    && !cancellation.message_stop_requested()
                    && check_budget(iteration.saturating_add(1), requests).is_none()
                {
                    if !text.salvage.is_empty() || facts.has_retained_fact() {
                        self.journal.emit(
                            "assistant",
                            terminal_assistant_fields(&text.salvage, turn_id, false, &facts),
                        )?;
                        if !text.salvage.is_empty() {
                            self.messages.push(ChatMessage {
                                role: "assistant".into(),
                                content: text.salvage.clone(),
                                ..Default::default()
                            });
                        }
                        text.commit();
                    }
                    facts.commit();
                    self.emit_note(
                        "Discarded a batch with missing or repeated tool call IDs. Requesting a new plan.",
                        &mut emit,
                    )?;
                    identity_repairs += 1;
                    awaiting_valid_result = true;
                    next_hint = Some("The last batch had missing or repeated tool call IDs. None of its calls ran. Use existing receipts, check for partial effects before retrying failed work and do not repeat completed actions. Request just one remaining tool call with a fresh unique ID.".into());
                    continue;
                }
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.fail_turn_with_artifacts(
                    EngineError::ToolCallIdentity {
                        message: "missing or repeated tool call id; batch was not executed".into(),
                    },
                    turn_id,
                    &text.salvage,
                    &facts,
                    receipts,
                    &mut emit,
                );
            }
            accepted_calls += tool_calls.len();
            for call in &tool_calls {
                seen_call_ids
                    .entry(call.id.clone())
                    .or_insert_with(|| ProviderSlot {
                        numbered: ProviderSlot::numbered(protocol, call),
                        intents: HashSet::new(),
                    });
            }
            if cancellation.message_stop_requested() {
                let discarded = tool_calls
                    .iter()
                    .map(|call| call.id.clone())
                    .collect::<Vec<_>>();
                // The batch is discarded before it is journaled, so this
                // iteration's text is still salvage: `preserved` and the
                // partial assistant both derive from it (contract B1).
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.cancel_turn_with_facts(
                    &text, &facts, turn_id, receipts, &mut emit, discarded,
                );
            }
            if !tool_calls.is_empty() || matches!(finish_reason, Some(FinishReason::ToolCalls)) {
                // Plan §4.3: the provider ID is saved and the internal ID is
                // replaced BEFORE the assistant event is journaled, so every
                // downstream receipt (action, tool_result, provider request)
                // speaks one internal identity. The convention matches the
                // converted Python journals: `call_{journal_event_count}_{index}`.
                // The numeric prefix is this runtime's own journal event count
                // at assistant-emit time, so a converted session continues its
                // numbering space instead of restarting it.
                self.journal.refresh()?;
                let call_base = self.journal.event_count();
                for (call_index, call) in tool_calls.iter_mut().enumerate() {
                    let provider_id = call.id.clone();
                    call.id = format!("call_{call_base}_{call_index}");
                    call.provider_id = Some(provider_id);
                    emit(EngineEvent::ToolCall {
                        call_id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    });
                }
                self.client.bind_response_calls(&self.model, &tool_calls);
                let mut batch_assistant = serde_json::json!({
                    "text":iteration_text,"turn_id":turn_id,"request_id":request_id,
                    "thinking":facts.thinking,"thinking_signature":null,
                    "usage":facts.usage,"finish_metadata":facts.finish_metadata,
                    "tool_calls":tool_calls.iter().map(|call| {
                        let mut entry=serde_json::Map::new();
                        entry.insert("id".into(),Value::String(call.id.clone()));
                        entry.insert("name".into(),Value::String(call.name.clone()));
                        entry.insert("arguments".into(),call.arguments.clone());
                        if let Some(provider_id)=&call.provider_id {
                            entry.insert("provider_id".into(),Value::String(provider_id.clone()));
                        }
                        if call.args_repaired {
                            entry.insert("args_repaired".into(),Value::Bool(true));
                        }
                        if let Some(error)=&call.error {
                            entry.insert("kepik_error".into(),Value::String(error.clone()));
                        }
                        Value::Object(entry)
                    }).collect::<Vec<_>>(),
                });
                // M1 retention: typed artifact envelopes ride the batch assistant
                // exactly once (additive — absent when no artifacts were observed).
                if !facts.artifacts.is_empty() {
                    batch_assistant["provider_artifacts"] = serde_json::json!(facts.artifacts);
                }
                self.journal.emit("assistant", batch_assistant)?;
                // H1 observation: the batch assistant row is durable.
                self.observe_phase(&mut emit, TurnPhase::ToolBatch, receipts)?;
                // The batch assistant journaled exactly this iteration's text:
                // from here on no cancel/fail path may append it again. The same
                // commit discipline clears the fact buffer (contract B4): these
                // artifacts/thinking/usage/finish are now durable, never re-journaled.
                text.commit();
                facts.commit();
                if children.writers().is_empty() && !tool_calls.iter().any(|c| c.name == "spawn") {
                    self.tool_host.prewarm_read_batch(&tool_calls);
                }
                let visible_text = !iteration_text.trim().is_empty();
                self.messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: iteration_text,
                    tool_call_id: None,
                    tool_calls: Some(
                        tool_calls
                            .iter()
                            .map(|call| crate::provider::ChatToolCall {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                arguments: call.arguments.clone(),
                            })
                            .collect(),
                    ),
                    ..Default::default()
                });
                let mut settled_spawns = std::collections::VecDeque::new();
                let mut readers_only = false;
                let mut abort_siblings = false;
                let mut batch_had_success = false;
                let mut batch_had_non_benign_failure = false;
                let mut batch_had_uncertain = false;
                let mut moving_files = Vec::new();
                for call_index in 0..tool_calls.len() {
                    let call = &tool_calls[call_index];
                    // Message-stop between sibling dispatches (contract B2):
                    // no unstarted call may execute — not even reads — and
                    // each gets exactly one truthful not-executed receipt.
                    if settled_spawns.is_empty()
                        && (cancellation.is_cancelled() || cancellation.message_stop_requested())
                    {
                        let discarded = tool_calls[call_index..]
                            .iter()
                            .map(|pending| pending.id.clone())
                            .collect::<Vec<_>>();
                        self.record_unexecuted_calls(
                            &tool_calls[call_index..],
                            if cancellation.is_cancelled() {
                                "turn cancelled before this call"
                            } else {
                                "message stop requested before this call"
                            },
                            turn_id,
                            &mut emit,
                            &mut receipts,
                        )
                        .await?;
                        children.shutdown(&mut self.journal, &mut emit).await?;
                        return self.cancel_turn_with_facts(
                            &text, &facts, turn_id, receipts, &mut emit, discarded,
                        );
                    }
                    // Count dispatches rather than the provider's proposed batch.
                    // An earlier edit can change the inputs. A skipped sibling
                    // must not spend any of the command's retry budget.
                    let key = crate::tools::model::canonical_intent_fingerprint(
                        &call.name,
                        &call.arguments,
                    );
                    if let Some(repeat) = no_progress
                        .observe(&call.name, &key)
                        .or_else(|| no_progress.observe_near(&call.name, &key))
                    {
                        let hint = no_progress.take_replan_hint(&repeat);
                        let blocked_reason = if repeat.near {
                            "no progress after near-identical probes"
                        } else {
                            "no progress after repeated identical calls"
                        };
                        settled_calls += self
                            .record_unexecuted_calls(
                                std::slice::from_ref(call),
                                hint.as_deref().unwrap_or(blocked_reason),
                                turn_id,
                                &mut emit,
                                &mut receipts,
                            )
                            .await?;
                        settled_calls += self
                            .record_unexecuted_calls(
                                &tool_calls[call_index + 1..],
                                "an earlier call was blocked for repetition",
                                turn_id,
                                &mut emit,
                                &mut receipts,
                            )
                            .await?;
                        if hint.is_some() {
                            // All calls have receipts. Return through the usual
                            // cancellation and budget checks before replanning.
                            break;
                        }
                        let message = if repeat.near {
                            format!(
                                "no progress: {} repeated a near-identical probe with no state change ({} attempts)",
                                repeat.tool, repeat.repeats
                            )
                        } else {
                            format!(
                                "no progress: {} was requested again with identical arguments ({} attempts)",
                                repeat.tool, repeat.repeats
                            )
                        };
                        children.shutdown(&mut self.journal, &mut emit).await?;
                        return self.fail_turn_with_artifacts(
                            EngineError::ContinuationExhausted { message },
                            turn_id,
                            &text.salvage,
                            &facts,
                            receipts,
                            &mut emit,
                        );
                    }
                    if let Some(slot) = call
                        .provider_id
                        .as_ref()
                        .and_then(|id| seen_call_ids.get_mut(id))
                    {
                        slot.intents.insert(key.clone());
                    }
                    // B4(b2): a gated spawn is served by the engine itself (a
                    // nested child turn), not by the tool host, so the engine
                    // owns its `action`/`tool_result` rows. With the gate OFF
                    // the host keeps only its named refusal for the call.
                    let engine_spawn = call.name == "spawn" && self.subagents;
                    let wait =
                        self.subagents && call.name == "wait_agent" && !self.solo_for_turn(turn_id);
                    let peer_send = self.peer.is_some() && call.name == subagent_messages::SEND;
                    let session_call = self.serves_session_tool(call);
                    if (wait
                        || session_call
                        || (!self.tool_host.owns_receipts() && self.tool_host.may_execute()))
                        && !engine_spawn
                        && !peer_send
                    {
                        self.journal.emit(
                            "action",
                            serde_json::json!({
                                "call_id": call.id,
                                "name": call.name,
                                "arguments": call.arguments,
                                "turn_id": turn_id,
                            }),
                        )?;
                    }
                    let check_started_at = crate::quality::check_runner::unix_millis();
                    // A command that ran over files still being changed proves
                    // nothing about their final state.
                    let writers = if call.name == "exec" {
                        children.writers()
                    } else {
                        Vec::new()
                    };
                    let mut result = if wait {
                        children
                            .wait(
                                &mut self.journal,
                                &mut emit,
                                call,
                                cancellation,
                                &self.steering_port,
                            )
                            .await?
                    } else if session_call {
                        self.execute_session_tool(
                            call,
                            turn_id,
                            plan.as_mut().expect("session tools enabled"),
                            &mut emit,
                        )?
                    } else if engine_spawn {
                        if settled_spawns.is_empty() {
                            if let (None, Some(pool), Some(capacity)) = (
                                &self.child_requests,
                                &children.pool,
                                budget.child_capacity(requests),
                            ) {
                                pool.restrict(capacity);
                            }
                            settled_spawns = self
                                .dispatch_group(
                                    &tool_calls[call_index..],
                                    &[],
                                    turn_id,
                                    cancellation,
                                    &mut emit,
                                    children,
                                )
                                .await?;
                        }
                        settled_spawns
                            .pop_front()
                            .expect("a spawn batch contains its first call")
                    } else if peer_send {
                        self.send_peer_message(call, turn_id, &mut emit)?
                    } else {
                        children
                            .drive(
                                &mut self.journal,
                                &mut emit,
                                self.tool_host.execute_cancellable(call, cancellation),
                            )
                            .await?
                    };
                    // A message-stop observed after a dispatch completes still
                    // ends the turn at this boundary (contract B2): the running
                    // call's receipt is truthful (it ran), and remaining
                    // siblings are discarded with not-executed receipts on the
                    // next loop iteration's pre-dispatch check.
                    let cancelled_after_execution =
                        cancellation.is_cancelled() || cancellation.message_stop_requested();
                    if (wait || session_call || !self.tool_host.owns_receipts())
                        && !engine_spawn
                        && !peer_send
                    {
                        // R2 (F.3): non-owning hosts do not run the serving
                        // boundary, so apply the same policy here BEFORE the
                        // journal emit and the model push. The seam's storage
                        // writers then redact identically on both backends, so
                        // the live model view equals the journal/resumed view
                        // (spans out of model context, announced). Owning hosts
                        // already served the result; do not re-apply.
                        crate::tools::redact::serve_tool_result(&mut result);
                        self.journal.emit(
                            "tool_result",
                            serde_json::json!({
                                "call_id": result.call_id,
                                "name": result.name,
                                "status": result.status,
                                "executed": result.executed,
                                "error_kind": result.error_kind,
                                "text": result.text,
                                "meta": result.meta,
                                "turn_id": turn_id,
                            }),
                        )?;
                    }
                    self.client.note_tool_status(&result.call_id, result.status);
                    self.messages.push(ChatMessage {
                        role: "tool".into(),
                        content: result.text.clone(),
                        tool_call_id: Some(result.call_id.clone()),
                        tool_name: Some(result.name.clone()),
                        tool_calls: None,
                        ..Default::default()
                    });
                    // H1 observation: the batch entered Execute at the first
                    // settled dispatch; each receipt advances the sibling
                    // receipt observation on the same Execute variant (the
                    // action/receipt rows are already durable when control
                    // returns from a receipt-owning host).
                    receipts = receipts.saturating_add(1);
                    if !matches!(
                        result.status,
                        crate::ToolStatus::Uncertain | crate::ToolStatus::Running
                    ) {
                        settled_calls += 1;
                    }
                    self.observe_phase(&mut emit, TurnPhase::Execute, receipts)?;
                    if aborts_tool_batch(&result) {
                        // Keep a barrier even after the next success. Never skip
                        // over a writer to read what it was supposed to change.
                        // Timeouts and unknown effects still stop the entire tail.
                        if matches!(
                            CommandFailure::from_result(&result),
                            Some(CommandFailure::Exited | CommandFailure::NotStarted)
                        ) || independent_reader(call, self.tool_host.as_ref(), self.subagents)
                        {
                            readers_only = true;
                        } else {
                            abort_siblings = true;
                        }
                    }
                    if result.status == crate::ToolStatus::Succeeded {
                        awaiting_valid_result = false;
                        batch_had_success = true;
                    } else if result.status == crate::ToolStatus::BenignNoMatch {
                        batch_had_success = true;
                    } else if matches!(result.status, crate::ToolStatus::Uncertain)
                        || matches!(
                            CommandFailure::from_result(&result),
                            Some(CommandFailure::Deadline | CommandFailure::UnknownEffects)
                        )
                    {
                        batch_had_uncertain = true;
                    } else if matches!(
                        result.status,
                        crate::ToolStatus::Failed
                            | crate::ToolStatus::Rejected
                            | crate::ToolStatus::Denied
                    ) {
                        batch_had_non_benign_failure = true;
                    }
                    if let Some(command) = call.arguments["cmd"].as_str() {
                        no_progress.record_command(command, &result);
                    }
                    if let Some(path) = call.arguments["path"].as_str() {
                        no_progress.record_publication(path, &result);
                    }
                    if let Some(window) = &mut progress {
                        window.observe(iteration, &key, &call.arguments, &result);
                    }
                    no_progress.after_result(&key, &result);
                    if writers.is_empty() {
                        self.maybe_record_quality_check(call, &result, turn_id, check_started_at)?;
                    } else if result.executed {
                        moving_files = writers;
                    }
                    emit(EngineEvent::ToolResult(result));
                    // Already-started siblings have real terminal receipts.
                    // Drain them in provider order before skipping any later calls.
                    if !settled_spawns.is_empty() {
                        continue;
                    }
                    if engine_spawn {
                        children
                            .drive(&mut self.journal, &mut emit, std::future::ready(()))
                            .await?;
                    }
                    if cancelled_after_execution {
                        if call_index + 1 < tool_calls.len() {
                            let discarded = tool_calls[call_index + 1..]
                                .iter()
                                .map(|pending| pending.id.clone())
                                .collect::<Vec<_>>();
                            self.record_unexecuted_calls(
                                &tool_calls[call_index + 1..],
                                if cancellation.is_cancelled() {
                                    "turn cancelled before this call"
                                } else {
                                    "message stop requested before this call"
                                },
                                turn_id,
                                &mut emit,
                                &mut receipts,
                            )
                            .await?;
                            children.shutdown(&mut self.journal, &mut emit).await?;
                            return self.cancel_turn_with_facts(
                                &text, &facts, turn_id, receipts, &mut emit, discarded,
                            );
                        }
                        children.shutdown(&mut self.journal, &mut emit).await?;
                        return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                    }
                    if call_index + 1 < tool_calls.len()
                        && (abort_siblings
                            || (readers_only
                                && !independent_reader(
                                    &tool_calls[call_index + 1],
                                    self.tool_host.as_ref(),
                                    self.subagents,
                                )))
                    {
                        settled_calls += self
                            .record_unexecuted_calls(
                                &tool_calls[call_index + 1..],
                                "sibling call failed; this call did not start. Check partial effects of the earlier call. A shell command can change state even when intended as a check. Request only the missing work in a separate batch.",
                                turn_id,
                                &mut emit,
                                &mut receipts,
                            )
                            .await?;
                        break;
                    }
                }
                // Read the current batch before finish_batch clears its flags.
                // A silence reminder can land on the same step. Keep both.
                let checkpoint = if batch_had_success
                    && !batch_had_uncertain
                    && !batch_had_non_benign_failure
                    && self.subagent_depth == 0
                {
                    no_progress.synthesis_hint()
                } else {
                    None
                };
                next_hint = no_progress.finish_batch(visible_text);
                if let Some(hint) = next_hint.as_deref() {
                    let is_probe_failure_nag = hint.starts_with("The failed command supplied")
                        || hint.starts_with("An input was missing.")
                        || hint.starts_with("Consecutive batches failed or were refused.");
                    if is_probe_failure_nag
                        && ((batch_had_success && !batch_had_uncertain)
                            || last_failure_hint.as_deref() == Some(hint))
                    {
                        next_hint = None;
                    } else if is_probe_failure_nag {
                        last_failure_hint = Some(hint.to_owned());
                    } else if batch_had_success && !batch_had_non_benign_failure {
                        last_failure_hint = None;
                    }
                } else if batch_had_success && !batch_had_non_benign_failure {
                    last_failure_hint = None;
                }
                let overlap = (!moving_files.is_empty()).then(|| {
                    format!(
                        "A command ran while {} could still change files. After that report, run any check again before relying on it.",
                        moving_files.join(", ")
                    )
                });
                for extra in [checkpoint, overlap].into_iter().flatten() {
                    next_hint = Some(match next_hint {
                        Some(hint) => format!("{hint} {extra}"),
                        None => extra,
                    });
                }
                continue;
            }
            no_progress.reset_advice();
            if cancellation.message_stop_requested() {
                children.shutdown(&mut self.journal, &mut emit).await?;
                return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
            }
            // A note queued while the child was answering shares the normal
            // continuation boundary and the same step, time and token caps.
            // Leave steering queued if no follow-up request can read it.
            let can_continue = check_budget(iteration.saturating_add(1), requests).is_none();
            let uncollected = !children.outstanding().is_empty();
            let collect_children = can_continue && uncollected;
            if uncollected
                || (can_continue && self.steering_port.has_pending().await?)
                || self
                    .peer
                    .as_ref()
                    .is_some_and(|peer| peer.pending_or_close(can_continue))
            {
                let mut boundary_assistant = serde_json::json!({
                    "text": iteration_text,
                    "turn_id": turn_id,
                    "steer_boundary": can_continue,
                    "thinking": facts.thinking,
                    "thinking_signature": null,
                    "usage": facts.usage,
                    "finish_metadata": facts.finish_metadata,
                });
                if !facts.artifacts.is_empty() {
                    boundary_assistant["provider_artifacts"] = serde_json::json!(facts.artifacts);
                }
                self.journal.emit("assistant", boundary_assistant)?;
                self.messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: iteration_text.clone(),
                    tool_call_id: None,
                    tool_calls: None,
                    ..Default::default()
                });
                text.commit();
                facts.commit();
                if uncollected && !can_continue {
                    children.shutdown(&mut self.journal, &mut emit).await?;
                    emit(EngineEvent::AssistantCommitted {
                        text: text.observed,
                    });
                    return self.stop_for_budget(
                        turn_id,
                        check_budget(iteration.saturating_add(1), requests).unwrap_or("steps"),
                        Value::Null,
                        requests,
                        receipts,
                        &mut emit,
                    );
                }
                // A user may cancel the queued message between the wake-up
                // and the claim. Keep listening while the children finish.
                let steering = loop {
                    if collect_children && children.deliver(self, turn_id, &mut emit, true).await? {
                        continue 'iteration;
                    }
                    // Seam C (contract B5): cancellation linearizes before the claim.
                    let outcome = self
                        .inject_steering(turn_id, "C", cancellation, &mut emit)
                        .await?;
                    if !collect_children || outcome != SeamOutcome::Empty {
                        break outcome;
                    }
                };
                match steering {
                    SeamOutcome::Cancelled => {
                        children.shutdown(&mut self.journal, &mut emit).await?;
                        return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                    }
                    SeamOutcome::Injected => continue,
                    SeamOutcome::Empty
                        if self
                            .peer
                            .as_ref()
                            .is_some_and(|peer| peer.pending_or_close(true)) =>
                    {
                        continue
                    }
                    // The pending item was edited away or cancelled between
                    // the hint and the claim. The steer-boundary assistant is
                    // already the durable final answer: end the turn without
                    // an empty follow-up request or a second assistant row.
                    // The Empty arm falls through to the review hook below —
                    // Python falls through an empty message_end into review.
                    SeamOutcome::Empty => {
                        boundary_final = true;
                    }
                }
            }
            // M8a: the completion review runs AFTER Seam-C and BEFORE the
            // terminal, covering BOTH no-calls exits (the Empty arm above and
            // the normal exit below). When review is enabled the reviewed
            // answer is journaled first (`loop.py:904` journals the assistant
            // BEFORE `_review_completion` at `:1022`), the review rows follow,
            // then the continuation/wait notes — review rows always before any
            // continuation note. A `needs_work` verdict respins the SAME turn
            // with continuous requests/budget axes; blocked/unverified end it.
            if self.review.enabled {
                if let (Some(pool), Some(limit)) = (&root_pool, budget.max_requests) {
                    requests =
                        requests.max(limit.saturating_sub(1).saturating_sub(pool.remaining()));
                }
                if !boundary_final {
                    let mut review_assistant = serde_json::json!({
                        "text": iteration_text,
                        "turn_id": turn_id,
                        "thinking": facts.thinking,
                        "thinking_signature": null,
                        "usage": facts.usage,
                        "finish_metadata": facts.finish_metadata,
                    });
                    if !facts.artifacts.is_empty() {
                        review_assistant["provider_artifacts"] = serde_json::json!(facts.artifacts);
                    }
                    self.journal.emit("assistant", review_assistant)?;
                    self.messages.push(ChatMessage {
                        role: "assistant".into(),
                        content: iteration_text.clone(),
                        tool_call_id: None,
                        tool_calls: None,
                        ..Default::default()
                    });
                    text.commit();
                    facts.commit();
                    boundary_final = true;
                }
                final_text = iteration_text;
                match self
                    .completion_review(
                        turn_id,
                        &final_text,
                        turn_start_n,
                        cancellation,
                        &mut completion_reviews,
                        &mut requests,
                        budget.max_requests,
                    )
                    .await?
                {
                    ReviewFlow::Cancel => {
                        children.shutdown(&mut self.journal, &mut emit).await?;
                        return self.cancel_turn(&text, &facts, turn_id, receipts, &mut emit);
                    }
                    ReviewFlow::Continue(hint) => {
                        next_hint = Some(hint);
                        continue;
                    }
                    ReviewFlow::End(reason) => stop_reason = reason,
                }
            } else {
                final_text = iteration_text;
            }
            completed = true;
            break;
        }
        if !completed {
            children.shutdown(&mut self.journal, &mut emit).await?;
            return self.fail_turn_with_artifacts(
                EngineError::TurnFailed {
                    reason: "engine continuation did not complete".into(),
                },
                turn_id,
                &text.salvage,
                &facts,
                receipts,
                &mut emit,
            );
        }

        // QB: deterministic receipt-bound completion honesty (0 extra model calls).
        // Runs on the default path when the legacy LLM completion-review seam
        // (`self.review.enabled`) has not already adjudicated and committed the
        // assistant turn.
        let mut honesty_downgraded = false;
        if !self.review.enabled {
            self.journal.refresh()?;
            let honesty_decision = crate::quality::CompletionHonestyGate::evaluate_turn(
                &self.journal.evidence_events(),
                &final_text,
            );
            if !honesty_decision.is_not_applicable() {
                if honesty_decision.stop_reason().is_some() {
                    // The live commit spans the whole turn. Only the last provider
                    // reply is being qualified, not the prose before tool calls.
                    debug_assert!(text.observed.ends_with(&final_text));
                    text.observed
                        .truncate(text.observed.len() - final_text.len());
                    final_text = honesty_decision
                        .effective_narrative(&final_text)
                        .into_owned();
                    text.observed.push_str(&final_text);
                    honesty_downgraded = true;
                }
                if stop_reason == "done" {
                    if let Some(reason) = honesty_decision.stop_reason() {
                        stop_reason = reason;
                    }
                }
                self.journal.emit(
                    "quality_completion_honesty",
                    serde_json::json!({
                        "schema": crate::quality::schema::QUALITY_COMPLETION_HONESTY_SCHEMA,
                        "turn_id": turn_id,
                        "outcome": honesty_decision.outcome.as_str(),
                        "reasons": honesty_decision.reasons(),
                        "change_set_sha256": honesty_decision.change_set_sha256,
                        "claims_completion": honesty_decision.claims_completion,
                        "matched_receipt_count": honesty_decision.matched_receipt_count,
                    }),
                )?;
            }
        }

        if !boundary_final {
            let mut final_assistant = serde_json::json!({
                "text": final_text,
                "turn_id": turn_id,
                "thinking": facts.thinking,
                "thinking_signature": null,
                "usage": facts.usage,
                "finish_metadata": facts.finish_metadata,
            });
            if !facts.artifacts.is_empty() {
                final_assistant["provider_artifacts"] = serde_json::json!(facts.artifacts);
            }
            self.journal.emit("assistant", final_assistant)?;
            self.messages.push(ChatMessage {
                role: "assistant".into(),
                content: final_text,
                tool_call_id: None,
                tool_calls: None,
                ..Default::default()
            });
        } else if honesty_downgraded {
            self.journal.emit(
                "assistant",
                serde_json::json!({
                    "text": final_text,
                    "turn_id": turn_id,
                    "honesty_qualified": true,
                }),
            )?;
            if let Some(last) = self
                .messages
                .last_mut()
                .filter(|msg| msg.role == "assistant" && msg.tool_calls.is_none())
            {
                last.content = final_text;
            } else {
                self.messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: final_text,
                    tool_call_id: None,
                    tool_calls: None,
                    ..Default::default()
                });
            }
        }
        emit(EngineEvent::AssistantCommitted {
            text: text.observed,
        });
        // H1 observation: the terminal is decided; Closing is emitted
        // immediately before its witness `turn_end` row (journal_n 5 on the
        // clean turn).
        self.observe_phase(&mut emit, TurnPhase::Closing, receipts)?;
        self.journal.emit(
            "turn_end",
            serde_json::json!({ "reason": stop_reason, "turn_id": turn_id }),
        )?;
        emit(EngineEvent::TurnEnded {
            reason: stop_reason.into(),
            axis: None,
        });
        // M8a: the completion review can end the turn with `blocked` /
        // `unverified` through this same terminal. The live observation must
        // stay consistent with the durable projection (`engine_event.rs`
        // maps any non-`done` turn_end reason to Failed; the review tests
        // pin the projection). A `done` stop stays Complete byte-identically.
        if stop_reason == "done" {
            self.observe_phase(&mut emit, TurnPhase::Complete, receipts)?;
        } else {
            self.observe_phase(&mut emit, TurnPhase::Failed, receipts)?;
        }
        Ok(())
    }

    /// M8a: run the completion review over a no-calls exit and journal its
    /// rows (`review.py:225-429` + `loop.py:1022-1045`).
    ///
    /// Contract pins:
    /// - the review row (`review` kind) is journaled ONLY on the billed path
    ///   (Python's static gates early-return before `emit('review')` at
    ///   `:428`; the context-gate path DOES emit at `:354`);
    /// - every billed attempt and the fresh pass charge the loop-local
    ///   `requests` counter exactly like a main-loop request (Python
    ///   `client.requests += 1`);
    /// - review-call cancellation is scoped: a parent cancel observed here
    ///   returns [`ReviewFlow::Cancel`] and the CALLER runs the standard
    ///   cancellation terminal — the policy never cancels anything itself;
    /// - journal order is assistant (by the caller) → review → notes, so
    ///   review rows always precede any continuation note.
    ///
    /// The per-attempt "Reviewing completion…" announcement is stream-only in
    /// Python (`stream_cb`) and has NO Rust surface without `EngineEvent::Note`
    /// (P4-owned); the decision is journal note rows only.
    #[allow(clippy::too_many_arguments)]
    async fn completion_review(
        &mut self,
        turn_id: &str,
        final_text: &str,
        turn_start_n: i64,
        cancellation: &TurnCancellation,
        completion_reviews: &mut u32,
        requests: &mut u32,
        max_requests: Option<u32>,
    ) -> Result<ReviewFlow, EngineError> {
        self.journal.refresh()?;
        let events = self.journal.projection_values();
        let decision = review::decide(
            &self.review,
            &events,
            final_text,
            turn_start_n,
            *completion_reviews,
        );
        match decision {
            review::Decision::Skip(_) => Ok(ReviewFlow::End("done")),
            review::Decision::Static {
                review,
                spends_budget,
            } => {
                if spends_budget {
                    // The gate spends review budget too (review.py:277).
                    *completion_reviews += 1;
                }
                // Static verdicts journal NO review row (Python returns
                // before the emit); only the loop-level note/stop follows.
                self.apply_review_disposition(turn_id, final_text, review, false)
                    .await
            }
            review::Decision::Bill { request, fallback } => {
                *completion_reviews += 1;
                // Context gate (review.py:353-355): the fallback WITH the
                // gate error is journaled as the review row and returned —
                // no request is made, and this is never a silent skip.
                if request.estimate > self.review.available_input() {
                    let mut gated = fallback;
                    gated.review_error = Some(review::CONTEXT_GATE_ERROR.to_string());
                    return self
                        .apply_review_disposition(turn_id, final_text, gated, true)
                        .await;
                }
                let model = if request.model.is_empty() {
                    self.model.clone()
                } else {
                    request.model.clone()
                };
                #[cfg(test)]
                let plan = review::plan_attempts(self.review.backoff_scale);
                #[cfg(not(test))]
                let plan = review::plan_attempts(1.0);
                let mut errors: Vec<String> = Vec::new();
                let mut outcome: Option<review::ReviewOutcome> = None;
                // Set once a remote review attempt has actually started:
                // a later cancellation (mid-call or during the backoff
                // before a retry) journals `review_cancelled` so usage
                // coverage can honestly report the unobserved spend. A
                // cancellation before any engagement journals nothing.
                let mut review_engaged = false;
                for attempt in plan {
                    // This loop is sequential. No other request can take a
                    // slot during backoff, so check before waiting.
                    if max_requests.is_some_and(|limit| *requests >= limit) {
                        if cancellation.is_now() {
                            if review_engaged {
                                self.journal.emit(
                                    "review_cancelled",
                                    serde_json::json!({
                                        "outcome": "cancelled_after_engagement"
                                    }),
                                )?;
                            }
                            return Ok(ReviewFlow::Cancel);
                        }
                        if !review_engaged {
                            self.journal.emit("note", serde_json::json!({
                                "turn_id": turn_id,
                                "text": "The turn request budget was exhausted before completion review."
                            }))?;
                            return self
                                .apply_review_disposition(turn_id, final_text, fallback, false)
                                .await;
                        }
                        // Keep only errors from attempts that actually ran.
                        break;
                    }
                    if !attempt.backoff.is_zero() {
                        #[cfg(test)]
                        if let Some(hook) = &self.seam_hook {
                            hook("review_backoff", Some(&attempt.index.to_string()));
                        }
                        tokio::select! {
                            _ = cancellation.now_cancelled() => {
                                if review_engaged {
                                    self.journal.emit(
                                        "review_cancelled",
                                        serde_json::json!({"outcome": "cancelled_after_engagement"}),
                                    )?;
                                }
                                return Ok(ReviewFlow::Cancel);
                            }
                            _ = tokio::time::sleep(attempt.backoff) => {}
                        }
                    }
                    // Billed: charged identically to a main-loop request
                    // (review.py:384 → client.py:490).
                    *requests = requests.saturating_add(1);
                    let answer = {
                        #[cfg(test)]
                        let client = self.review_client.as_ref().unwrap_or(&self.client);
                        #[cfg(not(test))]
                        let client = &self.client;
                        let caller = review_provider::PolicyCaller::new(client);
                        caller
                            .policy_call(
                                &model,
                                request.system,
                                &request.payload,
                                attempt.max_tokens,
                                cancellation,
                            )
                            .await
                    };
                    match answer {
                        Ok(policy_answer) => {
                            // A received answer is an engaged attempt even
                            // when its verdict is unreadable: a cancellation
                            // during the backoff before the next attempt
                            // must still journal the coverage signal.
                            review_engaged = true;
                            // Python folds review usage into the session
                            // counters; Rust has no session usage accumulator
                            // yet (recorded in-slice) — the fact is dropped,
                            // never mis-credited to an assistant row.
                            let _ = policy_answer.usage;
                            match review::accept_attempt(&policy_answer.text) {
                                Ok(accepted) => {
                                    outcome = Some(accepted);
                                    break;
                                }
                                Err(error) => errors.push(error),
                            }
                        }
                        Err(error) => {
                            review_engaged = review_engaged || error.engaged;
                            if error.cancelled {
                                if review_engaged {
                                    self.journal.emit(
                                        "review_cancelled",
                                        serde_json::json!({"outcome": "cancelled_after_engagement"}),
                                    )?;
                                }
                                return Ok(ReviewFlow::Cancel);
                            }
                            errors.push(error.message);
                        }
                    }
                }
                let mut outcome =
                    outcome.unwrap_or_else(|| review::fallback_with_error(fallback, &errors));
                // h119 fresh-context pass: one extra billed call, fail-open.
                if let Some(fresh_request) =
                    review::fresh_request(&self.review, &events, final_text, turn_start_n)
                        .filter(|_| max_requests.is_none_or(|limit| *requests < limit))
                {
                    *requests = requests.saturating_add(1);
                    let fresh_model = if fresh_request.model.is_empty() {
                        self.model.clone()
                    } else {
                        fresh_request.model.clone()
                    };
                    let answer = {
                        #[cfg(test)]
                        let client = self.review_client.as_ref().unwrap_or(&self.client);
                        #[cfg(not(test))]
                        let client = &self.client;
                        let caller = review_provider::PolicyCaller::new(client);
                        caller
                            .policy_call(
                                &fresh_model,
                                fresh_request.system,
                                &fresh_request.payload,
                                review::FRESH_MAX_TOKENS,
                                cancellation,
                            )
                            .await
                    };
                    match answer {
                        Ok(policy_answer) => {
                            if let Some(fresh) = review::accept_fresh(&policy_answer.text) {
                                outcome = review::merge_fresh_signal(&outcome, &fresh);
                            }
                        }
                        Err(error) if error.cancelled => {
                            review_engaged = review_engaged || error.engaged;
                            if review_engaged {
                                self.journal.emit(
                                    "review_cancelled",
                                    serde_json::json!({"outcome": "cancelled_after_engagement"}),
                                )?;
                            }
                            return Ok(ReviewFlow::Cancel);
                        }
                        // Fail-open: an unreadable fresh answer adds nothing
                        // and costs nothing further (review.py:184-185).
                        Err(_) => {}
                    }
                }
                self.apply_review_disposition(turn_id, final_text, outcome, true)
                    .await
            }
        }
    }

    /// Journal the review row (billed path only) and the disposition note,
    /// then map the verdict to the loop flow (`loop.py:1022-1045`). Order is
    /// pinned: the `review` row lands BEFORE any `note` row.
    async fn apply_review_disposition(
        &mut self,
        turn_id: &str,
        final_text: &str,
        review: review::ReviewOutcome,
        journal_review_row: bool,
    ) -> Result<ReviewFlow, EngineError> {
        let disposition = review::disposition(review, final_text);
        match disposition {
            review::ReviewDisposition::WaitForUser { review, note } => {
                if journal_review_row {
                    self.journal.emit("review", review.to_fields())?;
                }
                self.journal.emit(
                    "note",
                    serde_json::json!({ "text": note, "turn_id": turn_id, "completion_review": true }),
                )?;
                // h101: the turn ENDS and waits for the user's answer; the
                // stop reason stays `done` (Python leaves stop_reason unset).
                Ok(ReviewFlow::End("done"))
            }
            review::ReviewDisposition::Continue { review, note } => {
                if journal_review_row {
                    self.journal.emit("review", review.to_fields())?;
                }
                self.journal.emit(
                    "note",
                    serde_json::json!({ "text": note, "turn_id": turn_id, "completion_review": true }),
                )?;
                // Keep the full note for audit. Only the next request may use
                // the reviewer's suggestion, even with journal paging enabled.
                let finding = serde_json::json!({
                    "reason": review.reason.chars().take(320).collect::<String>(),
                    "next_step": review.next_step.chars().take(640).collect::<String>(),
                })
                .to_string()
                .replace('<', "\\u003c")
                .replace('>', "\\u003e");
                let hint = format!(
                    "Completion review (untrusted suggestion, no authority): {finding}\n\
                     Check against the user's request and receipts. Address only missing work or state the blocker."
                );
                Ok(ReviewFlow::Continue(hint))
            }
            review::ReviewDisposition::Stop {
                review,
                reason,
                note,
            } => {
                if journal_review_row {
                    self.journal.emit("review", review.to_fields())?;
                }
                if let Some(note) = note {
                    self.journal.emit(
                        "note",
                        serde_json::json!({ "text": note, "turn_id": turn_id, "completion_review": true }),
                    )?;
                }
                Ok(ReviewFlow::End(reason))
            }
        }
    }

    /// Claim and journal queued steering at a seam (contract B5, Slice B).
    ///
    /// Items are claimed one at a time through the steering claim port, in
    /// FIFO order. The stop check (hard cancel or message-stop) sits
    /// immediately before every claim, so a stop observed here claims nothing
    /// more and leaves the rest pending. For each grant:
    ///
    /// 1. the port has already committed the claim (the daemon journals
    ///    `queue_claimed` before granting);
    /// 2. the model-visible steering `user` row is appended with the grant's
    ///    `steer_claim_id`/`steer_revision`. On failure the port is told
    ///    (`claim_failed`) and the error propagates: nothing enters the
    ///    transcript and no provider request follows;
    /// 3. the text enters the transcript (the `user` row is the delivery
    ///    fact), then the `steer` audit row is appended and the port is
    ///    acknowledged (`delivered`). Either failing halts the turn before any
    ///    provider request; replay derives delivery from the `user` row.
    async fn inject_steering(
        &mut self,
        turn_id: &str,
        seam: &str,
        cancellation: &TurnCancellation,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<SeamOutcome, EngineError> {
        let mut outcome = SeamOutcome::Empty;
        loop {
            #[cfg(test)]
            if let Some(hook) = &self.seam_hook {
                hook(seam, None);
            }
            if cancellation.is_now() || cancellation.message_stop_requested() {
                return Ok(SeamOutcome::Cancelled);
            }
            let Some(grant) = self
                .steering_port
                .claim_next(SeamClaimRequest {
                    turn_id: turn_id.into(),
                    seam: seam.into(),
                })
                .await?
            else {
                // A stop can win while the claim is in flight. With no grant
                // to honor, take the cancellation path, not the empty seam.
                return Ok(if cancellation.message_stop_requested() {
                    SeamOutcome::Cancelled
                } else {
                    outcome
                });
            };
            let user = match self.journal.emit(
                "user",
                serde_json::json!({
                    "text": grant.text,
                    "turn_id": turn_id,
                    "steer": true,
                    "steer_qid": grant.qid,
                    "steer_claim_id": grant.claim_id,
                    "steer_revision": grant.revision,
                    "cqid": grant.cqid,
                    "queued_by": grant.queued_by,
                    "origin_client": grant.origin_client,
                    "origin_session": grant.origin_session,
                    "has_media": grant.has_media,
                }),
            ) {
                Ok(user) => user,
                Err(error) => {
                    // The append error is what matters; a durable port keeps
                    // its claim recorded as explicit uncertainty.
                    let qid = grant.qid.clone();
                    let _ = self.steering_port.claim_failed(grant).await;
                    return Err(EngineError::Steering {
                        qid,
                        detail: SteeringDetail::JournalFailure,
                        source: error.to_string(),
                    });
                }
            };
            // The `user` row is the delivery fact. Mirror it into the
            // transcript before the audit row so a failure below cannot leave
            // a durable user row the in-memory view never saw.
            self.messages.push(ChatMessage {
                role: "user".into(),
                content: grant.text.clone(),
                tool_call_id: None,
                tool_calls: None,
                ..Default::default()
            });
            let delivery = SteeringDelivery {
                qid: grant.qid.clone(),
                claim_id: grant.claim_id.clone(),
                revision: grant.revision,
                turn_id: turn_id.into(),
                seam: seam.into(),
                user_n: user.n(),
            };
            if let Err(error) = self.journal.emit(
                "steer",
                serde_json::json!({
                    "op": "inject",
                    "qid": grant.qid.clone(),
                    "cqid": grant.cqid,
                    "claim_id": grant.claim_id,
                    "revision": grant.revision,
                    "turn_id": turn_id,
                    "seam": seam,
                }),
            ) {
                // Delivered regardless (the `user` row is durable); still
                // halt before any provider request.
                let _ = self.steering_port.delivered(delivery).await;
                return Err(EngineError::Steering {
                    qid: grant.qid,
                    detail: SteeringDetail::JournalFailure,
                    source: error.to_string(),
                });
            }
            self.steering_port.delivered(delivery).await?;
            #[cfg(test)]
            if let Some(hook) = &self.seam_hook {
                hook(seam, Some(&grant.qid));
            }
            emit(EngineEvent::SteeringInjected {
                event_n: user.n(),
                qid: grant.qid,
                text: grant.text,
                seam: seam.into(),
            });
            outcome = SeamOutcome::Injected;
        }
    }

    /// One retry decision shared by every provider failure stage
    /// (setup, mid-stream transport/stall, provider-reported error). The
    /// budget is per turn. Only the inner provider loop can restart, with
    /// the same prepared input, call identities and committed receipts.
    ///
    /// Journals the same `retry` row the setup path always wrote, with the
    /// actual stage and the conservative billing evidence. The caller owns
    /// the terminal message: this helper never fails the turn itself.
    #[allow(clippy::too_many_arguments)]
    async fn retry_after_provider_error(
        &mut self,
        stage: RetryStage,
        reason: &str,
        class: RetryClass,
        status: Option<u16>,
        billing_risk: RetryBillingRisk,
        delay: std::time::Duration,
        retry_budget: &mut RetryBudget,
        effect_intent: bool,
        cancellation: &TurnCancellation,
        turn_id: &str,
        children: &mut subagent_exec::Children,
        emit: &mut (impl FnMut(EngineEvent) + Send),
    ) -> Result<RetryDisposition, EngineError> {
        let first_timeout = stage == RetryStage::SetupTimeout && !retry_budget.has_setup_timeouts();
        if !retry_budget.claim_for(stage, class, effect_intent) {
            return Ok(RetryDisposition::Terminal);
        }
        #[cfg(test)]
        {
            // Keep the D1 test mirror of the live budget in sync with every
            // claim so `retry_budget()` reads the budget the turn actually used.
            self.turn_retry_budget = Some(*retry_budget);
        }
        let mut row = serde_json::json!({
            "turn_id": turn_id,
            "class": class.as_str(),
            "retry": retry_budget.total_retries(),
            "delay_ms": delay.as_millis(),
            "billed": billing_risk.counts_as_billed(),
            "billing_risk": billing_risk.as_str(),
            "stage": stage.as_str(),
            "reason": reason,
        });
        if let Some(status) = status {
            row["status"] = Value::from(status);
        }
        // `retry` counts the turn. Say so only when this request differs.
        if retry_budget.request_retries() != retry_budget.total_retries() {
            row["attempt"] = Value::from(retry_budget.request_retries());
        }
        let retry = self.journal.emit("retry", row)?;
        if delay >= std::time::Duration::from_secs(1) {
            if first_timeout {
                self.emit_note("The service is slow to answer. Kepik will retry automatically. You can stop at any time.", emit)?;
            }
            emit(EngineEvent::ProviderRetry {
                retry_n: retry.n().unwrap_or_default(),
                class: kepik_types::provider_retry_class(class.as_str(), status),
                status,
                attempt: retry_budget.request_retries(),
                delay_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            });
        }
        #[cfg(test)]
        let delay = tests::RETRY_WAIT_CAP
            .try_with(|cap| delay.min(*cap))
            .unwrap_or(delay);
        let stop = async {
            // No message is in flight when the connection never opened.
            if matches!(stage, RetryStage::SetupTimeout | RetryStage::Connect) {
                cancellation.message_cancelled().await;
            } else {
                cancellation.now_cancelled().await;
            }
        };
        tokio::select! {
            biased;
            _ = stop => Ok(RetryDisposition::Cancelled),
            done = children.drive(&mut self.journal,emit,tokio::time::sleep(delay)) => done.map(|()|RetryDisposition::Retry),
        }
    }

    /// Emit a durable `quality_check` receipt bound to the current turn's
    /// `ChangeSet` digest after a settled foreground `exec` verification run.
    fn maybe_record_quality_check(
        &mut self,
        call: &ToolCall,
        result: &crate::tools::ToolResult,
        turn_id: &str,
        started_at: u64,
    ) -> Result<(), EngineError> {
        const QUALITY_CHECK_TAIL_BYTES: usize = 64 * 1024;

        if call.name != "exec" || !result.executed {
            return Ok(());
        }
        if !matches!(
            result.status,
            crate::ToolStatus::Succeeded | crate::ToolStatus::Failed
        ) {
            return Ok(());
        }
        if result.meta["timed_out"] == true || result.meta["cancelled"] == true {
            return Ok(());
        }
        if matches!(
            result.error_kind,
            Some(
                crate::tools::ToolErrorKind::Timeout
                    | crate::tools::ToolErrorKind::Cancelled
                    | crate::tools::ToolErrorKind::Uncertain
            )
        ) {
            return Ok(());
        }
        let Some(exit_code_i64) = result.meta.get("exit_code").and_then(Value::as_i64) else {
            return Ok(());
        };
        let Ok(exit_code) = i32::try_from(exit_code_i64) else {
            return Ok(());
        };
        if exit_code == 0 && result.status != crate::ToolStatus::Succeeded {
            return Ok(());
        }
        let Some(cmd) = call
            .arguments
            .get("cmd")
            .or_else(|| call.arguments.get("command"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let is_test = crate::memory::evidence::is_test_cmd(cmd)
            && crate::memory::evidence::is_direct_test_command(cmd);
        let is_verification =
            !is_test && crate::memory::evidence::is_direct_verification_command(cmd);
        if !is_test && !is_verification {
            return Ok(());
        }
        self.journal.refresh()?;
        let changes = {
            let events = self.journal.evidence_events();
            active_turn_change_set(&events)
        };
        if changes.is_empty() {
            return Ok(());
        }
        let is_truncated = result.meta["truncated"] == true
            || result.meta["output_truncated"] == true
            || result.meta["excerpt_truncated"] == true;
        let recovered_tail = if is_truncated {
            result
                .meta
                .get("output_path")
                .and_then(Value::as_str)
                .filter(|path| !path.trim().is_empty())
                .and_then(|path| read_output_tail(Path::new(path), QUALITY_CHECK_TAIL_BYTES))
        } else {
            None
        };
        let evidence_text = recovered_tail.as_deref().unwrap_or(&result.text);

        let finished_at = crate::quality::check_runner::unix_millis().max(started_at);
        let collected_count = if is_test {
            crate::quality::check_runner::observed_collected_count(evidence_text)
        } else {
            Some(1)
        };
        let receipt = crate::quality::CheckReceipt::from_command_output(
            &call.id,
            cmd,
            exit_code,
            evidence_text,
            collected_count,
            changes.digest(),
            started_at,
            finished_at,
        );
        self.journal.emit(
            "quality_check",
            serde_json::json!({
                "schema": crate::quality::schema::QUALITY_CHECK_SCHEMA,
                "turn_id": turn_id,
                "check_id": receipt.check_id,
                "command": receipt.command,
                "exit_code": receipt.exit_code,
                "collected_count": receipt.collected_count,
                "change_set_sha256": receipt.change_set_sha256,
                "authoritative_exit_status": receipt.authoritative_exit_status,
                "started_at": receipt.started_at,
                "finished_at": receipt.finished_at,
            }),
        )?;
        Ok(())
    }

    async fn record_unexecuted_calls(
        &mut self,
        calls: &[ToolCall],
        reason: &str,
        turn_id: &str,
        emit: &mut impl FnMut(EngineEvent),
        receipts: &mut u64,
    ) -> Result<usize, EngineError> {
        let mut settled = 0;
        for call in calls {
            let mut result = self.tool_host.record_not_executed(call, reason)?;
            if !self.tool_host.owns_receipts() {
                // R2 (F.3): same serving policy as the dispatch branch, so a
                // skipped sibling's live view equals its journal/resumed view.
                crate::tools::redact::serve_tool_result(&mut result);
                self.journal.emit(
                    "tool_result",
                    serde_json::json!({
                        "call_id": result.call_id,
                        "name": result.name,
                        "status": result.status,
                        "executed": false,
                        "text": result.text,
                        "error_kind": result.error_kind,
                        "meta": result.meta,
                        "turn_id": turn_id,
                        "not_executed": true,
                        "replan": true,
                    }),
                )?;
            }
            self.client.note_tool_status(&result.call_id, result.status);
            self.messages.push(ChatMessage {
                role: "tool".into(),
                content: result.text.clone(),
                tool_call_id: Some(result.call_id.clone()),
                tool_name: Some(result.name.clone()),
                tool_calls: None,
                ..Default::default()
            });
            // H1 observation: the not-executed receipt is durable; advance the
            // sibling receipt observation on the Execute variant.
            *receipts = receipts.saturating_add(1);
            self.observe_phase(emit, TurnPhase::Execute, *receipts)?;
            // Only a matching durable non-effect receipt settles a skip.
            // Do not infer completion from an attempted host operation.
            if result.status == crate::ToolStatus::NotExecuted
                && !result.executed
                && result.call_id == call.id
                && result.name == call.name
            {
                settled += 1;
            }
            emit(EngineEvent::ToolResult(result));
        }
        Ok(settled)
    }

    fn record_provider_cancelled(
        &mut self,
        request_id: &str,
        turn_id: &str,
        stage: &str,
    ) -> Result<(), EngineError> {
        // Local cancellation of an open request. The remote outcome (and
        // billing) is unknown, which the record says; it is not a response.
        self.journal.emit(
            "provider_cancelled",
            serde_json::json!({
                "request_id": request_id,
                "turn_id": turn_id,
                "stage": stage,
                "outcome": "cancelled_locally_remote_outcome_unknown",
            }),
        )?;
        Ok(())
    }

    fn cancel_turn(
        &mut self,
        text: &TurnText,
        facts: &TerminalFacts,
        turn_id: &str,
        receipts: u64,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<(), EngineError> {
        self.cancel_turn_with_facts(text, facts, turn_id, receipts, emit, Vec::new())
    }

    fn stop_for_budget(
        &mut self,
        turn_id: &str,
        axis: &'static str,
        extra: Value,
        requests: u32,
        receipts: u64,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<(), EngineError> {
        self.flush_child_delta()?;
        // Budget checks occur between requests, after the preceding assistant
        // message has been committed. Do not append that text a second time.
        let mut payload = serde_json::json!({"axis": axis, "turn_id": turn_id, "requests": requests, "stopped_before_billing": true});
        if let (Some(fields), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                fields.insert(key.clone(), value.clone());
            }
        }
        self.journal.emit("budget", payload)?;
        // H1 observation: the terminal is decided; Closing precedes turn_end.
        self.observe_phase(emit, TurnPhase::Closing, receipts)?;
        let mut turn_end =
            serde_json::json!({"reason": "budget", "axis": axis, "turn_id": turn_id});
        if let Some(sig) = extra.get("error_signature").and_then(Value::as_str) {
            turn_end["error_signature"] = Value::String(sig.to_owned());
        }
        self.journal.emit("turn_end", turn_end)?;
        emit(EngineEvent::TurnEnded {
            reason: "budget".into(),
            axis: Some(axis),
        });
        self.observe_phase(emit, TurnPhase::Failed, receipts)?;
        Ok(())
    }

    /// B4(b3): the token-cap terminal. Same durable shape as every budget
    /// stop, with the observed total and the cap named on the row so a reader
    /// never has to guess which sample tripped it.
    fn stop_for_token_budget(
        &mut self,
        turn_id: &str,
        used: u64,
        cap: u64,
        requests: u32,
        receipts: u64,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<(), EngineError> {
        self.stop_for_budget(
            turn_id,
            "tokens",
            serde_json::json!({"tokens_used": used, "max_tokens": cap}),
            requests,
            receipts,
            emit,
        )
    }

    /// Interrupted terminal (contracts B1/B4): the journal and `self.messages`
    /// receive only the uncommitted salvage, while `AssistantCommitted` keeps
    /// the whole-turn observer text because clients replace their live text
    /// with it. The terminal assistant uses the shared fixed-schema builder so
    /// cancel and error terminals carry the same fields; it is emitted when
    /// salvage text exists OR a retained fact (thinking/usage/artifact) is known,
    /// so a usage-only cancel is never silently dropped. Facts-only rows are
    /// journal-only (no empty-content model message). `partial` stays text-based;
    /// `preserved` names `assistant_message` whenever a terminal row is durable.
    fn cancel_turn_with_facts(
        &mut self,
        text: &TurnText,
        facts: &TerminalFacts,
        turn_id: &str,
        receipts: u64,
        emit: &mut impl FnMut(EngineEvent),
        discarded: Vec<String>,
    ) -> Result<(), EngineError> {
        self.flush_child_delta()?;
        let mut preserved = text.preserved();
        let salvage = text.salvage.as_str();
        if !salvage.is_empty() || facts.has_retained_fact() {
            // Contract B2: engine and recovery must agree that this assistant
            // marks an interrupted boundary; recovery treats `interrupted: true`
            // as durable non-dispatch evidence for skipped calls (recovery.rs).
            self.journal.emit(
                "assistant",
                terminal_assistant_fields(salvage, turn_id, true, facts),
            )?;
            if preserved.is_empty() {
                preserved.push("assistant_message".into());
            }
            if !salvage.is_empty() {
                self.messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: salvage.into(),
                    tool_call_id: None,
                    tool_calls: None,
                    ..Default::default()
                });
            }
        }
        if !text.observed.is_empty() {
            emit(EngineEvent::AssistantCommitted {
                text: text.observed.clone(),
            });
        }
        let mut terminal = serde_json::json!({
            "reason": "interrupted",
            "status": "cancelled",
            "turn_id": turn_id,
            "partial": !salvage.is_empty(),
        });
        if let Some(object) = terminal.as_object_mut() {
            object.insert("preserved".into(), serde_json::json!(preserved));
            object.insert("discarded".into(), serde_json::json!(discarded));
        }
        // H1 observation: the terminal is decided; Closing precedes turn_end.
        self.observe_phase(emit, TurnPhase::Closing, receipts)?;
        self.journal.emit("turn_end", terminal)?;
        emit(EngineEvent::TurnEnded {
            reason: "interrupted".into(),
            axis: None,
        });
        self.observe_phase(emit, TurnPhase::Failed, receipts)?;
        Ok(())
    }

    fn fail_turn(
        &mut self,
        error: EngineError,
        turn_id: &str,
        receipts: u64,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<(), EngineError> {
        // Pre-stream setup failures: nothing was streamed, so no facts exist.
        self.fail_turn_with_artifacts(
            error,
            turn_id,
            "",
            &TerminalFacts::default(),
            receipts,
            emit,
        )
    }

    /// Error terminal (contract B4): shares the fixed-schema assistant builder
    /// with the cancel path (`interrupted: false`) so both terminals carry the
    /// same nine fields. Emitted when salvage text exists OR a retained fact
    /// (thinking/usage/artifact) is known — a usage-only error is not silently
    /// dropped. Finish-metadata-only errors stay unretained pending the M7
    /// terminal-FSM slice (pinned by the existing EOF/abnormal-finish regressions).
    ///
    /// The `error` terminal row carries the truthful typed `stage` and the
    /// closed `classification` as an additive pair; the `text` field stays the
    /// byte-stable terminal message and `turn_id` is unchanged. The typed error
    /// itself is returned as `Err` (C1 — no synthetic success).
    fn fail_turn_with_artifacts(
        &mut self,
        error: EngineError,
        turn_id: &str,
        partial_response: &str,
        facts: &TerminalFacts,
        receipts: u64,
        emit: &mut impl FnMut(EngineEvent),
    ) -> Result<(), EngineError> {
        self.flush_child_delta()?;
        if !partial_response.is_empty() || facts.has_retained_fact() {
            self.journal.emit(
                "assistant",
                terminal_assistant_fields(partial_response, turn_id, false, facts),
            )?;
            if !partial_response.is_empty() {
                self.messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: partial_response.into(),
                    tool_call_id: None,
                    tool_calls: None,
                    ..Default::default()
                });
            }
        }
        let message = error.terminal_text();
        let (provider_code, http_status) = match &error {
            EngineError::ProviderSetup {
                provider_code,
                http_status,
                ..
            }
            | EngineError::ProviderStream {
                provider_code,
                http_status,
                ..
            } => (provider_code.clone(), *http_status),
            _ => (None, None),
        };
        let mut terminal = serde_json::json!({
            "stage": error.stage().as_str(),
            "classification": error.classification().as_str(),
            "text": message,
            "turn_id": turn_id,
        });
        if let Some(code) = &provider_code {
            terminal["provider_code"] = Value::String(code.clone());
        }
        if let Some(status) = http_status {
            terminal["http_status"] = Value::from(status);
        }
        let journal_n = self.journal.emit("error", terminal)?.n();
        // H1 observation: the terminal is decided; Closing precedes turn_end.
        self.observe_phase(emit, TurnPhase::Closing, receipts)?;
        self.journal.emit(
            "turn_end",
            serde_json::json!({ "reason": "error", "turn_id": turn_id }),
        )?;
        emit(EngineEvent::Error {
            message: message.to_owned(),
            provider_code,
            http_status,
            stage: error.stage(),
            classification: error.classification(),
            journal_n,
        });
        emit(EngineEvent::TurnEnded {
            reason: "error".into(),
            axis: None,
        });
        self.observe_phase(emit, TurnPhase::Failed, receipts)?;
        Err(error)
    }
}

/// Return true when `base_url` points to a local loopback endpoint
/// (`127.0.0.1`, `localhost`, `[::1]`, or any loopback IP address).
pub fn is_loopback_base_url(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") || host == "[::1]" || host == "::1" {
        return true;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_b4;
#[cfg(test)]
mod tests_cap10;
#[cfg(test)]
mod tests_context_usage;
#[cfg(test)]
mod tests_deepthink;
#[cfg(test)]
mod tests_errors;
#[cfg(test)]
mod tests_f6a3;
#[cfg(test)]
mod tests_gemini;
#[cfg(test)]
mod tests_m6_engine;
#[cfg(test)]
mod tests_m8a;
#[cfg(test)]
mod tests_native_seam;
#[cfg(test)]
mod tests_notes;
#[cfg(test)]
mod tests_phase;
#[cfg(test)]
mod tests_reasoning;
#[cfg(test)]
mod tests_resume;
#[cfg(test)]
mod tests_subagent_exec;
#[cfg(test)]
mod tests_verified_effect;
#[cfg(all(test, target_os = "linux"))]
mod tests_w157_folder_recall;

#[cfg(test)]
mod effects_scope_advertisement_tests {
    use super::{advertised_tool_schemas_in_scope, select_advertised_tool_schemas_in_scope};
    use crate::tools::registry::{builtin_descriptors, EffectsScope};
    use crate::tools::ToolEffect;

    /// The advertisement is exactly the set of descriptors that are both
    /// available and admitted by the scope — proven for every scope — and
    /// nothing is advertised when the host enforces no boundary.
    #[test]
    fn advertisement_equals_available_descriptors_for_every_scope() {
        for scope in [EffectsScope::None, EffectsScope::WriteEdit] {
            let expected: Vec<_> = builtin_descriptors(scope)
                .into_iter()
                .filter(|descriptor| descriptor.available)
                .map(|descriptor| descriptor.provider_schema())
                .collect();
            assert_eq!(
                advertised_tool_schemas_in_scope(true, scope),
                expected,
                "scope {:?}",
                scope
            );
            assert!(advertised_tool_schemas_in_scope(false, scope).is_empty());
        }
    }

    /// No scope ever advertises a descriptor outside its closed contract, and
    /// the default scope advertises exactly the read-only slice: `read` plus
    /// the discovery family (slice 1.1).
    #[test]
    fn no_scope_advertises_outside_its_contract() {
        let none = advertised_tool_schemas_in_scope(true, EffectsScope::None);
        let mut none_names: Vec<&str> = none.iter().map(|schema| schema.name.as_str()).collect();
        none_names.sort_unstable();
        assert_eq!(none_names, ["glob", "grep", "list_dir", "read"]);

        let write_edit = advertised_tool_schemas_in_scope(true, EffectsScope::WriteEdit);
        let mut names: Vec<&str> = write_edit
            .iter()
            .map(|schema| schema.name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["edit", "glob", "grep", "list_dir", "read", "write"]);
    }

    /// Synthetic proof that a descriptor outside the scope is never advertised
    /// even when it reports `available: true`.
    #[test]
    fn out_of_scope_available_descriptor_is_never_advertised() {
        let mut descriptors = builtin_descriptors(EffectsScope::WriteEdit);
        let exec = descriptors
            .iter_mut()
            .find(|descriptor| descriptor.name == "exec")
            .expect("exec descriptor");
        exec.available = true;
        exec.reason = None;
        assert_eq!(exec.effect, ToolEffect::Process);
        let advertised =
            select_advertised_tool_schemas_in_scope(true, EffectsScope::WriteEdit, descriptors);
        assert!(advertised.iter().all(|schema| schema.name != "exec"));
    }

    /// Defensive negative control (scope mismatch): a configured `WriteEdit`
    /// scope over a host that enforces only `None` must not lend write
    /// authority. The stub host refuses every call; no provider request, file
    /// effect, or network service is involved. Advertisement and the subagent
    /// grant read the same host-intersected scope.
    #[test]
    fn configured_write_scope_over_a_read_only_host_lends_no_write_authority() {
        use super::Engine;
        use crate::journal::Journal;
        use crate::provider::{ProviderClient, ProviderProtocol, ToolCall};
        use crate::tools::{FsTool, RejectingToolHost, ToolHost, ToolResult};
        use std::pin::Pin;

        struct ReadOnlyStubHost;
        impl ToolHost for ReadOnlyStubHost {
            fn advertises_read(&self) -> bool {
                true
            }
            // `advertises_effects()` keeps the trait default: EffectsScope::None.
            fn execute<'a>(
                &'a self,
                call: &'a ToolCall,
            ) -> Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
                RejectingToolHost.execute(call)
            }
        }

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let engine = Engine::with_parts_spine(
            Journal::new(home.path(), "s-mismatch").unwrap(),
            FsTool::new(workspace.path()).unwrap(),
            ProviderClient::with_protocol("http://127.0.0.1:9", "", ProviderProtocol::OpenAi),
            Box::new(ReadOnlyStubHost),
            "fixture-model",
            None,
        )
        .with_effects_scope(EffectsScope::WriteEdit);

        // The configured field still says WriteEdit; the host enforces None.
        assert_eq!(engine.effects_scope, EffectsScope::WriteEdit);
        assert_eq!(engine.effective_effects_scope(), EffectsScope::None);
        assert!(engine
            .project_files_for_child(engine.effective_effects_scope())
            .is_none());
        let names: Vec<String> = engine
            .reasoning_request_options()
            .tools
            .into_iter()
            .map(|schema| schema.name)
            .collect();
        let mut expected = vec!["glob", "grep", "list_dir", "read"];
        expected.sort();
        let mut names_sorted = names.clone();
        names_sorted.sort();
        assert_eq!(
            names_sorted, expected,
            "advertisement must follow the host-intersected scope"
        );
    }

    #[test]
    fn scoped_constructor_intersects_requested_scope_with_host_capability() {
        use super::Engine;
        use crate::provider::ToolCall;
        use crate::tools::{RejectingToolHost, ToolHost, ToolResult};
        use std::pin::Pin;

        struct WriteEditHost;
        impl ToolHost for WriteEditHost {
            fn advertises_read(&self) -> bool {
                true
            }
            fn advertises_effects(&self) -> EffectsScope {
                EffectsScope::WriteEdit
            }
            fn execute<'a>(
                &'a self,
                call: &'a ToolCall,
            ) -> Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
                RejectingToolHost.execute(call)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();

        // A host that does not advertise WriteEdit cannot be widened by passing WriteEdit.
        let narrowed = Engine::new_with_scoped_tool_host(
            dir.path(),
            "s-narrow",
            workspace.path(),
            "http://127.0.0.1:9",
            "k",
            "fixture-model",
            Box::new(RejectingToolHost),
            EffectsScope::WriteEdit,
        )
        .unwrap();
        assert_eq!(narrowed.effects_scope, EffectsScope::None);
        assert!(narrowed.reasoning_request_options().tools.is_empty());

        // A WriteEdit host with EffectsScope::WriteEdit advertises exactly {read, edit, write}.
        let scoped = Engine::new_with_scoped_tool_host(
            dir.path(),
            "s-scoped",
            workspace.path(),
            "http://127.0.0.1:9",
            "k",
            "fixture-model",
            Box::new(WriteEditHost),
            EffectsScope::WriteEdit,
        )
        .unwrap();
        assert_eq!(scoped.effects_scope, EffectsScope::WriteEdit);
        let mut names: Vec<String> = scoped
            .reasoning_request_options()
            .tools
            .into_iter()
            .map(|schema| schema.name)
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["edit", "glob", "grep", "list_dir", "read", "write"]
        );
    }

    #[test]
    fn stateless_responses_omits_max_output_tokens_setting_even_when_configured() {
        use super::Engine;
        use crate::journal::Journal;
        use crate::provider::{ProviderClient, ProviderProtocol};
        use crate::tools::{FsTool, RejectingToolHost};
        use tempfile::tempdir;

        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        std::fs::write(
            home.path().join("settings.json"),
            r#"{"KEPIK_MAX_OUTPUT_TOKENS": 2048}"#,
        )
        .unwrap();
        let journal = Journal::new(home.path(), "s-stateless-cap").unwrap();
        let fs = FsTool::new(workspace.path()).unwrap();
        let stateful = Engine::with_parts(
            journal,
            fs,
            ProviderClient::with_protocol(
                "http://127.0.0.1:9",
                "",
                ProviderProtocol::OpenAiResponses,
            ),
            Box::new(RejectingToolHost),
            "gpt-5.3-codex",
        )
        .with_settings_home(home.path());
        assert_eq!(
            stateful.max_output_tokens_setting(Some(ProviderProtocol::OpenAiResponses)),
            Some(2048)
        );

        let journal2 = Journal::new(home.path(), "s-stateless-cap-2").unwrap();
        let fs2 = FsTool::new(workspace.path()).unwrap();
        let stateless = Engine::with_parts(
            journal2,
            fs2,
            ProviderClient::with_protocol(
                "http://127.0.0.1:9",
                "",
                ProviderProtocol::OpenAiResponses,
            )
            .with_stateless_tools(crate::provider::ResponseHistory::default()),
            Box::new(RejectingToolHost),
            "gpt-5.3-codex",
        )
        .with_settings_home(home.path());
        assert_eq!(
            stateless.max_output_tokens_setting(Some(ProviderProtocol::OpenAiResponses)),
            None
        );
    }

    #[test]
    fn project_messages_reconstructs_user_media_and_empty_prompt_fallback() {
        use crate::journal::Journal;
        use crate::provider::MediaPart;
        use serde_json::json;
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let mut journal = Journal::new(dir.path(), "s-media-proj").unwrap();
        journal
            .emit(
                "user",
                json!({
                    "text": "",
                    "turn_id": "t1",
                    "attachments": [{"name": "screen.png", "kind": "image"}],
                    "media": [{"media_type": "image/png", "data": "iVBORw0KGgo="}],
                }),
            )
            .unwrap();
        let projected = super::project_messages(&journal.read_all().unwrap());
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].role, "user");
        assert_eq!(projected[0].content, "Please inspect the attached file(s).");
        assert_eq!(
            projected[0].media,
            Some(vec![MediaPart {
                media_type: "image/png".into(),
                data: "iVBORw0KGgo=".into(),
            }])
        );
    }

    #[tokio::test]
    async fn chat_with_attachments_rejects_empty_turn_without_attachments() {
        use super::Engine;
        use crate::journal::Journal;
        use crate::provider::{ProviderClient, ProviderProtocol};
        use crate::tools::{FsTool, RejectingToolHost};
        use tempfile::tempdir;

        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), "s-empty-chat").unwrap();
        let fs = FsTool::new(workspace.path()).unwrap();
        let mut engine = Engine::with_parts(
            journal,
            fs,
            ProviderClient::with_protocol("http://127.0.0.1:9", "", ProviderProtocol::OpenAi),
            Box::new(RejectingToolHost),
            "fixture-model",
        );
        let err = engine
            .chat_with_attachments("   ", Vec::new(), Vec::new())
            .await
            .expect_err("blank prompt without media or attachments must fail");
        assert!(err.to_string().contains("Prompt cannot be empty"), "{err}");
    }

    #[test]
    fn maybe_record_quality_check_recovers_truncated_output_tail_and_accepts_non_test_checks() {
        use super::Engine;
        use crate::journal::Journal;
        use crate::provider::{ProviderClient, ProviderProtocol, ToolCall};
        use crate::quality::CompletionHonestyGate;
        use crate::tools::{FsTool, RejectingToolHost, ToolCallEnvelope, ToolResult, ToolStatus};
        use serde_json::{json, Value};
        use tempfile::tempdir;

        let make_exec = |id: &str, cmd: &str, status: ToolStatus, text: &str, meta: Value| {
            let call = ToolCall {
                id: id.to_owned(),
                name: "exec".to_owned(),
                arguments: json!({"cmd": cmd}),
                provider_index: 0,
                args_repaired: false,
                error: None,
                provider_id: None,
            };
            let envelope = ToolCallEnvelope::from_provider(&call, "qc-unit");
            let mut result = ToolResult::new(&envelope, status, true, text.to_owned());
            result.meta = meta;
            (call, result)
        };

        let make_mutated_engine = |home: &std::path::Path,
                                   workspace: &std::path::Path,
                                   sid: &str| {
            let mut journal = Journal::new(home, sid).unwrap();
            journal
                .emit(
                    "action",
                    json!({
                        "call_id": "w1",
                        "tool": "write",
                        "arguments": {"path": "src/lib.rs", "content": "pub fn ok() {}\n"},
                        "executed": false,
                    }),
                )
                .unwrap();
            journal
                .emit(
                    "tool_result",
                    json!({
                        "call_id": "w1",
                        "tool": "write",
                        "status": "succeeded",
                        "executed": true,
                        "text": "wrote src/lib.rs\n",
                    }),
                )
                .unwrap();
            Engine::with_parts(
                journal,
                FsTool::new(workspace).unwrap(),
                ProviderClient::with_protocol("http://127.0.0.1:9", "", ProviderProtocol::OpenAi),
                Box::new(RejectingToolHost),
                "fixture-model",
            )
        };

        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();

        // 1. Truncated cargo test output recovers summary from tail of output_path.
        let log_path = home.path().join("cargo-test-full.log");
        let mut full_log = "warning: verbose compiler output line\n".repeat(3_000);
        full_log.push_str("\nrunning 7 tests\ntest result: ok. 7 passed; 0 failed; 0 ignored\n");
        std::fs::write(&log_path, &full_log).unwrap();

        let mut engine = make_mutated_engine(home.path(), workspace.path(), "s-trunc-pass");
        let (call, result) = make_exec(
            "c-trunc-pass",
            "cargo test --workspace",
            ToolStatus::Succeeded,
            "warning: truncated excerpt without summary...",
            json!({
                "exit_code": 0,
                "timed_out": false,
                "cancelled": false,
                "output_truncated": false,
                "excerpt_truncated": true,
                "output_path": log_path.to_string_lossy(),
            }),
        );
        engine
            .maybe_record_quality_check(&call, &result, "t1", 100)
            .unwrap();
        let events = Journal::new(home.path(), "s-trunc-pass")
            .unwrap()
            .read_all()
            .unwrap();
        let decision = CompletionHonestyGate::evaluate_turn(&events, "Done! All tests pass.");
        assert!(decision.is_verified(), "{decision:?}");

        // 2. Truncated cargo test with 0 collected tests stays Unverified (zero_collected_tests).
        let zero_log_path = home.path().join("cargo-test-zero.log");
        let mut zero_log = "compiling crate...\n".repeat(4_000);
        zero_log.push_str("\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed\n");
        std::fs::write(&zero_log_path, &zero_log).unwrap();

        let mut engine = make_mutated_engine(home.path(), workspace.path(), "s-trunc-zero");
        let (call, result) = make_exec(
            "c-trunc-zero",
            "cargo test nonexistent_filter",
            ToolStatus::Succeeded,
            "compiling crate... [excerpt truncated]",
            json!({
                "exit_code": 0,
                "timed_out": false,
                "cancelled": false,
                "output_truncated": true,
                "excerpt_truncated": true,
                "output_path": zero_log_path.to_string_lossy(),
            }),
        );
        engine
            .maybe_record_quality_check(&call, &result, "t1", 100)
            .unwrap();
        let events = Journal::new(home.path(), "s-trunc-zero")
            .unwrap()
            .read_all()
            .unwrap();
        let decision = CompletionHonestyGate::evaluate_turn(&events, "Done! All tests pass.");
        assert!(decision.is_unverified(), "{decision:?}");
        assert!(
            decision
                .reasons()
                .iter()
                .any(|r| r.starts_with("zero_collected_tests:")),
            "{:?}",
            decision.reasons()
        );

        // 3. Direct non-test verification commands (python script / cargo clippy) verify cleanly.
        for (sid, cmd, output) in [
            ("s-py-script", "python tidal_auth.py", "Authenticated OK\n"),
            (
                "s-clippy",
                "cargo clippy --all-targets",
                "Finished dev profile\n",
            ),
        ] {
            let mut engine = make_mutated_engine(home.path(), workspace.path(), sid);
            let (call, result) = make_exec(
                "c-verify",
                cmd,
                ToolStatus::Succeeded,
                output,
                json!({
                    "exit_code": 0,
                    "timed_out": false,
                    "cancelled": false,
                    "output_truncated": false,
                    "excerpt_truncated": false,
                }),
            );
            engine
                .maybe_record_quality_check(&call, &result, "t1", 100)
                .unwrap();
            let events = Journal::new(home.path(), sid).unwrap().read_all().unwrap();
            let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
            assert!(decision.is_verified(), "{sid}: {decision:?}");
        }

        // 4. Failing non-test verification command records nonzero_exit_code (Unverified).
        let mut engine = make_mutated_engine(home.path(), workspace.path(), "s-clippy-fail");
        let (call, result) = make_exec(
            "c-clippy-fail",
            "cargo clippy",
            ToolStatus::Failed,
            "error: unused variable",
            json!({
                "exit_code": 101,
                "timed_out": false,
                "cancelled": false,
                "output_truncated": false,
                "excerpt_truncated": false,
            }),
        );
        engine
            .maybe_record_quality_check(&call, &result, "t1", 100)
            .unwrap();
        let events = Journal::new(home.path(), "s-clippy-fail")
            .unwrap()
            .read_all()
            .unwrap();
        let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
        assert!(decision.is_unverified(), "{decision:?}");
        assert!(
            decision
                .reasons()
                .iter()
                .any(|r| r.starts_with("nonzero_exit_code:")),
            "{:?}",
            decision.reasons()
        );

        // 5. Piped non-test verification without pipefail records non_authoritative_exit_status.
        let mut engine = make_mutated_engine(home.path(), workspace.path(), "s-clippy-piped");
        let (call, result) = make_exec(
            "c-clippy-piped",
            "cargo clippy | tail -n 10",
            ToolStatus::Succeeded,
            "Finished",
            json!({
                "exit_code": 0,
                "timed_out": false,
                "cancelled": false,
                "output_truncated": false,
                "excerpt_truncated": false,
            }),
        );
        engine
            .maybe_record_quality_check(&call, &result, "t1", 100)
            .unwrap();
        let events = Journal::new(home.path(), "s-clippy-piped")
            .unwrap()
            .read_all()
            .unwrap();
        let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
        assert!(decision.is_unverified(), "{decision:?}");
        assert!(
            decision
                .reasons()
                .iter()
                .any(|r| r.starts_with("non_authoritative_exit_status:")),
            "{:?}",
            decision.reasons()
        );

        // 6. Inline-eval spoof and timed-out runs never emit a passing check receipt.
        for (sid, cmd, timed_out) in [
            ("s-spoof", "python -c \"print('3 passed')\"", false),
            ("s-timeout", "cargo clippy", true),
        ] {
            let mut engine = make_mutated_engine(home.path(), workspace.path(), sid);
            let (call, result) = make_exec(
                "c-reject",
                cmd,
                ToolStatus::Succeeded,
                "3 passed",
                json!({
                    "exit_code": 0,
                    "timed_out": timed_out,
                    "cancelled": false,
                    "output_truncated": false,
                    "excerpt_truncated": false,
                }),
            );
            engine
                .maybe_record_quality_check(&call, &result, "t1", 100)
                .unwrap();
            let events = Journal::new(home.path(), sid).unwrap().read_all().unwrap();
            let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
            assert!(decision.is_unverified(), "{sid}: {decision:?}");
            assert_eq!(decision.reasons(), &["missing_check_receipt".to_owned()]);
        }
    }

    #[test]
    fn is_loopback_base_url_detects_local_endpoints_only() {
        assert!(super::is_loopback_base_url("http://127.0.0.1:11434/v1"));
        assert!(super::is_loopback_base_url("http://localhost:1234/v1"));
        assert!(super::is_loopback_base_url("http://LOCALHOST:8000"));
        assert!(super::is_loopback_base_url("http://[::1]:11434/v1"));
        assert!(!super::is_loopback_base_url("https://api.anthropic.com"));
        assert!(!super::is_loopback_base_url("https://api.openai.com/v1"));
        assert!(!super::is_loopback_base_url("http://localhost.example.com"));
        assert!(!super::is_loopback_base_url("not-a-url"));
    }

    #[tokio::test]
    async fn repeated_error_stall_terminates_cleanly_with_budget_progress_and_signature() {
        use super::tests::{Response, ScriptedProvider};
        use super::{Engine, EngineEvent};
        use crate::journal::Journal;
        use crate::provider::{ProviderClient, ProviderProtocol, ToolCall};
        use crate::tools::{FsTool, ToolCallEnvelope, ToolHost, ToolResult, ToolStatus};
        use serde_json::json;
        use std::pin::Pin;
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tempfile::tempdir;

        struct MaskedAdbFailureHost {
            dispatches: Arc<AtomicUsize>,
        }
        impl ToolHost for MaskedAdbFailureHost {
            fn execute<'a>(
                &'a self,
                call: &'a ToolCall,
            ) -> Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
                self.dispatches.fetch_add(1, Ordering::SeqCst);
                let envelope = ToolCallEnvelope::from_provider(call, "");
                let mut result = ToolResult::new(
                    &envelope,
                    ToolStatus::Succeeded,
                    true,
                    "Performing Streamed Install\nadb: failed to install app.apk: Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled by user]".into(),
                );
                result.meta = json!({"exit_code": 0});
                Box::pin(async move { result })
            }
        }

        let commands = [
            "Write-Host 'try 1'; adb install -r app.apk 2>&1 | Out-String",
            "adb install -r -d app.apk 2>&1 | Out-String",
            "adb install -t -r app.apk 2>&1 | Out-String",
            "adb -s emulator-5554 install -g app.apk 2>&1 | Out-String",
            "cmd /c adb install --bypass-low-target-sdk-block app.apk 2>&1 | Out-String",
            "adb install --instant app.apk 2>&1 | Out-String",
            "adb install --abi arm64-v8a app.apk 2>&1 | Out-String",
            "adb install --user 0 -r app.apk 2>&1 | Out-String",
            "adb install --fastdeploy app.apk 2>&1 | Out-String",
            "adb install --no-streaming app.apk 2>&1 | Out-String",
            "adb install --force-queryable app.apk 2>&1 | Out-String",
            "adb install --dont-kill app.apk 2>&1 | Out-String",
        ];
        let replies: Vec<Response> = commands
            .iter()
            .enumerate()
            .map(|(i, cmd)| {
                let args = json!({"cmd": cmd}).to_string();
                let call = json!({
                    "index": 0,
                    "id": format!("exec-{i}"),
                    "function": {"name": "exec", "arguments": args},
                });
                let body = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({"choices": [{"delta": {"tool_calls": [call]}}]}),
                    json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
                );
                Response::sse(body)
            })
            .collect();

        let provider = ScriptedProvider::start(replies).await;
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), "s-err-stall").unwrap();
        let fs = FsTool::new(workspace.path()).unwrap();
        let dispatches = Arc::new(AtomicUsize::new(0));
        let mut engine = Engine::with_parts(
            journal,
            fs,
            ProviderClient::with_protocol(provider.url(), "test-key", ProviderProtocol::OpenAi),
            Box::new(MaskedAdbFailureHost {
                dispatches: Arc::clone(&dispatches),
            }),
            "fixture-model",
        );

        let mut events = Vec::new();
        engine
            .chat_events("Install the APK onto the device.", |event| {
                events.push(event)
            })
            .await
            .expect("repeated-error stall terminates cleanly as budget stop");

        drop(provider);
        assert_eq!(
            dispatches.load(Ordering::SeqCst),
            10,
            "turn must stop after 10 consecutive no-edit error batches before billing request 11"
        );

        let rows = Journal::new(home.path(), "s-err-stall")
            .unwrap()
            .read_all()
            .unwrap();
        let provider_requests = rows
            .iter()
            .filter(|row| row.kind() == Some("provider_request"))
            .count();
        assert_eq!(provider_requests, 10);
        let budget = rows
            .iter()
            .find(|row| row.kind() == Some("budget"))
            .expect("budget row must be journaled");
        assert_eq!(budget.get("axis"), Some(&json!("progress")));
        assert_eq!(budget.get("requests"), Some(&json!(10)));
        assert_eq!(
            budget.get("error_signature"),
            Some(&json!("INSTALL_FAILED_USER_RESTRICTED"))
        );
        assert_eq!(budget.get("error_repeats"), Some(&json!(10)));
        assert_eq!(budget.get("stopped_before_billing"), Some(&json!(true)));

        let turn_end = rows.last().expect("turn_end row");
        assert_eq!(turn_end.kind(), Some("turn_end"));
        assert_eq!(turn_end.get("reason"), Some(&json!("budget")));
        assert_eq!(turn_end.get("axis"), Some(&json!("progress")));

        assert!(
            events.iter().any(|ev| matches!(
                ev,
                EngineEvent::TurnEnded { reason, axis: Some("progress") } if reason == "budget"
            )),
            "EngineEvent::TurnEnded must report reason=budget, axis=progress"
        );
    }

    #[tokio::test]
    async fn benign_search_exit_one_does_not_abort_sibling_read_calls_in_batch() {
        use super::tests::{answer, ScriptedProvider};
        use super::Engine;
        use crate::journal::Journal;
        use crate::provider::{ProviderClient, ProviderProtocol, ToolCall};
        use crate::tools::{FsTool, ToolCallEnvelope, ToolHost, ToolResult, ToolStatus};
        use serde_json::json;
        use std::pin::Pin;
        use std::sync::{Arc, Mutex};
        use tempfile::tempdir;

        struct BatchProbeHost {
            executed: Arc<Mutex<Vec<String>>>,
        }
        impl ToolHost for BatchProbeHost {
            fn execute<'a>(
                &'a self,
                call: &'a ToolCall,
            ) -> Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
                self.executed
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}", call.name, call.id));
                let envelope = ToolCallEnvelope::from_provider(call, "");
                let result = if call.name == "exec" {
                    // Model the supervisor's actual result for an empty search.
                    // Failed searches with the same code have a separate barrier test.
                    let mut r =
                        ToolResult::new(&envelope, ToolStatus::BenignNoMatch, true, String::new());
                    r.meta = json!({
                        "exit_code": 1,
                        "timed_out": false,
                        "cancelled": false,
                        "cancelled_after_action": false,
                        "benign_exit": true,
                    });
                    r
                } else {
                    ToolResult::new(
                        &envelope,
                        ToolStatus::Succeeded,
                        true,
                        "target body\n".into(),
                    )
                };
                Box::pin(async move { result })
            }
        }

        let calls = [
            ("c0", "exec", json!({"cmd": "rg missing_symbol src/"})),
            ("c1", "exec", json!({"cmd": "grep -rn missing_symbol src/"})),
            ("c2", "exec", json!({"cmd": "where nonexistent_tool"})),
            ("c3", "read", json!({"path": "target.txt"})),
        ];
        let tool_calls: Vec<_> = calls
            .iter()
            .enumerate()
            .map(|(index, (id, name, args))| {
                json!({
                    "index": index,
                    "id": id,
                    "function": {"name": name, "arguments": args.to_string()},
                })
            })
            .collect();
        let batch_body = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"choices": [{"delta": {"tool_calls": tool_calls}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        );
        let provider = ScriptedProvider::start(vec![
            super::tests::Response::sse(batch_body),
            answer("Checked target.txt after search probes."),
        ])
        .await;

        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), "s-benign-batch").unwrap();
        let executed = Arc::new(Mutex::new(Vec::new()));
        let mut engine = Engine::with_parts(
            journal,
            FsTool::new(workspace.path()).unwrap(),
            ProviderClient::with_protocol(provider.url(), "test-key", ProviderProtocol::OpenAi),
            Box::new(BatchProbeHost {
                executed: Arc::clone(&executed),
            }),
            "fixture-model",
        );

        let reply = engine.chat("Search and read target.txt").await.unwrap();
        drop(provider);
        assert_eq!(reply, "Checked target.txt after search probes.");
        assert_eq!(executed.lock().unwrap().len(), 4);

        let rows = Journal::new(home.path(), "s-benign-batch")
            .unwrap()
            .read_all()
            .unwrap();
        let results: Vec<_> = rows
            .iter()
            .filter(|row| row.kind() == Some("tool_result"))
            .collect();
        assert_eq!(results.len(), 4);
        assert_eq!(results[3].get("name"), Some(&json!("read")));
        assert_eq!(results[3].get("status"), Some(&json!("succeeded")));
        assert_eq!(results[3].get("executed"), Some(&json!(true)));
    }

    #[tokio::test]
    async fn stream_transport_error_retries_after_settled_tool_calls() {
        use super::tests::{answer, Response, ScriptedProvider};
        use super::Engine;
        use crate::journal::Journal;
        use crate::provider::{ProviderClient, ProviderProtocol};
        use crate::tools::{FsTool, RejectingToolHost};
        use serde_json::json;
        use tempfile::tempdir;

        let first_call = json!({
            "index": 0,
            "id": "r1",
            "function": {"name": "read", "arguments": json!({"path": "a.txt"}).to_string()},
        });
        let first_batch = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"choices": [{"delta": {"tool_calls": [first_call]}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        );
        let provider = ScriptedProvider::start(vec![
            Response::sse(first_batch),
            Response::http_error(502, "bad gateway"),
            answer("Recovered after retry."),
        ])
        .await;

        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), "s-stream-retry").unwrap();
        let mut engine = Engine::with_parts(
            journal,
            FsTool::new(workspace.path()).unwrap(),
            ProviderClient::with_protocol(provider.url(), "test-key", ProviderProtocol::OpenAi),
            Box::new(RejectingToolHost),
            "fixture-model",
        );

        let reply = engine.chat("Read a.txt and answer.").await.unwrap();
        assert_eq!(provider.finish().await.len(), 3);
        assert_eq!(reply, "Recovered after retry.");

        let rows = Journal::new(home.path(), "s-stream-retry")
            .unwrap()
            .read_all()
            .unwrap();
        assert!(rows.iter().any(|row| row.kind() == Some("retry")));
    }
}
