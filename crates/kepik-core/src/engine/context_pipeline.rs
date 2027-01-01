//! F6a2 — provider-boundary role mapper (the ONLY place roles change).
//!
//! The context projection keeps `system` roles for the static prefix and the
//! volatile tail (h130 cache-stability economics; the difference is pinned by
//! `fixtures/context-memory/role_mapping_v1/` and recorded in the 9-row
//! `ROLE_MAPPING` table in `memory/context_assembly.rs`). This module
//! translates projection semantics → Python-IR roles EXACTLY ONCE per turn,
//! producing a [`ProjectedRequest`] whose `messages` carry the roles the
//! shipped provider adapters already understand. The four wire layouts then
//! place those IR roles per their own verified shape (Anthropic top-level
//! `system` array with `cache_control`; Gemini `systemInstruction` for the
//! genuine system only; Responses `system` input item; OpenAI Chat leading
//! `system` message).
//!
//! # Seat model (no second one)
//! Classification reads ONLY the shipped `ContextStats` seats and the shipped
//! text markers: `breakpoints.static_prefix_end`, `breakpoints.
//! volatile_tail_start`, `evidence.rendered`, `is_work_state_message`,
//! `KNOWN_SLOT_PREFIX` and `DEFAULT_RECALL_HEADER`. Nothing here re-derives
//! a seat model, and `ContextStats` is not extended.
//!
//! # Edge choice (recorded)
//! This file physically lives at `engine/context_pipeline.rs`. F6a2 declared it
//! from `lib.rs` with an explicit `#[path]` (engine.rs had to stay
//! byte-untouched in that slice); F6a3 RE-HOMED the declaration under
//! `engine::` (engine.rs module block) with a `pub use` at the crate root so
//! the `crate::context_pipeline` paths keep compiling. It imports `memory`
//! (projection types) AND `provider` (wire types + [`ChatToolCall`]). The
//! reverse edge (`provider` → `memory`) is forbidden and does not exist:
//! `ProjectedRequest` and `WireLayout` are declared in `provider.rs`, so
//! provider stays memory-free.
//!
//! # F6a3 — the context spine (KEPIK_CONTEXT_SPINE)
//! [`ContextSpineConfig`] is the fail-closed flag contract: the product
//! boundary resolves it ONCE and the engine receives the bool, so the engine
//! constructors never re-read the environment. Default ON; falsy
//! {0,false,off,no} opts out. Truthy
//! {1,true,on,yes}; ANY other value is a construction error with the
//! exact pinned text (`ContextSpineConfig::INVALID_TEXT`) — never a turn
//! error. When ON, [`ContextPipeline`] runs the full memory-context
//! assembly once per engine ITERATION (after the steering/seam-A block and
//! the Boundary/Preparing observations, before the request retry loop),
//! reuses the shipped [`map_projection`] to produce a
//! [`ProjectedRequest`], and drives the provider through the projected
//! route. OFF (explicit `0`/`false`/`off`/`no`) keeps the exact legacy bytes
//! and performs NO extra I/O.
//! Assembly hard errors are [`EngineError::ContextSpine`]: ONE error
//! terminal row at stage `context_spine` (RUST-ONLY), no fallback, no
//! retry, no provider request. The staged-write drivers ([`drivers`]) are
//! the O-1..O-4 caller-owned seams (find-before-write, boundary encoding,
//! caller-owned inputs, once-per-episode scheduling).
//!
//! # Result signature (recorded deviation)
//! F6-M8 §4 writes the mapper "at signature level" as `-> ProjectedRequest`.
//! §4 also names `projected_seat_pointing_at_dropped_message_is_a_hard_error`,
//! which an infallible mapper cannot express without smuggling a sentinel
//! value the caller must re-check. The mapper therefore returns
//! `Result<ProjectedRequest, ProjectionError>`; the deviation is recorded here
//! and in `docs/history/kern-python/RUST-PORT-STATUS.md`.
use crate::memory::context_assembly::{is_work_state_message, ContextStats, KNOWN_SLOT_PREFIX};
use crate::memory::project_reader::ContextMessage;
use crate::memory::recall::DEFAULT_RECALL_HEADER;
use crate::provider::{ChatMessage, ChatToolCall, ProjectedRequest};
use serde_json::Value;

// ============================================================================
// F6a3 — the context spine (KEPIK_CONTEXT_SPINE)
// ============================================================================

/// The parsed `KEPIK_CONTEXT_SPINE` flag. Fail-closed contract, parsed ONCE at
/// Engine construction:
///
/// - unset => ON (the context/memory spine is the default posture)
/// - "0" / "false" / "off" / "no" (case-insensitive) => OFF
/// - "1" / "true" / "on" / "yes" (case-insensitive) => ON
/// - ANY other nonempty value => a construction error carrying
///   [`ContextSpineConfig::INVALID_TEXT`] byte-exactly (never a turn error,
///   never silently coerced OFF).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextSpineConfig {
    pub enabled: bool,
}

impl ContextSpineConfig {
    /// The exact construction-error text for an unknown value (test-pinned;
    /// the brief requires an exact documented text but supplies no oracle
    /// string, so this is the lane-authored, lane-pinned text, recorded in
    /// the F6a3 ledger entry and CORRECTIONS.md).
    pub const INVALID_TEXT: &'static str =
        "KEPIK_CONTEXT_SPINE must be one of 1, true, on, yes (enabled) or 0, false, off, no (disabled), or unset; an unknown value is a construction error, not a silent default";

    /// Parse the flag from the process environment. The ONLY environment
    /// read in the spine contract.
    ///
    /// Fail-closed on a non-Unicode value: `std::env::var` returns `None` for
    /// both "unset" and "not valid UTF-8", so using it here would silently
    /// treat a malformed flag as unset (and therefore ON). `var_os` keeps the
    /// two cases distinct: a present value that is not Unicode is an INVALID
    /// construction error, exactly like an unknown string.
    pub fn from_env() -> Result<Self, String> {
        match std::env::var_os("KEPIK_CONTEXT_SPINE") {
            None => Self::parse(None),
            Some(value) => match value.to_str() {
                Some(text) => Self::parse(Some(text)),
                None => Err(Self::INVALID_TEXT.to_owned()),
            },
        }
    }

    /// Pure parse over an Option<&str> so tests pin the table without
    /// touching process state. Unset means ON: the spine is the default
    /// posture, and `0`/`false`/`off`/`no` opt out.
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        let Some(raw) = value else {
            return Ok(Self { enabled: true });
        };
        match raw.to_ascii_lowercase().as_str() {
            "" | "0" | "false" | "off" | "no" => Ok(Self { enabled: false }),
            "1" | "true" | "on" | "yes" => Ok(Self { enabled: true }),
            _ => Err(Self::INVALID_TEXT.to_owned()),
        }
    }
}

/// A cache seat whose target projection message was DROPPED (empty text, so it
/// never reaches the wire) must never be silently re-pointed at a survivor:
/// cache economics measured against a message the model never saw would be
/// fiction. The mapper refuses instead of guessing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionError {
    /// The static seat (the anchor, `static_prefix_end - 1`) or the
    /// volatile-tail seat (the last history block, `volatile_tail_start - 1`)
    /// points at a projection message that is absent from `view` or empty and
    /// therefore omitted from the wire.
    DroppedSeat { seat: &'static str, index: usize },
}

impl std::fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProjectionError::DroppedSeat { seat, index } => write!(
                f,
                "projected cache seat `{seat}` points at a dropped message at index {index}"
            ),
        }
    }
}

impl std::error::Error for ProjectionError {}

/// One classified seat. The `system` projection role splits BY SEAT; every
/// other projection role passes through unchanged (Python `_ir_to_*` role
/// passthrough).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IrSeat {
    /// The frozen tools-text block (`"[]"` when no tools are declared).
    /// IR role `system`. Native tools omit the empty catalog.
    ToolsText,
    /// The genuine system prompt: HOISTED out of `messages` into
    /// `ProjectedRequest.system`. Empty => omitted entirely.
    System,
    /// The content-hashed `<work-anchor>` block. IR role `user`.
    Anchor,
    /// Harness-authored `known:` and legacy tail blocks. IR role `system`.
    TailBlock,
    /// Historical dialogue and notes retrieved by the recall renderer.
    /// Preserve the budgeted text, with at most user authority.
    Recall,
    /// The `<work-state>` tail seat. IR role `user`.
    WorkState,
    /// A shipped dialogue message (`user` / `assistant` / `tool`), including
    /// the pinned-facts, mission-packet and evidence seats (all projection
    /// role `user`). IR role passthrough.
    History,
    /// The `<active-instruction>` seat: verbatim user instructions of the
    /// active turn. IR role `user` — user authority is never promoted to
    /// system/developer by the mapper.
    ActiveInstruction,
}

impl IrSeat {
    /// The Python-IR role this seat emits, or `None` when the seat is hoisted
    /// out of the message list entirely.
    fn ir_role(self) -> Option<&'static str> {
        match self {
            IrSeat::System => None,
            IrSeat::ToolsText | IrSeat::TailBlock => Some("system"),
            IrSeat::Anchor | IrSeat::Recall | IrSeat::WorkState | IrSeat::ActiveInstruction => {
                Some("user")
            }
            IrSeat::History => None, // caller uses the message's own role
        }
    }
}

/// Does the wire keep this message despite its empty visible text?
///
/// Two cases survive:
/// 1. An assistant carrying `tool_calls` — the `tool_use` blocks are the
///    payload, and the empty visible text is normal.
/// 2. A `role: "tool"` message with a `tool_call_id` — this is a tool result
///    whose content happens to be empty (e.g. empty-file `tool_read`). The
///    oracle emits it unconditionally (`client.py:1140-1142, 1241-1256`) and
///    the legacy serializer keeps it (`provider.rs:1000-1007`). Dropping it
///    would orphan the preceding `tool_use`, causing a provider 400.
///
/// Used by BOTH the seat pre-check and the mapping loop so they never drift.
fn is_kept_despite_empty_text(message: &ContextMessage) -> bool {
    // Case 1: assistant with tool_calls.
    let carries_tool_calls = message
        .tool_calls
        .as_ref()
        .is_some_and(|calls| calls.iter().any(|call| tool_call_identity(call).is_some()));
    if carries_tool_calls {
        return true;
    }
    // Case 2: tool result (role "tool" with a tool_call_id).
    if message.role == "tool" && message.tool_call_id.is_some() {
        return true;
    }
    // Case 3: non-empty media payload (e.g. media-only user turns).
    if message
        .media
        .as_ref()
        .is_some_and(crate::memory::pager::py_truthy)
    {
        return true;
    }
    false
}

/// Only an objective that survived intact as a user message can stand in for
/// its own anchor. Keep the anchor if pressure removed the original, or if it
/// contains even one additional constraint, task, or prior-session note.
fn visible_objective(
    anchor: &str,
    history: &[ContextMessage],
    original_user: Option<&str>,
) -> bool {
    let Some((_, body)) = anchor.split_once("\">\n") else {
        return false;
    };
    let Some(objective) = body
        .strip_prefix("objective: ")
        .and_then(|b| b.strip_suffix("\n</work-anchor>"))
    else {
        return false;
    };
    if objective.is_empty()
        || objective.contains(['\n', '\r'])
        || !crate::memory::context_engine::anchor_version_is_valid(anchor)
    {
        return false;
    }
    // The anchor flattens whitespace. Compare its entire untruncated
    // contents against the source, then require that exact original in
    // history. A later message with different indentation cannot replace it.
    let original = original_user.unwrap_or(objective);
    if original != objective
        && !original
            .split(crate::memory::pager::is_py_space)
            .filter(|s| !s.is_empty())
            .eq(objective.split(' '))
    {
        return false;
    }
    history
        .iter()
        .any(|m| m.role == "user" && m.text == original)
}

/// Map a projection view plus its assembly report into a provider-neutral
/// [`ProjectedRequest`]. Pure: no protocol input, no I/O, no clock, no env.
///
/// Empty messages are omitted (Python filters empty content blocks), EXCEPT
/// messages that [`is_kept_despite_empty_text`] exempts: assistant tool-call
/// carriers and tool results with a `tool_call_id`. A cache seat whose target
/// is omitted is [`ProjectionError::DroppedSeat`], never a silent re-point.
pub fn map_projection(
    view: &[ContextMessage],
    stats: &ContextStats,
) -> Result<ProjectedRequest, ProjectionError> {
    map_projection_with_source(view, stats, None, None).map(|(projection, _)| projection)
}

fn map_projection_with_source(
    view: &[ContextMessage],
    stats: &ContextStats,
    original_user: Option<&str>,
    episode_index: Option<usize>,
) -> Result<(ProjectedRequest, Option<usize>), ProjectionError> {
    let mut after_episode = None;
    let static_prefix_end = stats.breakpoints.static_prefix_end;
    let volatile_tail_start = stats.breakpoints.volatile_tail_start;
    // Static seat = the anchor = the last static-prefix block, when the
    // anchor is actually present. After a ladder drop-anchor the prefix
    // has two seats (tools + system) and there is NO static seat: the
    // system seat is hoisted, never a cache breakpoint, and an empty
    // system must not fail as a dropped seat.
    let static_seat = (static_prefix_end >= 3).then_some(static_prefix_end - 1);

    if let Some(seat) = static_seat {
        match view.get(seat) {
            None => {
                return Err(ProjectionError::DroppedSeat {
                    seat: "static",
                    index: seat,
                })
            }
            Some(message) if message.text.is_empty() && !is_kept_despite_empty_text(message) => {
                return Err(ProjectionError::DroppedSeat {
                    seat: "static",
                    index: seat,
                })
            }
            Some(_) => {}
        }
    }

    let mut system = String::new();
    let mut messages: Vec<ChatMessage> = Vec::new();
    let mut cache_breakpoints: Vec<usize> = Vec::new();
    let mut last_history_ir_index: Option<usize> = None;

    for (index, message) in view.iter().enumerate() {
        let seat = classify_seat(
            index,
            message,
            stats,
            static_prefix_end,
            volatile_tail_start,
        );
        let is_static_seat = static_seat == Some(index);
        // Omit both the duplicate and its own cache breakpoint. The index of
        // the surviving history breakpoint is computed from emitted messages.
        if is_static_seat
            && view
                .get(static_prefix_end..volatile_tail_start)
                .is_some_and(|history| visible_objective(&message.text, history, original_user))
        {
            continue;
        }

        // Python filters empty content blocks (`client.py` `_append_user`).
        // The shared predicate exempts tool-call carriers and tool results.
        if message.text.is_empty() && !is_kept_despite_empty_text(message) {
            continue;
        }

        let Some(ir_role) = seat.ir_role().or_else(|| {
            // `IrSeat::History` passes the projection role through.
            (seat == IrSeat::History).then_some(message.role.as_str())
        }) else {
            // `IrSeat::System`: hoisted, never a wire message.
            system = message.text.clone();
            continue;
        };

        messages.push(ChatMessage {
            role: ir_role.to_owned(),
            content: message.text.clone(),
            tool_call_id: message.tool_call_id.clone(),
            // `tool_name` is an engine-carried field (P9) the projection does
            // not model; the Gemini adapter already falls back to the call id.
            tool_name: None,
            tool_calls: convert_tool_calls(&message.tool_calls),
            // Staged media/thinking fields are carried through; the validator
            // (`validate_staged_message_fields`, called by `stream_chat_projected`
            // before any transport) refuses them loudly before the wire, matching
            // the legacy path's loud-refusal contract (`provider.rs:30-40`).
            // Zeroing here would make the refusal unreachable for real mapper
            // output, turning a detectable error into silent data loss.
            media: message
                .media
                .as_ref()
                .map(crate::provider::media_from_projection_value),
            reasoning: message.thinking.clone(),
            reasoning_signature: message.thinking_signature.clone(),
        });
        if episode_index == Some(index) && seat == IrSeat::History {
            after_episode = Some(messages.len());
        }
        let ir_index = messages.len() - 1;
        if is_static_seat && !cache_breakpoints.contains(&ir_index) {
            cache_breakpoints.push(ir_index);
        }
        // Track the last surviving non-dropped history message so the
        // `volatile-tail` breakpoint always lands cleanly on a real wire
        // message (or is omitted when no history survives), never crashing on
        // a dropped trailing message.
        if index >= static_prefix_end && index < volatile_tail_start {
            last_history_ir_index = Some(ir_index);
        }
    }

    if let Some(ir_index) = last_history_ir_index {
        if !cache_breakpoints.contains(&ir_index) {
            cache_breakpoints.push(ir_index);
        }
    }

    Ok((
        ProjectedRequest {
            system,
            messages,
            cache_breakpoints,
        },
        after_episode,
    ))
}

/// Classify one projection message's seat from the shipped `ContextStats`
/// breakpoints, the evidence flag and the shipped text markers. The static
/// prefix is `tools-text → system → anchor` by construction (G2), the evidence
/// seat sits EXACTLY at `volatile_tail_start` when rendered (S1), and the
/// remaining tail messages are `known:` / recall / `<work-state>`.
fn classify_seat(
    index: usize,
    message: &ContextMessage,
    stats: &ContextStats,
    static_prefix_end: usize,
    volatile_tail_start: usize,
) -> IrSeat {
    if index < static_prefix_end {
        if index == 0 {
            return IrSeat::ToolsText;
        }
        // The last prefix seat is the anchor only in a three-seat
        // prefix (the degradation floor rebuilds a two-seat prefix
        // without it; the system seat must not be misclassified).
        if index + 1 == static_prefix_end && static_prefix_end >= 3 {
            return IrSeat::Anchor;
        }
        return IrSeat::System;
    }
    if index >= volatile_tail_start {
        if message.text.starts_with("<active-instruction>") {
            return IrSeat::ActiveInstruction;
        }
        // Text markers take priority over the evidence flag: the evidence
        // flag can be stale (computed pre-pressure, never refreshed after the
        // drop-evidence rung at context_assembly.rs:4769-4818). A work-state
        // keystone at volatile_tail_start must be classified WorkState even
        // when stats.evidence.rendered is still true from before the drop.
        if is_work_state_message(&message.text) {
            return IrSeat::WorkState;
        }
        if message.text.starts_with(KNOWN_SLOT_PREFIX) {
            return IrSeat::TailBlock;
        }
        // The native renderer seats a prefix under pressure. The opening
        // line survives whenever any recalled text does, even if the closing
        // tag or the evidence seat has been dropped.
        if let Some((DEFAULT_RECALL_HEADER, _)) = message
            .text
            .strip_prefix('<')
            .and_then(|text| text.split_once(">\n"))
        {
            return IrSeat::Recall;
        }
        // The evidence seat is a projection `user` message at exactly
        // `volatile_tail_start` when rendered: passthrough, NOT a tail block
        // (its text is neither `<work-state>` nor `known:`).
        if index == volatile_tail_start && stats.evidence.rendered {
            return IrSeat::History;
        }
        // Preserve the legacy role for unrecognized tail harness text.
        return IrSeat::TailBlock;
    }
    IrSeat::History
}

/// Read the identity required for a tool call to survive conversion. Use the
/// same filter for empty carriers so a cache breakpoint cannot name a message
/// whose only payload would be discarded.
fn tool_call_identity(call: &Value) -> Option<(&str, &str)> {
    Some((call.get("id")?.as_str()?, call.get("name")?.as_str()?))
}

/// Convert the pager-shaped `tool_calls` value list (`{id,name,arguments}`,
/// `memory/pager.rs` / `complete_exchanges` renumbering) into the provider IR's
/// typed call list. A row missing `id` or `name` is dropped, matching the
/// pager's own filtering; an all-malformed list becomes `None` so no empty
/// `tool_calls: []` reaches the wire.
fn convert_tool_calls(calls: &Option<Vec<Value>>) -> Option<Vec<ChatToolCall>> {
    let calls = calls.as_ref()?;
    let converted: Vec<ChatToolCall> = calls
        .iter()
        .filter_map(|call| {
            let (id, name) = tool_call_identity(call)?;
            let arguments = call
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            Some(ChatToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                arguments,
            })
        })
        .collect();
    if converted.is_empty() {
        None
    } else {
        Some(converted)
    }
}

/// Test-only fixture builders: the ONE scenario (pins + history + tail +
/// evidence) that the mapper golden and the four wire goldens share. Exposed
/// `pub(crate)` so the provider wire tests consume the same bytes the mapper
/// test pins. `view` + `stats` are built directly (no assembler) so the mapper
/// is proven over its actual inputs, deterministically.
#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use crate::memory::context_assembly::{
        AssemblyBudgets, BreakpointReport, ContextStats, EvidenceStats, H130Report, MissionStats,
        PressureStats, RecallStats, SubagentStats,
    };
    use serde_json::json;

    /// View indices: 0 tools-text, 1 genuine system, 2 anchor (static seat),
    /// 3 pinned-facts, 4-8 history (5 = assistant tool round-trip, 6 = tool
    /// result, 8 = last history = volatile-tail seat), 9 evidence (rendered, at
    /// `volatile_tail_start`), 10 known block, 11 work-state.
    pub(crate) fn scenario_view() -> Vec<ContextMessage> {
        vec![
            msg("system", "[]"),
            msg("system", "You are kern"),
            msg(
                "system",
                "<work-anchor version=\"7f1e\">first question</work-anchor>",
            ),
            msg(
                "user",
                "<pinned-facts>\n- [PIN note: p1] keep the anchor stable\n</pinned-facts>",
            ),
            msg("user", "first question"),
            ContextMessage {
                role: "assistant".into(),
                text: String::new(),
                tool_calls: Some(vec![json!({
                    "id": "call_9", "name": "read", "arguments": {"path": "a.rs"}
                })]),
                ..Default::default()
            },
            ContextMessage {
                role: "tool".into(),
                text: "1:10 fn main() {}".into(),
                tool_call_id: Some("call_9".into()),
                ..Default::default()
            },
            msg("assistant", "done"),
            msg("user", "second question"),
            msg(
                "user",
                "<execution-evidence>\n- read a.rs: ok\n</execution-evidence>",
            ),
            msg("system", "known:\n- tests pass"),
            // The real assembler emits work-state as role "system"
            // (context_engine.rs:637: VolatileTail::render maps every slot to
            // `role: "system"`). The mapper classifies by TEXT (`is_work_state_message`),
            // not by role, so the IR assignment ("user") is unaffected by the role here.
            msg("system", "<work-state>turn 42</work-state>"),
        ]
    }

    fn msg(role: &str, text: &str) -> ContextMessage {
        ContextMessage {
            role: role.into(),
            text: text.into(),
            ..Default::default()
        }
    }

    /// The scenario's assembly report: `static_prefix_end = 3`,
    /// `volatile_tail_start = 9`, evidence rendered. Every other field is
    /// neutral telemetry the mapper never reads.
    pub(crate) fn scenario_stats() -> ContextStats {
        ContextStats {
            budgets: AssemblyBudgets {
                available: 200_000,
                recall_tokens: 1_500,
                recall_slot_chars: 6_000,
                anchor_chars: 1_000,
                state_chars: 1_200,
                keystone_cap: 8_000,
                known_cap: 2_500,
                tail_total_cap: 6_000,
                tool_chars: 4_000,
            },
            role_mapping: Vec::new(),
            gaps: vec![],
            recall: RecallStats::default(),
            h130: H130Report {
                messages: 3,
                total_messages: 12,
                prefix_chars: 96,
                prefix_ratio: 0.25,
            },
            breakpoints: BreakpointReport {
                static_prefix_end: 3,
                volatile_tail_start: 9,
            },
            pin_count: 1,
            pins_seated_at: Some(3),
            slate_empty_fallback: false,
            anchor_version: "7f1e".into(),
            strict_notes: vec![],
            pressure: PressureStats {
                available: 200_000,
                effective_available: 200_000,
                before_tokens: 0,
                final_tokens: 0,
                fits: true,
                micro_compact: Default::default(),
                micro_note: None,
                rungs: vec![],
                omitted_input_media_n: None,
                input_image_omission: None,
                banner: None,
                anchor_dropped: false,
                pins_survive: true,
                work_state_survives: true,
                static_floor_error: None,
                degraded_event: None,
                metrics_event: None,
                fold_proposal: None,
                economic_selection: Vec::new(),
                economic_target: None,
                economic_decision: String::new(),
                economic_tools_hash: String::new(),
                economic_prefix_hash: String::new(),
            },
            evidence: EvidenceStats {
                rendered: true,
                bytes: 38,
                unresolved_rows: 0,
                resolved_rows: 1,
                unresolved_groups: 0,
                rendered_rows: 1,
                elided_visible: 0,
                verify_count: 0,
                offloaded: false,
                offload_failed: false,
                offload_path: None,
            },
            subagents: SubagentStats::default(),
            mission: MissionStats::default(),
        }
    }

    /// The pinned scenario: `map_projection(view, stats)`.
    pub(crate) fn scenario_projected() -> ProjectedRequest {
        map_projection(&scenario_view(), &scenario_stats())
            .expect("the fixture scenario has no dropped seat")
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{scenario_projected, scenario_stats, scenario_view};
    use super::*;

    #[test]
    fn projected_mapper_golden_matches_the_checked_in_fixture() {
        let golden: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/context-memory/f6_wire_goldens_v1/f6_wire_goldens.json"
        ))
        .unwrap();
        let actual = serde_json::to_value(scenario_projected()).unwrap();
        assert_eq!(
            actual, golden["mapper"],
            "mapper output diverged from the pinned golden"
        );
    }

    #[test]
    fn handoff_position_follows_real_episode_through_provider_omissions() {
        let mut view = scenario_view();
        let stats = scenario_stats();
        // One earlier user message deliberately imitates the pager markup.
        let fake = "<historical-episodes index='unrelated'>".to_owned();
        view[4].text = fake;
        view[8].text = "<historical-episodes index='journal'>".to_owned();
        let (plain, slot) = map_projection_with_source(&view, &stats, None, None).unwrap();
        assert_eq!(slot, None);
        let (bound, slot) = map_projection_with_source(&view, &stats, None, Some(8)).unwrap();
        assert_eq!(plain, bound);
        assert_eq!(slot, Some(8));
        assert_eq!(bound.messages[slot.unwrap() - 1].content, view[8].text);
        view[0].text.clear();
        let (mapped, slot) = map_projection_with_source(&view, &stats, None, Some(8)).unwrap();
        assert_eq!(slot, Some(7));
        assert_eq!(mapped.messages[slot.unwrap() - 1].content, view[8].text);
        view[8].text.clear();
        assert_eq!(
            map_projection_with_source(&view, &stats, None, Some(8))
                .unwrap()
                .1,
            None
        );
    }

    #[test]
    fn visible_objective_replaces_only_an_exact_single_purpose_anchor() {
        let mut view = scenario_view();
        let stats = scenario_stats();
        let anchor = |body| crate::memory::context_engine::render_anchor(body, 1000).0;
        view[2].text = anchor("objective: first question");
        let projected = map_projection(&view, &stats).unwrap();
        assert_eq!(projected.cache_breakpoints, [6]);
        assert_eq!(
            projected
                .messages
                .iter()
                .filter(|m| m.content.contains("first question"))
                .count(),
            1
        );
        assert_eq!(projected.messages[6].content, "second question");
        for body in [
            "objective: first question\nconstraints (user):\n- keep data",
            "objective: first",
            "objective: original question",
        ] {
            view[2].text = anchor(body);
            assert_eq!(
                map_projection(&view, &stats).unwrap().cache_breakpoints,
                [1, 7]
            );
        }
        view[2].text = anchor("objective: first question");
        view[4].role = "assistant".into();
        let folded = map_projection(&view, &stats).unwrap();
        assert_eq!(folded.messages[1].content, view[2].text);
        assert_eq!(folded.cache_breakpoints, [1, 7]);
    }

    #[test]
    fn normalized_objective_requires_the_original_user_formatting() {
        let mut view = scenario_view();
        let stats = scenario_stats();
        let original = "if ready:\n    print(\"A  B\")";
        let flattened = "if ready: print(\"A B\")";
        let anchor = |body: &str| crate::memory::context_engine::render_anchor(body, 1200).0;
        view[2].text = anchor(&format!("objective: {flattened}"));
        view[4].text = original.into();
        // A mapper without source provenance must not guess from whitespace.
        assert_eq!(
            map_projection(&view, &stats).unwrap().cache_breakpoints,
            [1, 7]
        );
        let map = |view: &[ContextMessage]| {
            map_projection_with_source(view, &stats, Some(original), None)
                .unwrap()
                .0
        };
        let projected = map(&view);
        assert_eq!(projected.cache_breakpoints, [6]);
        assert_eq!(projected.messages[2].content, original);
        assert_eq!(projected.messages[6].content, "second question");

        // A later goal can equal the rendered anchor while the original
        // formatted user row is no longer visible.
        view[8].text = flattened.into();
        let both = map(&view);
        assert_eq!(both.messages[2].content, original);
        assert_eq!(both.messages[6].content, flattened);
        view[4].text = "if ready:\n\tprint(\"A  B\")".into();
        assert_eq!(map(&view).cache_breakpoints, [1, 7]);

        view[4].text = original.into();
        for body in [
            "objective: if ready: print…",
            "objective: if ready: print(\"A B\")\nconstraints (user):\n- keep data",
        ] {
            view[2].text = anchor(body);
            assert_eq!(map(&view).cache_breakpoints, [1, 7]);
        }
    }

    #[test]
    fn projected_two_seat_prefix_without_anchor_maps() {
        // Degradation floor: the rebuilt prefix has two seats (tools +
        // system, no anchor). There is no static seat to drop: the
        // system is hoisted and even an EMPTY system must not fail as
        // DroppedSeat, while history still maps normally.
        for system_text in ["sys text", ""] {
            let view = vec![
                ContextMessage {
                    role: "system".into(),
                    text: "[]".into(),
                    ..Default::default()
                },
                ContextMessage {
                    role: "system".into(),
                    text: system_text.into(),
                    ..Default::default()
                },
                ContextMessage {
                    role: "user".into(),
                    text: "hello".into(),
                    ..Default::default()
                },
            ];
            let mut stats = scenario_stats();
            stats.breakpoints.static_prefix_end = 2;
            stats.breakpoints.volatile_tail_start = 3;
            let projected = map_projection(&view, &stats).expect("two-seat prefix maps");
            assert_eq!(projected.system, system_text);
            // ToolsText stays the first wire message (role system);
            // the system seat is hoisted, never a message.
            assert_eq!(projected.messages.len(), 2);
            assert_eq!(projected.messages[0].role, "system");
            assert_eq!(projected.messages[1].role, "user");
            assert_eq!(projected.messages[1].content, "hello");
        }
    }

    #[test]
    fn projected_seat_pointing_at_dropped_message_repoints_volatile_tail_cleanly() {
        // The volatile-tail seat is index 8 (the last history block,
        // `volatile_tail_start - 1`). Empty text => the wire omits it, so
        // map_projection cleanly re-points the volatile-tail breakpoint onto the
        // last surviving history message (view[7] -> ir index 6) instead of
        // crashing the session.
        let mut view = scenario_view();
        view[8].text = String::new();
        let projected = map_projection(&view, &scenario_stats())
            .expect("dropped message at volatile-tail index must map cleanly");
        assert_eq!(projected.cache_breakpoints, vec![1, 6]);
        assert_eq!(projected.messages[6].content, "done");

        // When ALL history messages are empty/dropped, the volatile-tail
        // breakpoint is omitted cleanly without failing.
        let mut no_history_view = scenario_view();
        for slot in no_history_view.iter_mut().take(9).skip(3) {
            *slot = ContextMessage {
                role: "user".into(),
                text: String::new(),
                ..Default::default()
            };
        }
        let no_history_proj = map_projection(&no_history_view, &scenario_stats())
            .expect("all-dropped history omits volatile-tail cleanly");
        assert_eq!(no_history_proj.cache_breakpoints, vec![1]);

        // The static seat is the anchor at index 2; empty static anchor still fails.
        let mut view = scenario_view();
        view[2].text = String::new();
        let error = map_projection(&view, &scenario_stats()).unwrap_err();
        assert!(
            matches!(
                error,
                ProjectionError::DroppedSeat {
                    seat: "static",
                    index: 2
                }
            ),
            "{error:?}"
        );
        assert!(error.to_string().contains("static"));

        // An empty NON-seat message is simply omitted, never an error.
        let mut view = scenario_view();
        view[7].text = String::new();
        let projected = map_projection(&view, &scenario_stats()).unwrap();
        assert!(
            !projected
                .messages
                .iter()
                .any(|m| m.role == "assistant" && m.content.contains("done")),
            "an empty non-seat message is omitted"
        );
    }

    // ---- C1 regression: empty-text tool_result must SURVIVE mapping ----

    #[test]
    fn empty_tool_result_survives_mapping() {
        // An empty-file tool_read yields an empty-text role "tool" message
        // with tool_call_id set. The oracle (kern/client.py:1140-1142,
        // 1241-1256) emits it unconditionally; the legacy serializer keeps it
        // (provider.rs:1000-1007). The mapper must NOT drop it.
        let mut view = scenario_view();
        // Replace the existing tool result (index 6) with an empty-text one.
        view[6] = ContextMessage {
            role: "tool".into(),
            text: String::new(),
            tool_call_id: Some("call_9".into()),
            ..Default::default()
        };
        let projected = map_projection(&view, &scenario_stats()).unwrap();
        // The empty tool result must appear as a role "tool" message.
        let tool_msgs: Vec<&ChatMessage> = projected
            .messages
            .iter()
            .filter(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call_9"))
            .collect();
        assert_eq!(
            tool_msgs.len(),
            1,
            "empty-text tool_result must survive mapping: {:#?}",
            projected.messages
        );
        assert_eq!(tool_msgs[0].content, "", "content is the empty string");
    }

    // ---- C2 regression: DroppedSeat pre-check must not refuse tool-call carriers ----

    #[test]
    fn seat_on_empty_text_assistant_with_tool_calls_is_not_dropped() {
        // An empty-text assistant carrying tool_calls is wire-valid (the
        // tool_use blocks are the payload). Placing a seat on it must NOT
        // raise DroppedSeat.
        let mut view = scenario_view();
        // Place the assistant tool-call carrier at the volatile-tail seat
        // position (index 8 = volatile_tail_start - 1).
        view[8] = ContextMessage {
            role: "assistant".into(),
            text: String::new(),
            tool_calls: Some(vec![serde_json::json!({
                "id": "call_tail", "name": "read", "arguments": {"path": "b.rs"}
            })]),
            ..Default::default()
        };
        let result = map_projection(&view, &scenario_stats());
        assert!(
            result.is_ok(),
            "empty-text assistant with tool_calls must NOT be DroppedSeat: {result:?}"
        );
        let projected = result.unwrap();
        // The message must map to an assistant with tool_calls.
        assert!(
            projected.messages.iter().any(|m| m.role == "assistant"
                && m.tool_calls
                    .as_ref()
                    .is_some_and(|calls| calls.iter().any(|c| c.id == "call_tail"))),
            "the tool-call carrier must survive mapping"
        );

        // A plain empty seat message at the volatile-tail index is omitted and
        // the breakpoint falls back cleanly to the previous surviving history message.
        let mut view2 = scenario_view();
        view2[8] = ContextMessage {
            role: "user".into(),
            text: String::new(),
            ..Default::default()
        };
        let fallback = map_projection(&view2, &scenario_stats())
            .expect("plain empty message at volatile-tail must map cleanly");
        assert_eq!(fallback.cache_breakpoints, vec![1, 6]);
    }

    #[test]
    fn seat_on_media_only_user_message_is_not_dropped() {
        let mut view = scenario_view();
        view[8] = ContextMessage {
            role: "user".into(),
            text: String::new(),
            media: Some(serde_json::json!([{"type": "image", "mime": "image/png", "data": "abc"}])),
            ..Default::default()
        };
        let projected = map_projection(&view, &scenario_stats())
            .expect("media-only user message at volatile-tail seat must not raise DroppedSeat");
        assert!(projected
            .messages
            .iter()
            .any(|m| m.role == "user" && m.media.is_some()));
    }

    // ---- C3 regression: media/reasoning must NOT be silently zeroed ----

    #[test]
    fn media_fields_reach_validator_not_silently_zeroed() {
        // The mapper must NOT zero media/reasoning/reasoning_signature. If
        // the fields are present, they must reach the validator (which refuses
        // them loudly). The mapper returning ChatMessages with the fields
        // set proves the zeroing is gone; validate_staged_message_fields
        // then refuses them before transport.
        let mut view = scenario_view();
        view[4].media = Some(serde_json::json!([{"type": "image"}]));
        view[4].thinking = Some("internal reasoning".into());
        view[4].thinking_signature = Some("sig-abc".into());
        let projected = map_projection(&view, &scenario_stats()).unwrap();
        // Find the mapped message for "first question" (index 4 -> user message).
        let user_msg = projected
            .messages
            .iter()
            .find(|m| m.content == "first question")
            .expect("first question must be in the mapped output");
        // The media field must NOT be None (it was silently zeroed before this fix).
        assert!(
            user_msg.media.is_some(),
            "media must NOT be silently zeroed by the mapper: {user_msg:?}"
        );
        // reasoning_signature must NOT be None.
        assert!(
            user_msg.reasoning_signature.is_some(),
            "reasoning_signature must NOT be silently zeroed: {user_msg:?}"
        );
    }

    // ---- C4 regression: stale evidence.rendered must not override work-state ----

    #[test]
    fn stale_evidence_rendered_does_not_override_work_state_classification() {
        // After drop-evidence fires, the evidence seat is gone but
        // stats.evidence.rendered remains stale=true. The work-state
        // keystone at volatile_tail_start must still be classified as
        // WorkState (IR role "user"), not History (passthrough role "system").
        let view = vec![
            ContextMessage {
                role: "system".into(),
                text: "[]".into(),
                ..Default::default()
            },
            ContextMessage {
                role: "system".into(),
                text: "You are kern".into(),
                ..Default::default()
            },
            ContextMessage {
                role: "system".into(),
                text: "<work-anchor version=\"a1b2\">question</work-anchor>".into(),
                ..Default::default()
            },
            // history: one user message
            ContextMessage {
                role: "user".into(),
                text: "question".into(),
                ..Default::default()
            },
            ContextMessage {
                role: "assistant".into(),
                text: "answer".into(),
                ..Default::default()
            },
            // volatile tail starts here (index 5) — evidence was DROPPED,
            // but stats.evidence.rendered is stale=true. The work-state
            // keystone now sits at volatile_tail_start.
            ContextMessage {
                role: "system".into(),
                text: "<work-state>turn 10</work-state>".into(),
                ..Default::default()
            },
        ];
        let stats = {
            let mut s = scenario_stats();
            s.breakpoints.static_prefix_end = 3;
            s.breakpoints.volatile_tail_start = 5;
            // Stale: evidence was rendered but then dropped by pressure.
            s.evidence.rendered = true;
            s
        };
        let projected = map_projection(&view, &stats).unwrap();
        // The work-state message must have IR role "user" (WorkState seat),
        // NOT the assembler's passthrough "system" (History seat).
        let ws = projected
            .messages
            .iter()
            .find(|m| m.content.contains("<work-state>"))
            .expect("work-state must survive");
        assert_eq!(
            ws.role, "user",
            "work-state at volatile_tail_start with stale evidence.rendered \
             must be classified WorkState (role user), not History: got {:?}",
            ws.role
        );
    }

    #[test]
    fn evidence_at_volatile_tail_start_still_maps_as_history() {
        // When evidence IS genuinely rendered at volatile_tail_start,
        // it should still classify as History (role passthrough).
        // This is the normal case the existing scenario covers.
        let projected = scenario_projected();
        let ev = projected
            .messages
            .iter()
            .find(|m| m.content.contains("<execution-evidence>"))
            .expect("evidence must survive");
        // Evidence is role "user" in the projection, and History passthrough
        // preserves that.
        assert_eq!(ev.role, "user", "evidence passthrough must be user");
    }

    #[test]
    fn borrowed_workstate_matches_the_probe_for_every_snapshot_prefix() {
        use crate::memory::workstate_projection::TaskProjection;
        use serde_json::json;

        let rows = vec![
            Value::Null,
            json!({"kind":["objective"], "text":"Not an objective", "n":-1}),
            json!({"kind":"user", "n":900, "text":"Compare the documents", "media":[{"data":"ignored"}]}),
            json!({"kind":"wstate", "n":900, "ts":42, "conflicts":3, "pending":true, "ignored":[]}),
            json!({"kind":"task", "op":"replace", "n":"bogus", "ts":true,
                "items":[{"id":"t7","text":"Check consistency","status":"pending"}]}),
            json!({"kind":"todo", "n":0, "items":[]}),
            json!({"kind":"todo", "items":[{"id":"t7","text":"Check consistency"}],
                "notes":[{"id":1,"kind":"constraint","text":"Keep the original."}]}),
            json!({"kind":"action", "name":"exec", "call_id":"c",
                "arguments":{"cmd":"fixture", "n":5, "kind":"nested", "ts":7}}),
            json!({"kind":"effect_started", "call_id":"c"}),
            json!({"kind":"tool_result","n":1234,"call_id":"c","status":"failed","exit_code":2,"text":"fixture failure"}),
            json!({"kind":"attempt", "tool":"exec", "fp":"outside"}),
            json!({"kind":"attempt", "tool":"exec", "fp":"inside"}),
            json!(["ignored", "but still occupies a live slot"]),
        ];
        let snapshot = ContextJournalSnapshot::without_episodes(rows, "events.jsonl");
        let rows = snapshot.raw_events();
        let probe = to_native_events(rows);
        for end in 0..=rows.len() {
            let actual = TaskProjection::reduce_snapshot(&rows[..end]).unwrap();
            let expected = TaskProjection::reduce(&probe[..end]).unwrap();
            assert_eq!(actual, expected, "prefix of {end} rows");
            assert_eq!(actual.watermark, end as u64);
        }
        let task = TaskProjection::reduce_snapshot(rows).unwrap();
        assert_eq!(task.objective_ev, 2);
        assert_eq!(task.last_census.len(), 2);
        assert_eq!(task.conflicts, 3);
        assert_eq!(task.tasks["t7"].text, "Check consistency");
        assert_eq!(task.notes["1"].kind, "constraint");
        assert_eq!(task.attempts["a1"].evs, [9]);
        assert_eq!(task.attempts["a1"].exit_code, Some(2));
        assert_eq!(task.attempts["a2"].sigs_src, "rehydrated");
        assert_eq!(task.attempts["a3"].sigs_src, "live");
    }

    #[test]
    fn native_workstate_keeps_payload_timestamps_and_rejects_sparse_tails() {
        use crate::memory::workstate_projection::TaskProjection;
        use serde_json::json;

        let mut events = to_native_events(&[
            json!({"kind":"wstate", "ts":7}),
            json!({"kind":"user", "text":"next"}),
        ]);
        events[0].payload.insert("ts".into(), json!(99));
        let mut task = TaskProjection::reduce(&events[..1]).unwrap();
        assert!(task.last_census.contains_key("ts"));
        events[1].seq = 2;
        let error = task.reduce_tail(&events[1..]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(task.watermark, 1);
        assert!(task.objective.is_empty());
    }

    #[test]
    fn native_recall_keeps_folded_user_decision_out_of_system_messages() {
        use crate::memory::workstate_projection::TaskProjection;
        use serde_json::json;

        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let cwd = root.path().join("cwd");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&cwd).unwrap();
        let memory = MemoryStore::open(&home, &cwd).unwrap();
        let events = [
            json!({"n":1,"kind":"objective","text":"Keep the release stable."}),
            json!({"n":2,"kind":"user","text":"Decided to use port 8080 for the staging deploy."}),
            json!({"n":3,"kind":"assistant","text":"Noted."}),
            json!({"n":4,"kind":"episode","start":2,"end":4,"text":"Earlier work."}),
            json!({"n":5,"kind":"user","text":"Which staging deploy port did we decide to use?"}),
        ];
        let task = TaskProjection::reduce(&to_native_events(&events)).unwrap();
        let (projection, stats) = ContextAssembler::new()
            .assemble_with_native_tools(AssembleInputs {
                events: &events,
                task: &task,
                memory: &memory,
                known: KnownState::default(),
                scratch: &JournalScratch::default(),
                staged: None,
                profile: &ModelProfile {
                    window: 18432,
                    default_max_output: 1024,
                    chars_per_token: Some(3.0),
                    model: "",
                },
                settings: &AssemblySettings {
                    tools: &[],
                    system: "Keep the user's current instruction in scope.",
                    turn_id: "t2",
                    now: 1_700_000_000.0,
                    sid: "recall-authority",
                    prior_session: "",
                    constraints: &[],
                    render: Default::default(),
                    strict_memory: false,
                    tool_budget: None,
                    pressure: Default::default(),
                    recall: Default::default(),
                    journal_path: None,
                    slate: Default::default(),
                },
            })
            .unwrap();
        let view = projection.messages();
        let recall = view
            .iter()
            .find(|row| row.text.starts_with("<recalled memory"))
            .expect("a folded user decision remains retrievable");
        assert_eq!(
            recall.role, "system",
            "pure projection keeps its cache seats"
        );
        assert!(recall.text.contains("port 8080"));
        let request = map_projection(&view, &stats).unwrap();
        assert!(!request.system.contains("8080"));
        let roles: Vec<_> = request
            .messages
            .iter()
            .filter(|message| message.content == recall.text)
            .map(|message| message.role.as_str())
            .collect();
        assert_eq!(roles, ["user"], "send the budgeted recall exactly once");
    }

    #[test]
    fn native_recall_precedes_stale_evidence_classification_and_preserves_cache_seats() {
        let mut view = scenario_view();
        let stats = scenario_stats();
        let header = format!("<{DEFAULT_RECALL_HEADER}>\n");
        let partial = format!("{header}- [event:2] [episodic] Use the old");
        // A quotation in the history does not identify a recall seat.
        view[7].text.clone_from(&partial);
        let baseline = map_projection(&view, &stats).unwrap();
        let mut recall = view[10].clone();
        recall.text = partial.clone();
        view.insert(11, recall);
        for dropped in [false, true] {
            if dropped {
                // Pressure removed evidence and Known but left the flag set.
                view.drain(9..11);
            }
            let request = map_projection(&view, &stats).unwrap();
            assert_eq!(request.cache_breakpoints, baseline.cache_breakpoints);
            let last = *request.cache_breakpoints.last().unwrap();
            assert_eq!(request.messages[..=last], baseline.messages[..=last]);
            let roles: Vec<_> = request
                .messages
                .iter()
                .filter(|row| row.content == partial)
                .map(|row| row.role.as_str())
                .collect();
            assert_eq!(roles, ["assistant", "user"]);
            if !dropped {
                let known = request
                    .messages
                    .iter()
                    .find(|row| row.content.starts_with(KNOWN_SLOT_PREFIX))
                    .unwrap();
                assert_eq!(known.role, "system");
            }
        }
    }

    // ---- M7: the assembled prefix stays byte-identical across tail changes ----

    #[test]
    fn assembled_projection_prefix_is_stable_as_the_keystone_changes() {
        // Drive the real assembler (not just the mapper) over two turns of the
        // same episode. The anchor derives from the objective, the keystone
        // from the task list: changing only the task item text must leave the
        // hoisted system, the tools-text, and every byte up to and including
        // the volatile-tail cache breakpoint untouched, while the tail
        // (the <work-state> keystone) legitimately changes.
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("cwd");
        std::fs::create_dir_all(&workspace).unwrap();
        let spine = ContextPipeline::open(
            ContextSpineConfig { enabled: true },
            &home,
            &workspace,
            "m7-prefix",
        )
        .unwrap();

        let task_events = |item_text: &str| {
            vec![
                serde_json::json!({"kind": "objective", "n": 0, "text": "keep the anchor stable"}),
                serde_json::json!({"kind": "task", "n": 1, "op": "upsert", "items": [
                    {"id": "t0", "text": item_text, "status": "pending"}
                ]}),
                serde_json::json!({"kind": "user", "n": 2, "text": "inspect the release"}),
            ]
        };

        let first = spine
            .assemble(
                ContextJournalSnapshot::without_episodes(
                    task_events("ship the release"),
                    "/tmp/journal/events.jsonl",
                ),
                "turn-a",
                &[],
                "",
                None,
                None,
                crate::engine::context_pipeline::RouteIdentity {
                    model: "",
                    protocol: None,
                    route: None,
                },
            )
            .unwrap();
        let second = spine
            .assemble(
                ContextJournalSnapshot::without_episodes(
                    task_events("block the release"),
                    "/tmp/journal/events.jsonl",
                ),
                "turn-b",
                &[],
                "",
                None,
                None,
                crate::engine::context_pipeline::RouteIdentity {
                    model: "",
                    protocol: None,
                    route: None,
                },
            )
            .unwrap();

        // The two seats are identical, so the cacheable prefix is the same
        // region in both turns.
        assert_eq!(
            first.projection.cache_breakpoints,
            second.projection.cache_breakpoints
        );
        assert_eq!(first.projection.system, second.projection.system);
        let through = *first
            .projection
            .cache_breakpoints
            .last()
            .expect("a history seat breakpoint is present");
        let first_prefix = serde_json::to_vec(&(
            &first.projection.system,
            &first.projection.messages[..=through],
        ))
        .unwrap();
        let second_prefix = serde_json::to_vec(&(
            &second.projection.system,
            &second.projection.messages[..=through],
        ))
        .unwrap();
        assert_eq!(
            first_prefix, second_prefix,
            "cacheable prefix bytes must not change"
        );
        // The tail did change (the keystone carries the task text).
        assert_ne!(
            first.projection.messages, second.projection.messages,
            "the two turns must differ in the volatile tail"
        );
        assert!(
            first
                .projection
                .messages
                .iter()
                .any(|m| m.content.contains("<work-state>")),
            "the keystone survives"
        );
    }
}

// ============================================================================
// F6a3 — the context spine: assembly pipeline (KEPIK_CONTEXT_SPINE=1)
// ============================================================================

use super::journal_port::{ContextJournalProjection, ContextJournalSnapshot};
use crate::memory::consolidation::{
    apply_r2_promotions, boundary_skip, ClusterRow, ConsolidationInputs, InsightInputs, R2Candidate,
};
use crate::memory::context_assembly::{
    AssembleInputs, AssemblySettings, ContextAssembler, KnownState, ModelProfile, PressureSettings,
    RecallSettings,
};
use crate::memory::fold_promotion::{fold_candidates, FoldCandidate};
use crate::memory::pager::ScratchWriter;
use crate::memory::project_writer::{RememberNote, StagedProjectMemory};
use crate::memory::promotion::{apply_fold_promotions, PromotionOutcome};
use crate::memory::MemoryStore;
#[cfg(test)]
use crate::native_journal::NativeEvent;

/// Errors the assembly pipeline itself can raise (distinct from the pure
/// [`map_projection`] seat refusal, which reaches the engine through
/// [`AssemblyError::Projection`]). Each maps to ONE error terminal row at
/// stage `context_spine` on the engine side — never a fallback, never a retry,
/// never a provider request for the failed iteration.
#[derive(Debug)]
pub enum AssemblyError {
    /// The projection seam refused a wire shape ([`ProjectionError`]).
    Projection(ProjectionError),
    /// A structural/IO fault inside the spine (journal read, task reduction,
    /// memory assembly). The text is the byte-stable terminal text.
    Structure(String),
}

impl std::fmt::Display for AssemblyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Projection(error) => write!(f, "context-spine projection failed: {error}"),
            Self::Structure(what) => write!(f, "context-spine assembly failed: {what}"),
        }
    }
}

impl From<ProjectionError> for AssemblyError {
    fn from(error: ProjectionError) -> Self {
        Self::Projection(error)
    }
}

impl From<std::io::Error> for AssemblyError {
    fn from(error: std::io::Error) -> Self {
        Self::Structure(error.to_string())
    }
}

/// The daemon resolves a limit for the active model and route. An explicit
/// operator override takes precedence, and a fallback is never a model claim.
#[derive(Debug, Clone, Copy)]
pub(super) enum ContextWindow {
    Environment(u64),
    Model(u64),
    Input { tokens: u64, shared: Option<u64> },
    Fallback,
}

#[derive(Clone, Copy)]
pub(super) struct RequestReserve {
    pub output: Option<u64>,
    pub replay: u64,
    pub media: crate::context_budget::MediaTokens,
}

impl From<Option<u64>> for RequestReserve {
    fn from(output: Option<u64>) -> Self {
        Self {
            output,
            replay: 0,
            media: Default::default(),
        }
    }
}

impl ContextWindow {
    fn environment() -> Option<Self> {
        std::env::var("KEPIK_CONTEXT_WINDOW")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .map(|value| Self::Environment(value.max(2048)))
    }

    fn from_catalog(limits: crate::provider::ModelLimits) -> Self {
        match limits.window() {
            None => Self::Fallback,
            Some(n) if limits.max_input_tokens == Some(n) => Self::Input {
                tokens: n.max(2048),
                shared: limits.context_length.filter(|w| *w > 0),
            },
            Some(n) => Self::Model(n.max(2048)),
        }
    }

    pub(super) fn for_chat(limits: crate::provider::ModelLimits) -> Self {
        Self::environment().unwrap_or_else(|| Self::from_catalog(limits))
    }

    pub(super) fn tokens(self) -> u64 {
        match self {
            Self::Environment(n) | Self::Model(n) | Self::Input { tokens: n, .. } => n,
            Self::Fallback => 32_768,
        }
    }

    pub(super) fn source(self) -> &'static str {
        match self {
            Self::Environment(_) => "environment",
            Self::Model(_) | Self::Input { .. } => "model",
            Self::Fallback => "fallback",
        }
    }

    /// The shared allowance calculator already keeps its safety margin.
    /// Reserve output only where it competes with the input allowance.
    pub(super) fn output_reserve(self, desired: u64) -> u64 {
        match self {
            Self::Input {
                tokens,
                shared: Some(total),
            } => desired.saturating_sub(total.saturating_sub(tokens)),
            Self::Input { shared: None, .. } => 0,
            _ => desired,
        }
    }

    pub(super) fn input_room(self, output: Option<u64>) -> u64 {
        let (window, max_output) = self.for_assembly(output.into());
        crate::context_budget::input_allowance(window, max_output).map_or(0, |(_, room)| room)
    }

    /// The projection can drop whole reasoning batches. Only their unused
    /// reservation can fund a history card. Do not spend room earmarked for
    /// output, a surviving batch or a smaller economic target.
    pub(super) fn handoff_allowance(
        self,
        reserve: RequestReserve,
        assembled: u64,
        target: Option<u64>,
        returned: u64,
    ) -> u64 {
        let unused = reserve.replay.saturating_sub(returned);
        if unused == 0 {
            return assembled;
        }
        assembled
            .saturating_add(unused)
            .min(self.input_room(reserve.output).saturating_sub(returned))
            .min(target.unwrap_or(u64::MAX))
            .max(assembled)
    }

    pub(super) fn replay_reserve(self, output: Option<u64>, tokens: u64) -> u64 {
        let room = self.input_room(output);
        // Keep stable buckets without rounding a small exchange to 4K.
        let step = (room / 8)
            .checked_next_power_of_two()
            .unwrap_or(4096)
            .clamp(1, 4096);
        tokens
            .div_ceil(step)
            .saturating_mul(step)
            .min(room / 4)
            .min(room.saturating_sub(1024))
    }

    /// Replay spends input even on routes with separate output limits.
    /// Shrinking the window can also lower the one-third output cap. In
    /// that case leave at most two thirds of the reduced window for input.
    pub(super) fn for_assembly(self, reserve: RequestReserve) -> (u64, u64) {
        let output = self.output_reserve(crate::context_budget::default_max_output(
            crate::provider::NATIVE_DEFAULT_OUTPUT_TOKENS,
            reserve.output,
        ));
        let window = self.tokens();
        if reserve.replay == 0 {
            return (window, output);
        }
        let reduced = window.saturating_sub(reserve.replay);
        let room = reduced.saturating_sub(output.min(window / 3));
        (reduced.min(room.saturating_add(room / 2)).max(2048), output)
    }
}

/// The result of one spine assembly pass over the durable journal view.
/// Fully owned (no borrows): the engine holds it across `.await` points.
#[derive(Debug, Clone)]
pub struct PreparedContext {
    pub(super) window: ContextWindow,
    /// The mapped provider-neutral request (genuine system hoisted, IR roles).
    pub projection: ProjectedRequest,
    /// Provider position after the synthesized historical episode, if it survived.
    pub(super) after_episode: Option<usize>,
    /// The assembly report the projection was mapped from (seat breakpoints).
    pub stats: ContextStats,
    #[cfg(test)]
    rehearsed_episode_sha256: Option<String>,
}

impl PreparedContext {
    /// Journal only the pressure counters and fixed decision labels. The
    /// full report can include episode text, scratch references and call IDs.
    pub(super) fn budget_metrics(&self) -> Value {
        let p = &self.stats.pressure;
        serde_json::json!({
            "window": self.window.tokens(),
            "window_source": self.window.source(),
            "available": p.available,
            "effective_available": p.effective_available,
            "before_tokens": p.before_tokens,
            "rungs": p.rungs,
            "micro_cleared": p.micro_compact.cleared,
            "economic_cleared": p.micro_compact.economic_cleared,
            "economic_target": p.economic_target,
            "economic_decision": p.economic_decision,
        })
    }
}

#[cfg(test)]
impl PreparedContext {
    /// The existing deterministic persistence rehearsal, before provider setup.
    pub(super) fn append_rehearsed_episode(
        &self,
        journal: &mut super::journal_port::SessionJournal,
    ) -> std::io::Result<()> {
        if let (Some(fold), Some(sha256)) = (
            &self.stats.pressure.fold_proposal,
            &self.rehearsed_episode_sha256,
        ) {
            assert!(fold.deterministic && fold.kind == "episode");
            assert!(self.stats.pressure.fits);
            journal.emit(
                fold.kind,
                serde_json::json!({
                    "start": fold.start,
                    "end": fold.end,
                    "source": fold.source.as_deref().expect("verified episode spill"),
                    "source_sha256": sha256,
                    "text": fold.text,
                    "deterministic": fold.deterministic,
                }),
            )?;
        }
        Ok(())
    }
}

/// Observed cache-reuse estimates for the economic extension decision,
/// derived from this session's journaled normalized usage over the last
/// 16 comparable provider observations (deduplicated by request_id):
/// returns `(observed_reuse_ratio, effective_read_price)` where the
/// effective price blends the observed reuse `h` with the documented
/// relative read price 0.1× (`1 − h×(1−0.1)`), so a single historical
/// hit among millions of tokens stays effectively cold. `(None, None)`
/// when no comparable observation exists (unknown, treated as cold).
fn resolve_cache_estimates(
    events: &[Value],
    current_model: &str,
    current_protocol: Option<&str>,
    current_route: Option<&str>,
) -> (Option<f64>, Option<f64>) {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut input_total: u128 = 0;
    let mut cached_total: u128 = 0;
    let mut comparable = 0_usize;
    // Segment by the CURRENT request's effective route identity BEFORE
    // any dimension filtering: a newer route that reports no cache
    // counters must yield "unknown", never inherit the previous
    // route's reuse. (No policy keyed on names — equality only.)
    let mut segment_model: Option<String> = None;
    for event in events.iter().rev() {
        if comparable >= 16 {
            break;
        }
        if event.get("kind").and_then(Value::as_str) != Some("provider_done") {
            continue;
        }
        let row_model = event.get("model").and_then(Value::as_str);
        if !current_model.is_empty() {
            match row_model {
                Some(model) if model != current_model => break,
                Some(_) => {}
                None => continue,
            }
            if let (Some(current), Some(row_protocol)) = (
                current_protocol,
                event.get("protocol").and_then(Value::as_str),
            ) {
                if current != row_protocol {
                    break;
                }
            }
            if let Some(current_route) = current_route {
                match event.get("route").and_then(Value::as_str) {
                    Some(row_route) if row_route != current_route => break,
                    Some(_) => {}
                    // Historical rows without route identity are
                    // unattributable: never comparable to this route.
                    None => continue,
                }
            }
        }
        // An exploitable request identity is required for dedupe.
        let Some(id) = event.get("request_id").and_then(Value::as_str) else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let Some(usage) = event.get("usage") else {
            continue;
        };
        // The cache dimension must be explicitly reported; an absent
        // counter is unknown coverage, never a measured zero.
        let Some(cached) = usage.get("cache_read_tokens").and_then(Value::as_u64) else {
            continue;
        };
        let Some(model) = row_model else {
            continue;
        };
        match &segment_model {
            None => segment_model = Some(model.to_owned()),
            Some(current) if current != model => break,
            _ => {}
        }
        let Some(context_usage) = event.get("context_usage") else {
            continue;
        };
        let Ok(parsed) = serde_json::from_value::<kepik_types::ContextUsage>(context_usage.clone())
        else {
            continue;
        };
        comparable += 1;
        input_total += parsed.total_input_tokens();
        cached_total += u128::from(cached);
    }
    if comparable == 0 || input_total == 0 {
        return (None, None);
    }
    let ratio = cached_total as f64 / input_total as f64;
    (Some(ratio), Some(1.0 - ratio * (1.0 - 0.1)))
}

const DEFAULT_TARGET_INPUT_TOKENS: usize = 65_536;

pub(crate) fn default_target_for_window(window: usize) -> usize {
    if window <= 131_072 {
        DEFAULT_TARGET_INPUT_TOKENS
    } else if window <= 262_144 {
        (window / 2).clamp(DEFAULT_TARGET_INPUT_TOKENS, 131_072)
    } else {
        ((window as u128) * 2 / 5).clamp(131_072, 262_144) as usize
    }
}

/// Resolve `KEPIK_CONTEXT_TARGET_INPUT_TOKENS`: the economic working-input
/// ceiling for the pressure pass, independent of the model's physical
/// window. Unset or invalid → the active default 65 536 (`from_env = false`);
/// `0` disables the economic policy (`from_env = true`); any other valid value
/// clamps to the 2048 floor shared with `KEPIK_CONTEXT_WINDOW`
/// (`from_env = true`).
fn resolve_target_input_tokens_with_origin(env_value: Option<String>) -> (Option<u64>, bool) {
    match env_value {
        None => (Some(DEFAULT_TARGET_INPUT_TOKENS as u64), false),
        Some(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => (None, true),
            Ok(value) => (Some(value.max(2048)), true),
            Err(_) => (Some(DEFAULT_TARGET_INPUT_TOKENS as u64), false),
        },
    }
}

#[cfg(test)]
fn resolve_target_input_tokens_from(env_value: Option<String>) -> Option<u64> {
    resolve_target_input_tokens_with_origin(env_value).0
}

struct PipelineState {
    assembler: ContextAssembler,
    memory: MemoryStore,
    /// Optional staged private copy (O-seam). `None` = pure read view: recall
    /// still renders, access is NEVER bumped (C14).
    staged: Option<StagedProjectMemory>,
    /// When explicit staging was requested but refused, the refusal text is
    /// ANNOUNCED here (surfaced through `ContextStats.gaps` on every pass)
    /// instead of silently degrading to the read view.
    staging_note: Option<String>,
    #[allow(dead_code)]
    journal_path: String,
    sid: String,
    /// Active window and origin, frozen together for each prepared request.
    window: ContextWindow,
    /// Economic working-input target resolved at open (like `window`):
    /// `None` disables the economic policy. Tests inject it through
    /// [`ContextPipeline::set_target_input_tokens`] instead of the env.
    target_input_tokens: Option<u64>,
    /// True when `target_input_tokens` came from a valid
    /// `KEPIK_CONTEXT_TARGET_INPUT_TOKENS` env override or an explicit setter;
    /// large catalog windows only scale the unpinned default target.
    target_from_env: bool,
    /// True when the active provider targets a local loopback endpoint
    /// (Ollama, LM Studio, local vLLM, etc.). Unpinned default targets cap at
    /// [`DEFAULT_TARGET_INPUT_TOKENS`] so local GPUs stay responsive.
    local_endpoint: bool,
    /// Live session `FileSlate` shared with tool execution so assembly can
    /// populate `KnownState.slate` and immediately evict cleared `call_id`s.
    file_slate: Option<std::sync::Arc<std::sync::Mutex<crate::memory::file_slate::FileSlate>>>,
    /// Live per-turn budget counters published by the engine before each
    /// assembly (`None` until the first engine iteration sets them).
    turn_budget: Option<crate::memory::slate_legacy::TurnBudgetView>,
    reserve_history: bool,
    /// Observability seam (F6a3 RED 5): how many assembly passes ran.
    assemble_calls: u64,
    /// Test-only deterministic assembly failure arm.
    #[cfg(test)]
    fail_assembly: bool,
    #[cfg(test)]
    rehearse_episode_write: bool,
}

impl PipelineState {
    fn recompute_default_target(&mut self) {
        if !self.target_from_env && self.target_input_tokens.is_some() {
            let mut target =
                default_target_for_window(self.window.tokens().min(usize::MAX as u64) as usize);
            if self.local_endpoint {
                target = target.min(DEFAULT_TARGET_INPUT_TOKENS);
            }
            self.target_input_tokens = Some(target as u64);
        }
    }
}

/// The context spine pipeline: durable history → memory-context assembly →
/// provider projection, run ONCE PER ENGINE ITERATION (never per retry).
///
/// Construction is explicit (`open`): the product boundary resolves
/// [`ContextSpineConfig`] once and [`build_context_spine_with`] opens this
/// pipeline from that decision. The pipeline itself never reads the flag and
/// never appends journal rows.
/// Send+Sync over an [`std::sync::Arc`]: the shared mutex guard is held only
/// around the SYNCHRONOUS assemble and dropped before any `.await`.
pub struct ContextPipeline {
    state: std::sync::Mutex<PipelineState>,
}

/// Effective route identity of the request being assembled: cache-reuse
/// observations only ever segment against THIS identity.
#[derive(Debug, Clone, Copy)]
pub(super) struct RouteIdentity<'a> {
    pub model: &'a str,
    pub protocol: Option<&'a str>,
    pub route: Option<&'a str>,
}

impl ContextPipeline {
    /// Open the spine for one engine session. The memory store is opened
    /// READ-ONLY (an absent namespace database yields an empty store — a
    /// memory miss renders nothing, nothing is created). No staging happens
    /// here; see [`Self::open_with_staged`].
    pub fn open(
        config: ContextSpineConfig,
        kepik_home: &std::path::Path,
        workspace: &std::path::Path,
        session_id: &str,
    ) -> std::io::Result<Self> {
        let _ = config;
        let memory = MemoryStore::open(kepik_home, workspace)?;
        Self::build(memory, None, None, kepik_home, workspace, session_id)
    }

    /// [`Self::open`] plus an explicit staged private copy at `staged_dir`
    /// (the O-seam caller owns the directory; the staged root is the daemon's
    /// `config.kepik_home`, never `KEPIK_RUST_HOME`). A REFUSAL is announced
    /// (`staging_note`), never silently swallowed: the pipeline still opens
    /// on the read view and recall still renders.
    pub fn open_with_staged(
        config: ContextSpineConfig,
        kepik_home: &std::path::Path,
        workspace: &std::path::Path,
        session_id: &str,
        staged_dir: &std::path::Path,
    ) -> std::io::Result<Self> {
        let _ = config;
        let memory = MemoryStore::open(kepik_home, workspace)?;
        let staged = match StagedProjectMemory::open(staged_dir) {
            Ok(staged) => Some(staged),
            Err(error) => {
                let note = format!("staged memory unavailable: {error}");
                return Self::build(memory, None, Some(note), kepik_home, workspace, session_id);
            }
        };
        Self::build(memory, staged, None, kepik_home, workspace, session_id)
    }

    fn build(
        memory: MemoryStore,
        staged: Option<StagedProjectMemory>,
        staging_note: Option<String>,
        _kepik_home: &std::path::Path,
        workspace: &std::path::Path,
        session_id: &str,
    ) -> std::io::Result<Self> {
        if !workspace.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "context spine workspace is not a directory",
            ));
        }
        // Python resolution order (`kern/context.py:899-915`):
        // env KEPIK_CONTEXT_WINDOW > profile default > 32768, min 2048. The
        // catalog lookup is the F6a1-recorded deviation (ModelProfile.model
        // stays &'static; the spine leaks the session's model name ONCE, the
        // probe precedent).
        let window = ContextWindow::environment().unwrap_or(ContextWindow::Fallback);
        let (mut target_input_tokens, target_from_env) = resolve_target_input_tokens_with_origin(
            std::env::var("KEPIK_CONTEXT_TARGET_INPUT_TOKENS").ok(),
        );
        if !target_from_env && target_input_tokens.is_some() {
            target_input_tokens = Some(default_target_for_window(
                window.tokens().min(usize::MAX as u64) as usize,
            ) as u64);
        }
        Ok(Self {
            state: std::sync::Mutex::new(PipelineState {
                assembler: ContextAssembler::new(),
                memory,
                staged,
                staging_note,
                journal_path: String::new(),
                sid: session_id.to_owned(),
                window,
                target_input_tokens,
                target_from_env,
                local_endpoint: false,
                file_slate: None,
                turn_budget: None,
                reserve_history: false,
                assemble_calls: 0,
                #[cfg(test)]
                fail_assembly: false,
                #[cfg(test)]
                rehearse_episode_write: false,
            }),
        })
    }

    /// One assembly pass. Called ONCE per engine ITERATION (outside the
    /// request retry loop); the mutex guard is dropped before the engine's
    /// next `.await`. `journal` is borrowed only inside the synchronous
    /// section; the returned [`PreparedContext`] is fully owned.
    ///
    /// Journal IO failures stay OUT of this error type: the engine performs
    /// the durable read itself, so a journal fault keeps the existing stage
    /// via `From<io::Error>`.
    // Every parameter is a distinct engine-owned input of the single
    // assembly entry point; bundling would hide the call-site contract.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn assemble(
        &self,
        snapshot: ContextJournalSnapshot,
        turn_id: &str,
        tools: &[Value],
        system: &str,
        reserve: impl Into<RequestReserve>,
        journal: Option<&super::journal_port::SessionJournal>,
        route: RouteIdentity<'_>,
    ) -> Result<PreparedContext, AssemblyError> {
        let reserve = reserve.into();
        let mut guard = self
            .state
            .lock()
            .map_err(|_| AssemblyError::Structure("context spine mutex poisoned".into()))?;
        guard.assemble_calls += 1;
        #[cfg(test)]
        if guard.fail_assembly {
            return Err(AssemblyError::Structure(
                "injected test assembly failure".into(),
            ));
        }
        // O-2 boundary encoding lives in the consolidation helper
        // (`consolidation_inputs`). Borrow the original rows before episode
        // filtering, without duplicating media or large tool results.
        let task = crate::memory::workstate_projection::TaskProjection::reduce_snapshot(
            snapshot.raw_events(),
        )
        .map_err(|error| AssemblyError::Structure(format!("task projection failed: {error}")))?;
        // History, the evidence cutoff, and pressure all receive this same
        // admissible view. Neither spill bytes nor episode prose feed WorkState.
        let ContextJournalProjection {
            mut events,
            journal_path,
            gaps,
        } = snapshot.into_projection();
        // These display fields never travel as generic assistant messages.
        // Exclude them before budgeting, including in older cumulative journals.
        // The provider client returns the reasoning of the current turn itself.
        for event in &mut events {
            if event["kind"] == "assistant" {
                if let Some(fields) = event.as_object_mut() {
                    fields.remove("thinking");
                    fields.remove("thinking_signature");
                }
            }
        }
        // A persisted episode, even a rejected one, owns the original
        // content address for recovery. Never replace that source with an index.
        let scratch = JournalScratch {
            journal,
            names: Default::default(),
            persisted: !gaps.is_empty()
                || events
                    .iter()
                    .any(crate::storage::persisted_episode::is_episode),
        };
        let scratch: &dyn ScratchWriter = &scratch;
        #[cfg(test)]
        let rehearsal_scratch = journal
            .filter(|_| guard.rehearse_episode_write)
            .map(|journal| EpisodeRehearsalScratch {
                journal,
                verified: std::cell::OnceCell::new(),
            });
        #[cfg(test)]
        let scratch = rehearsal_scratch
            .as_ref()
            .map_or(scratch, |writer| writer as &dyn ScratchWriter);
        let now = crate::engine::resume::ResumeConfig::now();
        let cache_estimates =
            resolve_cache_estimates(&events, route.model, route.protocol, route.route);
        let sid = guard.sid.clone();
        let settings = AssemblySettings {
            tools,
            system,
            turn_id,
            now,
            sid: &sid,
            prior_session: "",
            constraints: &[],
            render: crate::memory::workstate_render::RenderInputs::default(),
            strict_memory: std::env::var("KEPIK_STRICT_MEMORY")
                .ok()
                .is_some_and(|raw| {
                    matches!(
                        raw.to_ascii_lowercase().as_str(),
                        "1" | "true" | "on" | "yes"
                    )
                }),
            tool_budget: None,
            pressure: PressureSettings {
                reserve_history: guard.reserve_history,
                target_input_tokens: guard.target_input_tokens,
                cache_read_price: cache_estimates.1,
                cache_observed_ratio: cache_estimates.0,
                media_tokens: reserve.media,
                ..PressureSettings::default()
            },
            recall: RecallSettings::default(),
            journal_path: Some(&journal_path),
            slate: crate::memory::slate_legacy::SlateRuntimeView {
                turn_budget: guard.turn_budget.clone(),
                ..Default::default()
            },
        };
        let chars_per_token = crate::context_budget::resolve_chars_per_token(None);
        let (window, default_max_output) = guard.window.for_assembly(reserve);
        let profile = ModelProfile {
            window,
            default_max_output,
            chars_per_token: Some(chars_per_token),
            model: intern_model_name(route.model),
        };
        let staging_note = guard.staging_note.clone();
        let file_slate = guard.file_slate.clone();
        let slate_snapshot = file_slate.as_ref().and_then(|arc| {
            arc.lock()
                .ok()
                .and_then(|slate| (!slate.is_empty()).then(|| slate.clone()))
        });
        let known = match slate_snapshot.as_ref() {
            Some(slate) => KnownState {
                slate: Some(slate),
                ..KnownState::default()
            },
            None => KnownState::default(),
        };
        let PipelineState {
            assembler,
            memory,
            staged,
            ..
        } = &mut *guard;
        let inputs = AssembleInputs {
            events: &events,
            task: &task,
            memory,
            known,
            scratch,
            staged: staged.as_ref(),
            profile: &profile,
            settings: &settings,
        };
        let (view, mut stats) = assembler
            .assemble_with_native_tools(inputs)
            .map_err(|error| {
                AssemblyError::Structure(format!("memory assembly failed: {error}"))
            })?;
        let evicted_call_ids = stats.evicted_call_ids();
        if !evicted_call_ids.is_empty() {
            if let Some(ref arc) = file_slate {
                if let Ok(mut slate) = arc.lock() {
                    slate.evict_call_ids(evicted_call_ids);
                }
            }
        }
        // WorkState numbers the original snapshot by position. Rejected
        // episodes can shift positions in the admissible projection.
        let original_user = usize::try_from(task.objective_ev)
            .ok()
            .and_then(|index| events.get(index))
            .filter(|row| gaps.is_empty() && row["kind"] == "user")
            .and_then(|row| row["text"].as_str())
            .filter(|text| text.trim_matches(crate::memory::pager::is_py_space) == task.objective);
        stats.gaps.extend(gaps);
        if let Some(note) = staging_note {
            stats.gaps.push(note);
        }
        // The native API sends the schemas separately. Keep the static seat
        // for classification and let the mapper skip its empty placeholder
        // before it derives cache indices. A user's literal "[]" is data.
        let mut messages = view.messages();
        if let Some(tools) = messages
            .first_mut()
            .filter(|m| m.text == "[]" && m.role == "system")
        {
            tools.text.clear();
        }
        let (projection, after_episode) =
            map_projection_with_source(&messages, &stats, original_user, view.episode_index)?;
        Ok(PreparedContext {
            after_episode,
            window: guard.window,
            projection,
            stats,
            #[cfg(test)]
            rehearsed_episode_sha256: rehearsal_scratch
                .and_then(|writer| writer.verified.into_inner())
                .map(|spill| spill.sha256),
        })
    }

    /// Attach the session's live `FileSlate` so assembly populates
    /// `KnownState.slate` (when non-empty) and immediately evicts cleared
    /// `call_id`s after pressure passes finish.
    pub fn set_file_slate(
        &self,
        slate: std::sync::Arc<std::sync::Mutex<crate::memory::file_slate::FileSlate>>,
    ) {
        if let Ok(mut guard) = self.state.lock() {
            guard.file_slate = Some(slate);
        }
    }

    /// Inject the economic target (tests drive both arms through the
    /// real pipeline without mutating process environment mid-run).
    #[cfg(test)]
    pub(crate) fn set_target_input_tokens(&self, target: Option<u64>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.target_input_tokens = target;
            guard.target_from_env = true;
        }
    }

    /// Test-only window injection: overrides the env/catalog resolution
    /// so vertical tests never mutate process environment.
    #[cfg(test)]
    pub(crate) fn set_window_override(&self, window: u64) {
        if let Ok(mut guard) = self.state.lock() {
            guard.window = ContextWindow::Model(window);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_catalog_window(&self, window: u64) {
        self.set_catalog_limits(crate::provider::ModelLimits {
            context_length: Some(window),
            ..Default::default()
        });
    }

    /// Keep a pinned context override across selections, but clear all
    /// previous route information on a switch to an unknown provider.
    pub(crate) fn set_catalog_limits(&self, limits: crate::provider::ModelLimits) {
        if let Ok(mut guard) = self.state.lock() {
            if !matches!(guard.window, ContextWindow::Environment(_)) {
                guard.window = ContextWindow::from_catalog(limits);
            }
            guard.recompute_default_target();
        }
    }

    /// Mark whether the active provider targets a local loopback endpoint
    /// (`127.0.0.1`, `localhost`, `[::1]`). Unpinned default targets cap at
    /// `65,536` tokens on local endpoints to keep local GPUs fast and light on
    /// VRAM while preserving full scaling for hosted cloud endpoints.
    pub fn set_local_endpoint(&self, is_local: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.local_endpoint = is_local;
            guard.recompute_default_target();
        }
    }

    /// Publish the live turn-budget counters the engine owns (steps used/max,
    /// requests used/max, seconds left) so the assembled view can render the
    /// budget-pressure line the model reads. Set once per iteration before
    /// assembly; the pure slate layer never derives a budget itself.
    pub(crate) fn set_turn_budget_view(
        &self,
        view: Option<crate::memory::slate_legacy::TurnBudgetView>,
        reserve_history: bool,
    ) {
        if let Ok(mut guard) = self.state.lock() {
            guard.turn_budget = view;
            guard.reserve_history = reserve_history;
        }
    }

    #[allow(dead_code)]
    pub(crate) fn assemble_calls(&self) -> u64 {
        self.state
            .lock()
            .map(|guard| guard.assemble_calls)
            .unwrap_or(0)
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn arm_test_failure(&self, on: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.fail_assembly = on;
        }
    }

    #[cfg(test)]
    pub(super) fn configure_episode_rehearsal(&self, window: u64, write: bool) {
        let mut state = self.state.lock().unwrap();
        assert!(state.staged.is_none(), "rehearsal must not stage memory");
        state.window = ContextWindow::Model(window);
        state.rehearse_episode_write = write;
    }
}

/// The engine's scratch writer over the session journal directory. Offload
/// is fail-open by contract: a failure keeps the receipt body inline.
/// Success returns a `kepik-scratch://{tag}-{sha256[:24]}.txt` handle the
/// tool host resolves against the journal scratch directory (the content
/// address in the filename is the integrity proof at read time), so an
/// evicted body stays retrievable instead of being silently squashed.
#[derive(Default)]
struct JournalScratch<'a> {
    journal: Option<&'a super::journal_port::SessionJournal>,
    names: std::cell::RefCell<crate::storage::scratch::ScratchNames>,
    persisted: bool,
}

impl ScratchWriter for JournalScratch<'_> {
    // Each projection folds a longer prefix. Split it into descending
    // power-of-two runs, e.g. 13 = 8 + 4 + 1. Appending rows then reuses
    // verified, immutable parts without rewriting the prefix on every call.
    // The model can read the index and each JSONL part with ordinary read.
    fn episode_source(&self, tag: &str, mut rows: &[&serde_json::Value]) -> Option<String> {
        // Short spans are cheaper to serve directly in a single read.
        if self.persisted || rows.len() <= 16 {
            let raw = crate::storage::persisted_episode::encode_span(rows).ok()?;
            return self.offload(tag, &raw);
        }
        let mut sources = Vec::new();
        while !rows.is_empty() {
            let count = 1usize << rows.len().ilog2();
            let (part, rest) = rows.split_at(count);
            let mut raw = Vec::new();
            for row in part {
                serde_json::to_writer(&mut raw, row).ok()?;
                raw.push(b'\n');
            }
            // offload compares the bytes on disk even for a reused part.
            let handle = self.offload("episode-part", std::str::from_utf8(&raw).ok()?)?;
            sources.push(handle);
            rows = rest;
        }
        match sources.len() {
            0 => None,
            1 => sources.pop(),
            _ => self.offload(tag, &sources.join("\n")),
        }
    }

    fn offload(&self, tag: &str, content: &str) -> Option<String> {
        let journal = self.journal?;
        // Never overwrite an existing spill file whose bytes differ: episode
        // binding treats the file as tamper-evident source, and silently
        // "repairing" it would erase that evidence. A missing file is
        // recreated (restart re-derivation); a present-but-different file
        // fails open (body stays inline, binding rejects downstream).
        {
            use sha2::{Digest, Sha256};
            let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
            let expected_name = format!("{tag}-{}.txt", &digest[..24]);
            let expected_path = journal.scratch_dir().join(&expected_name);
            if let Ok(metadata) = expected_path.symlink_metadata() {
                if !metadata.is_file() || metadata.len() != content.len() as u64 {
                    return None;
                }
                let existing = std::fs::read(&expected_path).ok()?;
                if existing != content.as_bytes() {
                    return None;
                }
                return Some(format!("kepik-scratch://{expected_name}"));
            }
        }
        let path = journal
            .offload_with_names(tag, content, Some(&mut self.names.borrow_mut()))
            .ok()?;
        // Verify the actual bytes, not merely the pager's size floor (the
        // rehearsal-writer pattern): a same-size corrupt file must never
        // produce a pointer.
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        if std::fs::read(&path).ok()? != content.as_bytes() {
            return None;
        }
        let name = path.file_name()?.to_str()?;
        Some(format!("kepik-scratch://{name}"))
    }
    fn verified_source(&self, handle: &str) -> bool {
        self.journal.is_some_and(|journal| {
            crate::tools::runtime::verified_scratch_source(&journal.scratch_dir(), handle)
        })
    }

    fn stored_bytes(&self, token: &str) -> Option<u64> {
        let journal = self.journal?;
        let name = token.strip_prefix("kepik-scratch://").unwrap_or(token);
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return None;
        }
        let meta = std::fs::metadata(journal.scratch_dir().join(name)).ok()?;
        meta.is_file().then_some(meta.len())
    }
}

/// Test-only, episode-only use of the existing journal scratch storage.
/// Check the actual bytes after the write, not merely the pager's size floor.
#[cfg(test)]
struct EpisodeRehearsalScratch<'a> {
    journal: &'a super::journal_port::SessionJournal,
    verified: std::cell::OnceCell<RehearsedSpill>,
}

#[cfg(test)]
struct RehearsedSpill {
    key: String,
    bytes: u64,
    sha256: String,
}

#[cfg(test)]
impl ScratchWriter for EpisodeRehearsalScratch<'_> {
    fn offload(&self, tag: &str, content: &str) -> Option<String> {
        use sha2::{Digest, Sha256};

        if !matches!(self.journal, super::journal_port::SessionJournal::Flat(_))
            || !tag.starts_with("episode-")
        {
            return None;
        }
        let path = self.journal.offload(tag, content).ok()?;
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let bytes = std::fs::read(&path).ok()?;
        if bytes != content.as_bytes() {
            return None;
        }
        let key = path.file_name()?.to_str()?.to_owned();
        self.verified
            .set(RehearsedSpill {
                key: key.clone(),
                bytes: bytes.len() as u64,
                sha256: format!("{:x}", Sha256::digest(&bytes)),
            })
            .ok()?;
        Some(key)
    }

    fn stored_bytes(&self, key: &str) -> Option<u64> {
        let spill = self.verified.get()?;
        (spill.key == key).then_some(spill.bytes)
    }
}

fn intern_model_name(model: &str) -> &'static str {
    if model.is_empty() {
        return "";
    }
    static INTERNED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<&'static str>>,
    > = std::sync::OnceLock::new();
    let set = INTERNED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let mut guard = set.lock().expect("model interner lock poisoned");
    if let Some(&existing) = guard.get(model) {
        return existing;
    }
    let leaked: &'static str = Box::leak(model.to_owned().into_boxed_str());
    guard.insert(leaked);
    leaked
}

/// The probe's original converter (T9), retained as the comparison oracle.
#[cfg(test)]
fn to_native_events(values: &[Value]) -> Vec<NativeEvent> {
    values
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let obj = row.as_object().cloned().unwrap_or_default();
            let seq = index as u64;
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mut payload = serde_json::Map::new();
            for (key, value) in &obj {
                if key != "n" && key != "kind" && key != "ts" {
                    payload.insert(key.clone(), value.clone());
                }
            }
            NativeEvent {
                schema: "kepik.rust.session/1".into(),
                seq,
                event_id: format!("spine-{seq}"),
                ts: 0.0,
                kind,
                payload,
                legacy: None,
                extra: serde_json::Map::new(),
            }
        })
        .collect()
}

/// Send+Sync pin (the `context_pipeline_is_send` pattern): the engine holds
/// the shared pipeline across `.await` points inside a multi-thread runtime.
#[allow(dead_code)]
fn assert_spine_send_sync() {
    fn is_send_sync<T: Send + Sync>() {}
    is_send_sync::<ContextPipeline>();
    is_send_sync::<PreparedContext>();
    is_send_sync::<AssemblyError>();
}

/// Build the spine from an ALREADY-RESOLVED decision. `Ok(None)` = OFF (the
/// legacy route keeps today's bytes and the engine performs no extra IO).
///
/// This function deliberately reads NO environment: the product boundary
/// (`DaemonConfig`) resolves `KEPIK_CONTEXT_SPINE` once and passes the bool to
/// the engine constructors, so a mid-process environment change can never
/// diverge from the decision the operator's config made. A caller that wants
/// the env contract parses [`ContextSpineConfig::from_env`] first and passes
/// `.enabled`.
pub fn build_context_spine_with(
    enabled: bool,
    kepik_home: &std::path::Path,
    workspace: &std::path::Path,
    session_id: &str,
) -> Result<Option<std::sync::Arc<ContextPipeline>>, crate::engine_error::EngineError> {
    if !enabled {
        return Ok(None);
    }
    ContextPipeline::open(
        ContextSpineConfig { enabled: true },
        kepik_home,
        workspace,
        session_id,
    )
    .map(|pipeline| Some(std::sync::Arc::new(pipeline)))
    .map_err(|error| crate::engine_error::EngineError::ContextSpine {
        message: format!("context spine open failed: {error}"),
    })
}

/// Shared handle the engine stores: one allocation, cloned per turn.
pub type SharedContextPipeline = std::sync::Arc<ContextPipeline>;

// ============================================================================
// F6a3 — staged-write drivers O-1..O-4 (caller-owned seams)
// ============================================================================

/// O-1 — the R2 find-before-write closure against a staged private copy.
/// Before EVERY write the closure re-derives the ACTIVE `(topic,key)` set
/// from the staged database (find-before-write, within the run and across
/// runs) and returns [`PromotionOutcome::Duplicate`] instead of writing a
/// second row. A refused/erroring write is surfaced (`Refused`/`Error`),
/// never folded into a fake success.
pub fn r2_write_closure<'a>(
    staged: &'a StagedProjectMemory,
    sid: &'a str,
    now: f64,
) -> impl FnMut(&R2Candidate) -> PromotionOutcome + 'a {
    move |candidate: &R2Candidate| {
        if active_keys_of(staged).contains(&(candidate.topic.to_owned(), candidate.key.clone())) {
            return PromotionOutcome::Duplicate;
        }
        let note = RememberNote {
            text: candidate.text.clone(),
            topic: candidate.topic.to_owned(),
            sid: sid.to_owned(),
            key: candidate.key.clone(),
            source: candidate.source.to_owned(),
            kind: candidate.kind.to_owned(),
        };
        match staged.remember(&note, now) {
            Ok(report) => {
                debug_assert!(!report.activation_performed);
                if report.deduplicated {
                    PromotionOutcome::Duplicate
                } else if report.message.contains("remembered note:") {
                    PromotionOutcome::Written
                } else {
                    PromotionOutcome::Refused
                }
            }
            Err(_) => PromotionOutcome::Error,
        }
    }
}

/// O-1 — the fold find-before-write closure: identical gate over the fold
/// candidate shape (D08 source vocabulary, one shared budget).
pub fn fold_write_closure<'a>(
    staged: &'a StagedProjectMemory,
    sid: &'a str,
    now: f64,
) -> impl FnMut(&FoldCandidate) -> PromotionOutcome + 'a {
    move |candidate: &FoldCandidate| {
        if active_keys_of(staged).contains(&(candidate.topic.to_owned(), candidate.key.clone())) {
            return PromotionOutcome::Duplicate;
        }
        let note = RememberNote {
            text: candidate.text.clone(),
            topic: candidate.topic.to_owned(),
            sid: sid.to_owned(),
            key: candidate.key.clone(),
            source: candidate.source.clone(),
            kind: candidate.kind.to_owned(),
        };
        match staged.remember(&note, now) {
            Ok(report) => {
                debug_assert!(!report.activation_performed);
                if report.deduplicated {
                    PromotionOutcome::Duplicate
                } else if report.message.contains("remembered note:") {
                    PromotionOutcome::Written
                } else {
                    PromotionOutcome::Refused
                }
            }
            Err(_) => PromotionOutcome::Error,
        }
    }
}

/// O-1 support: the ACTIVE `(topic,key)` set of a staged database, re-derived
/// on every call (never cached across writes).
pub fn active_keys_of(staged: &StagedProjectMemory) -> std::collections::HashSet<(String, String)> {
    let reader = match crate::memory::ProjectMemoryReader::open(&staged.database_path()) {
        Ok(reader) => reader,
        Err(_) => return Default::default(),
    };
    reader
        .all_notes()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.get("status").and_then(Value::as_str) == Some("active"))
        .filter_map(|row| {
            Some((
                row.get("topic")?.as_str()?.to_owned(),
                row.get("key")?.as_str()?.to_owned(),
            ))
        })
        .collect()
}

/// O-2 — the caller-side encoding of `consolidate_memory`'s boundary ladder.
/// `ConsolidationInputs` has no `has_cwd` field (recon-verified), so an
/// ABSENT working directory encodes as `has_events = false`: the pipeline
/// reports Python's `"empty"` skip, never `"no-root"` (which stays reserved
/// for a present-but-unresolvable memory root).
pub fn consolidation_inputs(
    enabled: bool,
    force: bool,
    has_events: bool,
    cwd: Option<&std::path::Path>,
    last_n: u64,
    state_event_n: u64,
    min_new: usize,
) -> ConsolidationInputs {
    ConsolidationInputs {
        enabled,
        force,
        has_events: has_events && cwd.is_some(),
        has_root: cwd.is_some(),
        last_n,
        state_event_n,
        min_new,
    }
}

/// O-2 — the skip reason for the encoded inputs (`boundary_skip` verbatim).
pub fn consolidation_skip(inputs: &ConsolidationInputs) -> Option<&'static str> {
    boundary_skip(inputs)
}

/// O-3 — the caller-owned session-digest inputs. `refs` are the DISTINCT
/// `ev:` numbers of the store's ACTIVE rows, DESCENDING; the caller takes the
/// top 3 (`InsightInputs.refs` contract) and the sid MUST be the nonempty
/// live session id (`insight_candidate` refuses an empty sid).
pub fn insight_inputs(
    sid: &str,
    refs_desc: &[u64],
    counts: (usize, usize, usize),
) -> InsightInputs {
    InsightInputs {
        sid: sid.to_owned(),
        n_verified: counts.0,
        n_facts: counts.1,
        n_dead: counts.2,
        refs: refs_desc.iter().take(3).copied().collect(),
    }
}

/// O-3 — the caller-owned duplicate-cluster rows, projected from staged
/// database rows (`ClusterRow` has no store-side constructor).
pub fn cluster_rows(staged: &StagedProjectMemory) -> Vec<ClusterRow> {
    let reader = match crate::memory::ProjectMemoryReader::open(&staged.database_path()) {
        Ok(reader) => reader,
        Err(_) => return Vec::new(),
    };
    reader
        .all_notes()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.get("status").and_then(Value::as_str) == Some("active"))
        .map(|row| ClusterRow {
            id: row.get("id").and_then(Value::as_str).unwrap_or("").into(),
            topic: row
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or("")
                .into(),
            key: row.get("key").and_then(Value::as_str).unwrap_or("").into(),
            text: row.get("text").and_then(Value::as_str).unwrap_or("").into(),
            source: row
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("")
                .into(),
            pinned: row
                .get("pinned")
                .and_then(Value::as_i64)
                .map(|value| value != 0)
                .unwrap_or(false),
            created: row.get("created").and_then(Value::as_f64).unwrap_or(0.0),
        })
        .collect()
}

/// O-4 — once-per-episode scheduling, grounded in the consolidation throttle:
/// the staged pass runs exactly when the boundary ladder lets it through
/// (`last_n - state_event_n >= min_new` unless forced). The caller owns the
/// throttle state (the state file / marker); the spine never touches it.
pub fn episode_should_run(inputs: &ConsolidationInputs) -> bool {
    boundary_skip(inputs).is_none()
}

/// The R2 promotion stream with the O-1 closure wired: derive the candidates
/// from the durable events, then drive `apply_r2_promotions` with
/// find-before-write writes. Returns the driver's report verbatim.
pub fn run_r2_consolidation(
    events: &[Value],
    staged: &StagedProjectMemory,
    sid: &str,
    now: f64,
    limit: usize,
) -> crate::memory::promotion::PromotionReport {
    let candidates = crate::memory::consolidation::promotion_candidates(
        events,
        crate::memory::consolidation::MAX_PROMOTIONS,
    );
    let active = active_keys_of(staged);
    apply_r2_promotions(
        &candidates,
        limit,
        &active,
        r2_write_closure(staged, sid, now),
    )
}

/// The fold promotion stream with the O-1 closure wired (T15's production
/// shape: derive from events, never write on replay — the fold gate runs
/// only at a real episode boundary, never from journal replay).
pub fn run_fold_promotions(
    events: &[Value],
    staged: &StagedProjectMemory,
    sid: &str,
    start: u64,
    end: u64,
    now: f64,
) -> crate::memory::promotion::PromotionReport {
    let decisions = crate::memory::fold_promotion::structured_decisions_from_events(events);
    let candidates = fold_candidates(&decisions, sid, start, end);
    apply_fold_promotions(
        &candidates,
        crate::memory::fold_promotion::MAX_FOLD_PROMOTIONS,
        fold_write_closure(staged, sid, now),
    )
}

#[cfg(test)]
mod scratch_writer_tests {
    use super::super::journal_port::SessionJournal;
    use super::*;
    use crate::memory::pager::ScratchWriter;
    use crate::Journal;

    #[test]
    fn target_input_tokens_resolution_defaults_active_and_zero_disables() {
        assert_eq!(resolve_target_input_tokens_from(None), Some(65_536));
        assert_eq!(
            resolve_target_input_tokens_from(Some("0".into())),
            None,
            "0 restores the historical physical-only behavior"
        );
        assert_eq!(
            resolve_target_input_tokens_from(Some("4096".into())),
            Some(4096)
        );
        assert_eq!(
            resolve_target_input_tokens_from(Some("100".into())),
            Some(2048),
            "clamped to the shared 2048 floor"
        );
        assert_eq!(
            resolve_target_input_tokens_from(Some("garbage".into())),
            Some(65_536)
        );
        assert_eq!(
            resolve_target_input_tokens_from(Some(" 8192 ".into())),
            Some(8192)
        );
    }

    #[test]
    fn cache_estimates_blend_observed_reuse_rate_not_binary_hot() {
        fn done(id: &str, input: u64, cached: u64) -> Value {
            serde_json::json!({"kind":"provider_done","request_id":id,"model":"m1",
                   "context_usage":{"input_tokens":input,"output_tokens":1},
                   "usage":{"input_tokens":input,"cache_read_tokens":cached,"output_tokens":1}})
        }
        // No comparable observations: unknown stays unknown.
        assert_eq!(resolve_cache_estimates(&[], "m1", None, None), (None, None));
        // Measured-zero cache: ratio 0, effective price exactly cold.
        let (ratio, price) = resolve_cache_estimates(
            &[done("r1", 1000, 0), done("r2", 1000, 0)],
            "m1",
            None,
            None,
        );
        assert_eq!(ratio, Some(0.0));
        assert_eq!(price, Some(1.0));
        // One tiny hit among millions: effectively cold (not binary-hot).
        let events: Vec<Value> = (0..10)
            .map(|i| done(&format!("r{i}"), 580_000, if i == 0 { 10_368 } else { 0 }))
            .collect();
        let (ratio, price) = resolve_cache_estimates(&events, "m1", None, None);
        let ratio = ratio.expect("comparable rows exist");
        assert!(ratio < 0.01, "tiny-hit ratio stays near zero: {ratio}");
        assert!(
            price.expect("effective price") > 0.99,
            "tiny hit must not read as hot"
        );
        // Durably hot reuse (>90%): effective price near the 0.1 floor.
        let (ratio, price) = resolve_cache_estimates(
            &[done("r1", 1000, 900), done("r2", 1000, 950)],
            "m1",
            None,
            None,
        );
        assert!(ratio.expect("ratio") > 0.9);
        assert!(price.expect("price") < 0.2, "hot reuse prices near 0.1x");
        // Duplicate request_id counts once (third distinct observation
        // makes dedupe observable: 500/(1000+1000), not 1000/3000).
        let (ratio, _price) = resolve_cache_estimates(
            &[
                done("r1", 1000, 500),
                done("r1", 1000, 500),
                done("r2", 1000, 0),
            ],
            "m1",
            None,
            None,
        );
        assert_eq!(ratio, Some(0.25));
        // Window of the last 16 comparable observations: an old hot row
        // falls out after 16 subsequent cold completions.
        let mut events = vec![done("hot", 1000, 1000)];
        for i in 0..16 {
            events.push(done(&format!("c{i}"), 1000, 0));
        }
        let (ratio, price) = resolve_cache_estimates(&events, "m1", None, None);
        assert_eq!(
            ratio,
            Some(0.0),
            "stale hot observation aged out of the window"
        );
        assert_eq!(price, Some(1.0));
        // Anthropic denominator uses total_input_tokens (additive cache).
        let anthropic = serde_json::json!({"kind":"provider_done","request_id":"a1","model":"m1",
            "context_usage":{"input_tokens":7,"cache_read_input_tokens":80,"cache_creation_input_tokens":13,"output_tokens":300},
            "usage":{"input_tokens":7,"cache_read_tokens":80,"cache_creation_tokens":13,"output_tokens":300}});
        let (ratio, _price) = resolve_cache_estimates(&[anthropic], "m1", None, None);
        assert_eq!(ratio, Some(0.8), "80 cached of 100 total Anthropic input");
        // A row WITHOUT an explicit cache_read_tokens dimension is not a
        // measured zero: it is excluded, never diluting the ratio.
        let unreported = serde_json::json!({"kind":"provider_done","request_id":"r9","model":"m1",
            "context_usage":{"input_tokens":100000,"output_tokens":1},
            "usage":{"input_tokens":100000,"output_tokens":1}});
        let (ratio, _price) =
            resolve_cache_estimates(&[done("r1", 100_000, 95_000), unreported], "m1", None, None);
        assert_eq!(
            ratio,
            Some(0.95),
            "only explicitly reported rows are comparable"
        );
        // Rows without an exploitable request identity are excluded.
        let anonymous = serde_json::json!({"kind":"provider_done","model":"m1",
            "context_usage":{"input_tokens":1000,"output_tokens":1},
            "usage":{"input_tokens":1000,"cache_read_tokens":1000,"output_tokens":1}});
        let (ratio, _price) =
            resolve_cache_estimates(&[done("r1", 1000, 0), anonymous], "m1", None, None);
        assert_eq!(ratio, Some(0.0));
        // Model change segments the window: the new model's cold rows
        // never blend with the previous model's hot history.
        let old_hot = serde_json::json!({"kind":"provider_done","request_id":"o1","model":"old",
            "context_usage":{"input_tokens":1000,"output_tokens":1},
            "usage":{"input_tokens":1000,"cache_read_tokens":1000,"output_tokens":1}});
        let (ratio, price) = resolve_cache_estimates(
            &[old_hot, done("n1", 1000, 0), done("n2", 1000, 0)],
            "m1",
            None,
            None,
        );
        assert_eq!(ratio, Some(0.0), "previous model segment excluded");
        assert_eq!(price, Some(1.0));
        // Current-route segmentation BEFORE dimension filtering: model B
        // reports no cache dimension at all, so the estimate is unknown
        // — the previous model's hot history must not leak through.
        let b_unreported = serde_json::json!({"kind":"provider_done","request_id":"b1","model":"B",
            "context_usage":{"input_tokens":1000,"output_tokens":1},
            "usage":{"input_tokens":1000,"output_tokens":1}});
        let a_hot = serde_json::json!({"kind":"provider_done","request_id":"a1","model":"A",
            "context_usage":{"input_tokens":1000,"output_tokens":1},
            "usage":{"input_tokens":1000,"cache_read_tokens":950,"output_tokens":1}});
        assert_eq!(
            resolve_cache_estimates(&[a_hot, b_unreported], "B", None, None),
            (None, None),
            "new route without cache reporting is unknown, not the old route's reuse"
        );
        // Protocol change on the same model name also segments.
        let resp_row = serde_json::json!({"kind":"provider_done","request_id":"p1","model":"m1","protocol":"openai_responses",
            "context_usage":{"input_tokens":1000,"output_tokens":1},
            "usage":{"input_tokens":1000,"cache_read_tokens":0,"output_tokens":1}});
        let chat_row = serde_json::json!({"kind":"provider_done","request_id":"p0","model":"m1","protocol":"openai",
            "context_usage":{"input_tokens":1000,"output_tokens":1},
            "usage":{"input_tokens":1000,"cache_read_tokens":1000,"output_tokens":1}});
        let (ratio, _price) =
            resolve_cache_estimates(&[chat_row, resp_row], "m1", Some("openai_responses"), None);
        assert_eq!(ratio, Some(0.0), "previous protocol segment excluded");
        // Route fingerprint: same model+protocol on a different route
        // segments; legacy rows without a route are unattributable.
        let routed = |id: &str, route: &str, cached: u64| {
            serde_json::json!({"kind":"provider_done","request_id":id,"model":"m1","protocol":"openai","route":route,
                "context_usage":{"input_tokens":1000,"output_tokens":1},
                "usage":{"input_tokens":1000,"cache_read_tokens":cached,"output_tokens":1}})
        };
        let (ratio, _price) = resolve_cache_estimates(
            &[routed("x1", "routeA", 1000), routed("x2", "routeB", 0)],
            "m1",
            Some("openai"),
            Some("routeB"),
        );
        assert_eq!(ratio, Some(0.0), "previous route segment excluded");
        assert_eq!(
            resolve_cache_estimates(&[done("r1", 1000, 900)], "m1", None, Some("routeB")),
            (None, None),
            "legacy rows without route identity are unknown to a routed request"
        );
    }

    #[tokio::test]
    async fn scratch_grep_episode_index_from_recursive_fold() {
        use crate::memory::context_assembly::{deterministic_episode, FoldSpan};
        use crate::provider::ToolCall;
        use crate::tools::{RuntimeToolHost, ToolHost, ToolStatus};
        use std::sync::{Arc, Mutex};

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let journal = SessionJournal::Flat(Journal::new(home.path(), "fold").unwrap());
        let writer = JournalScratch {
            journal: Some(&journal),
            ..Default::default()
        };
        // The previous fold is skipped. The remaining 17 rows form two
        // parts even though the nonzero span covers 18 sequence numbers.
        let events: Vec<_> = (5..23)
            .map(|n| match n {
                21 => serde_json::json!({"n":n,"kind":"episode","text":"old marker"}),
                22 => serde_json::json!({"n":n,"kind":"user",
                    "text":format!("new marker\nTag: first\n{}\nTag: last", "é ".repeat(2_100))}),
                _ => serde_json::json!({"n":n,"kind":"user","text":"earlier"}),
            })
            .collect();
        let span = FoldSpan {
            start: 5,
            end: 23,
            event_count: events.len(),
        };
        let source = deterministic_episode(&events, &span, &writer, 4)
            .unwrap()
            .source;
        assert!(source.starts_with("kepik-scratch://episode-5-23-"));
        let packed = deterministic_episode(
            &events,
            &span,
            &JournalScratch {
                journal: Some(&journal),
                persisted: true,
                ..Default::default()
            },
            4,
        )
        .unwrap()
        .source;
        let SessionJournal::Flat(flat) = journal else {
            unreachable!()
        };
        let host = RuntimeToolHost::new(Arc::new(Mutex::new(flat)), workspace.path(), "fold")
            .unwrap()
            .with_read_only_tools();
        let call = |id: &str, name: &str, arguments| ToolCall {
            id: id.into(),
            name: name.into(),
            arguments,
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        };
        let found = host
            .execute(&call(
                "fold-search",
                "grep",
                serde_json::json!({"path":source,"pattern":"marker"}),
            ))
            .await;
        assert_eq!(found.status, ToolStatus::Succeeded, "{found:?}");
        assert_eq!(found.meta["files_scanned"], 2);
        assert_eq!(found.meta["matches"], 1);
        assert!(found.text.contains("[part kepik-scratch://episode-part-"));
        assert!(found.text.contains("line 1, read offset 1:"));
        assert!(found.text.contains("new marker"));
        assert!(!found.text.contains("old marker"));

        // JSONL parts and compact JSON arrays both encode a multi-page
        // document on one physical line. Follow the actual returned handle.
        for (id, path, files) in [("index", source, 2), ("packed", packed, 1)] {
            let hits = host
                .execute(&call(
                    id,
                    "grep",
                    serde_json::json!({"path":path,"pattern":"Tag: "}),
                ))
                .await;
            assert_eq!(hits.status, ToolStatus::Succeeded, "{hits:?}");
            assert_eq!(hits.meta["files_scanned"], files);
            assert_eq!(hits.meta["matches"], 2);
            assert_eq!(hits.meta["truncated"], false);
            assert!(hits.text.contains("Tag: first") && hits.text.contains("Tag: last"));
            assert!(hits.text.contains("line 1, read offset 3:"));
            let handle = hits
                .text
                .lines()
                .find_map(|line| line.strip_prefix("[part ")?.strip_suffix(']'))
                .unwrap_or(&path);
            let page = host
                .execute(&call(
                    &format!("read-{id}"),
                    "read",
                    serde_json::json!({"path":handle,"offset":3,"limit":1}),
                ))
                .await;
            assert_eq!(page.status, ToolStatus::Succeeded, "{page:?}");
            assert!(page.text.contains("Tag: last") && !page.text.contains("Tag: first"));
        }
    }

    #[test]
    fn episode_prefixes_reuse_verified_parts_and_keep_older_sources_readable() {
        let home = tempfile::tempdir().unwrap();
        let journal = SessionJournal::Flat(Journal::new(home.path(), "s-parts").unwrap());
        let writer = JournalScratch {
            journal: Some(&journal),
            ..Default::default()
        };
        let path = |token: &str| {
            journal
                .scratch_dir()
                .join(token.strip_prefix("kepik-scratch://").unwrap())
        };
        let read = |token: &str| std::fs::read_to_string(path(token)).unwrap();
        let events: Vec<_> = (0..128)
            .map(|n| serde_json::json!({"n":n, "text":"résumé".repeat(64)}))
            .collect();
        let rows: Vec<_> = events.iter().collect();
        let mut sources = Vec::new();
        for end in 1..=rows.len() {
            sources.push(
                writer
                    .episode_source(&format!("episode-0-{end}"), &rows[..end])
                    .unwrap(),
            );
        }
        let stored: u64 = std::fs::read_dir(journal.scratch_dir())
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum();
        let full = serde_json::to_vec(&events).unwrap().len() as u64;
        assert!(
            stored < 9 * full,
            "wrote {stored} bytes for a {full}-byte history"
        );
        for (i, source) in sources.iter().enumerate() {
            let text = read(source);
            if text.starts_with('[') {
                assert_eq!(text, serde_json::to_string(&events[..=i]).unwrap());
                continue;
            }
            let restored = if text.starts_with("kepik-scratch://") {
                text.lines().map(read).collect::<String>()
            } else {
                text
            };
            let decoded: Vec<serde_json::Value> = restored
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(decoded, events[..=i]);
        }
        let persisted = JournalScratch {
            journal: Some(&journal),
            persisted: true,
            ..Default::default()
        };
        let canonical = persisted
            .episode_source("episode-0-65", &rows[..65])
            .unwrap();
        assert_eq!(
            read(&canonical),
            serde_json::to_string(&events[..65]).unwrap()
        );
        let shared = path(&sources[63]);
        let original = std::fs::read(&shared).unwrap();
        std::fs::write(&shared, vec![b'x'; original.len()]).unwrap();
        assert_eq!(writer.episode_source("episode-0-65", &rows[..65]), None);
        #[cfg(unix)]
        {
            std::fs::remove_file(&shared).unwrap();
            let foreign = home.path().join("outside");
            std::fs::write(&foreign, original).unwrap();
            std::os::unix::fs::symlink(foreign, shared).unwrap();
            assert_eq!(writer.episode_source("episode-0-65", &rows[..65]), None);
        }
    }

    #[test]
    fn scratch_projection_reuses_aliases_in_one_scan_and_checks_each_read() {
        let home = tempfile::tempdir().unwrap();
        let journal = SessionJournal::Flat(Journal::new(home.path(), "s1").unwrap());
        let initial = journal.offload("deg4", "body").unwrap();
        let writer = JournalScratch {
            journal: Some(&journal),
            ..Default::default()
        };
        let original = format!(
            "kepik-scratch://{}",
            initial.file_name().unwrap().to_str().unwrap()
        );
        assert_eq!(writer.offload("t1", "body"), Some(original.clone()));
        let mut tokens = Vec::new();
        for n in 2..82 {
            let text = format!("tool output {n}");
            let saved = writer.offload(&format!("t{n}"), &text).unwrap();
            assert_eq!(
                writer.offload(&format!("deg{n}"), &text),
                Some(saved.clone())
            );
            tokens.push(saved);
        }
        assert_eq!(writer.names.borrow().scans, 1);
        assert_eq!(
            std::fs::read_dir(journal.scratch_dir()).unwrap().count(),
            tokens.len() + 1
        );
        // An existing name is a hint, never a successful verification.
        std::fs::write(&initial, b"junk").unwrap();
        assert_eq!(writer.offload("deg4", "body"), None);
        let recovered = writer.offload("t1", "body").unwrap();
        assert_ne!(recovered, original);
        assert_eq!(std::fs::read_to_string(&initial).unwrap(), "junk");
        assert_eq!(writer.offload("t2", "body"), Some(recovered));
        assert_eq!(writer.names.borrow().scans, 1);

        // A fresh projection discovers newly added, lexically earlier aliases.
        let alias = initial.with_file_name(
            initial
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .replacen("deg4-", "a-", 1),
        );
        std::fs::write(&alias, "body").unwrap();
        let next = JournalScratch {
            journal: Some(&journal),
            ..Default::default()
        };
        assert!(next
            .offload("t3", "body")
            .unwrap()
            .starts_with("kepik-scratch://a-"));
        assert_eq!(next.names.borrow().scans, 1);
    }

    #[test]
    fn journal_scratch_offload_roundtrips_and_verifies_bytes() {
        let home = tempfile::tempdir().unwrap();
        let journal = SessionJournal::Flat(Journal::new(home.path(), "s1").unwrap());
        let writer = JournalScratch {
            journal: Some(&journal),
            ..Default::default()
        };
        let body = "retained body line one\nline two\n";
        let token = writer.offload("t7", body).expect("offload succeeds");
        assert!(token.starts_with("kepik-scratch://t7-"), "{token}");
        assert!(token.ends_with(".txt"), "{token}");
        assert_eq!(writer.stored_bytes(&token), Some(body.len() as u64));
        let name = token.strip_prefix("kepik-scratch://").unwrap();
        let bytes = std::fs::read(journal.scratch_dir().join(name)).unwrap();
        assert_eq!(bytes, body.as_bytes());
        assert!(writer.verified_source(name));
        assert!(!writer.verified_source(&format!("../{name}")));
        // Content-addressed: identical content returns the identical token.
        assert_eq!(writer.offload("t7", body).as_deref(), Some(token.as_str()));
        // Same-length tampering is caught by read-back verification: the
        // journal writer refuses to reuse the corrupted candidate.
        std::fs::write(
            journal.scratch_dir().join(name),
            b"retained body line one\nLINE TWO\n",
        )
        .unwrap();
        assert_eq!(writer.offload("t7", body), None);
        assert!(!writer.verified_source(name));
        // Traversal tokens never resolve.
        assert_eq!(writer.stored_bytes("kepik-scratch://../events.jsonl"), None);
        // No journal handle: fail-open, nothing offloaded.
        assert_eq!(JournalScratch::default().offload("t7", body), None);
    }

    #[test]
    fn trailing_empty_assistant_event_never_triggers_dropped_seat_in_assemble() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut journal = SessionJournal::Flat(Journal::new(home.path(), "s-empty-tail").unwrap());
        journal
            .emit("objective", serde_json::json!({"text": "finish task"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text": "hello"}))
            .unwrap();
        journal
            .emit(
                "assistant",
                serde_json::json!({"text": "", "thinking": "residual thought"}),
            )
            .unwrap();

        let spine = ContextPipeline::open(
            ContextSpineConfig { enabled: true },
            home.path(),
            workspace.path(),
            "s-empty-tail",
        )
        .unwrap();
        let snapshot = journal.read_context_snapshot().unwrap();
        let prepared = spine
            .assemble(
                snapshot,
                "t1",
                &[],
                "system",
                None,
                Some(&journal),
                RouteIdentity {
                    model: "claude-sonnet-4",
                    protocol: Some("anthropic"),
                    route: None,
                },
            )
            .expect("trailing empty assistant row must not crash map_projection with DroppedSeat");
        assert!(prepared
            .projection
            .messages
            .iter()
            .any(|m| m.role == "user" && m.content == "hello"));
    }

    #[test]
    fn context_pipeline_assemble_uses_route_model_for_effective_context_factor() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut journal = SessionJournal::Flat(Journal::new(home.path(), "s-model").unwrap());
        journal
            .emit("objective", serde_json::json!({"text": "goal"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text": "hi"}))
            .unwrap();

        let spine = ContextPipeline::open(
            ContextSpineConfig { enabled: true },
            home.path(),
            workspace.path(),
            "s-model",
        )
        .unwrap();
        let claude = spine
            .assemble(
                journal.read_context_snapshot().unwrap(),
                "t1",
                &[],
                "system",
                None,
                Some(&journal),
                RouteIdentity {
                    model: "claude-sonnet-4",
                    protocol: Some("anthropic"),
                    route: None,
                },
            )
            .unwrap();
        let qwen = spine
            .assemble(
                journal.read_context_snapshot().unwrap(),
                "t2",
                &[],
                "system",
                None,
                Some(&journal),
                RouteIdentity {
                    model: "qwen-3-coder",
                    protocol: Some("openai"),
                    route: None,
                },
            )
            .unwrap();
        assert!(
            qwen.stats.pressure.micro_compact.threshold_tokens
                < claude.stats.pressure.micro_compact.threshold_tokens,
            "qwen (0.55) threshold {} should be lower than claude (0.65) threshold {}",
            qwen.stats.pressure.micro_compact.threshold_tokens,
            claude.stats.pressure.micro_compact.threshold_tokens,
        );
    }

    #[test]
    fn context_budget_distinguishes_environment_model_and_fallback_per_assembly() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let spine = ContextPipeline::open(
            ContextSpineConfig { enabled: true },
            home.path(),
            workspace.path(),
            "s-budget",
        )
        .unwrap();
        let assemble = |model: &str| {
            spine
                .assemble(
                    ContextJournalSnapshot::without_episodes(
                        vec![serde_json::json!({"n":0,"kind":"user","text":"private prompt"})],
                        "/tmp/journal/events.jsonl",
                    ),
                    "turn",
                    &[],
                    "private system",
                    None,
                    None,
                    RouteIdentity {
                        model,
                        protocol: None,
                        route: Some("private route"),
                    },
                )
                .unwrap()
        };
        // Avoid process-wide environment changes in parallel tests.
        {
            let mut state = spine.state.lock().unwrap();
            state.window = ContextWindow::Fallback;
            state.target_input_tokens = Some(DEFAULT_TARGET_INPUT_TOKENS as u64);
            state.target_from_env = false;
        }
        spine.set_catalog_window(1_000_000);
        let wide = assemble("wide");
        spine.set_catalog_window(0);
        let next = assemble("unknown");
        // The boundary must freeze both metrics together before a retry.
        assert_eq!(wide.budget_metrics()["window"], 1_000_000);
        assert_eq!(wide.budget_metrics()["window_source"], "model");
        assert_eq!(wide.budget_metrics()["economic_target"], 262_144);
        let budget = next.budget_metrics();
        assert_eq!(budget["window_source"], "fallback");
        assert_eq!(budget["window"], 32_768);
        assert_eq!(budget["available"], 23_552);
        assert_eq!(
            budget["effective_available"],
            next.stats.pressure.effective_available
        );
        assert_eq!(budget["economic_target"], 65_536);
        assert_eq!(budget["before_tokens"], next.stats.pressure.before_tokens);
        assert!(!budget.to_string().contains("private"));

        // An input ceiling is not a shared context window. Only output
        // spilling into the input region consumes any of those tokens.
        let input = |shared| crate::provider::ModelLimits {
            context_length: shared,
            max_input_tokens: Some(8192),
            fallback_window: Some(4096),
            ..Default::default()
        };
        for (shared, available) in [
            (None, 7168),
            (Some(131072), 7168),
            (Some(15360), 6144),
            (Some(8192), 4438),
        ] {
            spine.set_catalog_limits(input(shared));
            let budget = assemble("input").budget_metrics();
            assert_eq!(budget["window"], 8192);
            assert_eq!(budget["available"], available, "{shared:?}");
        }
        spine.set_catalog_limits(crate::provider::ModelLimits {
            fallback_window: Some(8192),
            ..Default::default()
        });
        assert_eq!(assemble("estimate").budget_metrics()["available"], 4438);
        spine.state.lock().unwrap().window = ContextWindow::Environment(32_768);
        spine.set_catalog_limits(input(None));
        assert_eq!(assemble("pinned").budget_metrics()["available"], 23552);
        for catalog in [1_000_000, 0] {
            spine.set_catalog_window(catalog);
            let budget = assemble("pinned").budget_metrics();
            assert_eq!(budget["window_source"], "environment");
            assert_eq!(budget["window"], 32_768);
        }
    }

    #[test]
    fn default_target_scales_with_large_catalog_window_unless_env_pinned() {
        assert_eq!(default_target_for_window(32_768), 65_536);
        assert_eq!(default_target_for_window(131_072), 65_536);
        assert_eq!(default_target_for_window(200_000), 100_000);
        assert_eq!(default_target_for_window(262_144), 131_072);
        assert_eq!(default_target_for_window(400_000), 160_000);
        assert_eq!(default_target_for_window(1_000_000), 262_144);
        assert_eq!(default_target_for_window(1_048_576), 262_144);
        assert_eq!(default_target_for_window(2_000_000), 262_144);

        assert_eq!(
            resolve_target_input_tokens_with_origin(None),
            (Some(65_536), false)
        );
        assert_eq!(
            resolve_target_input_tokens_with_origin(Some("garbage".into())),
            (Some(65_536), false)
        );
        assert_eq!(
            resolve_target_input_tokens_with_origin(Some("65536".into())),
            (Some(65_536), true)
        );
        assert_eq!(
            resolve_target_input_tokens_with_origin(Some("0".into())),
            (None, true)
        );

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut journal = SessionJournal::Flat(Journal::new(home.path(), "s-scale").unwrap());
        journal
            .emit("objective", serde_json::json!({"text": "scale test"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text": "hi"}))
            .unwrap();

        let spine = ContextPipeline::open(
            ContextSpineConfig { enabled: true },
            home.path(),
            workspace.path(),
            "s-scale",
        )
        .unwrap();
        // Reset env flags in-process so the test stays deterministic even if
        // the caller shell exports KEPIK_CONTEXT_* variables.
        {
            let mut guard = spine.state.lock().unwrap();
            guard.window = ContextWindow::Fallback;
            guard.target_input_tokens = Some(DEFAULT_TARGET_INPUT_TOKENS as u64);
            guard.target_from_env = false;
            guard.local_endpoint = false;
        }

        // Smooth per-model scaling across 200k, 400k, and 1M windows.
        spine.set_catalog_window(200_000);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(100_000),
            "200k catalog window scales default target to 100,000"
        );
        spine.set_catalog_window(400_000);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(160_000),
            "400k catalog window scales default target to 160,000"
        );
        spine.set_catalog_window(1_000_000);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(262_144),
            "1M-token catalog window scales default target to 262,144"
        );
        let scaled = spine
            .assemble(
                journal.read_context_snapshot().unwrap(),
                "t1",
                &[],
                "system",
                None,
                Some(&journal),
                RouteIdentity {
                    model: "gemini-2.5-pro",
                    protocol: Some("gemini"),
                    route: None,
                },
            )
            .unwrap();
        assert_eq!(scaled.stats.pressure.economic_target, Some(262_144));

        // Local loopback endpoint caps unpinned default target at 65,536 even for 1M windows.
        spine.set_local_endpoint(true);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(65_536),
            "local endpoint must cap 1M default target to 65,536"
        );
        spine.set_catalog_window(1_048_576);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(65_536),
            "subsequent catalog update on local endpoint must keep 65,536 cap"
        );
        spine.set_local_endpoint(false);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(262_144),
            "clearing local_endpoint restores scaled 262,144 target"
        );

        // Windows <= 131,072 stay at 65,536.
        spine.set_catalog_window(131_072);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(65_536)
        );

        // Explicit pin (env or setter) resists both catalog window scaling and local cap.
        spine.set_target_input_tokens(Some(180_000));
        spine.set_local_endpoint(true);
        spine.set_catalog_window(1_048_576);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(180_000),
            "pinned target must resist local endpoint cap and catalog scaling"
        );
        spine.set_local_endpoint(false);
        spine.set_target_input_tokens(Some(65_536));
        spine.set_catalog_window(1_048_576);
        assert_eq!(
            spine.state.lock().unwrap().target_input_tokens,
            Some(65_536),
            "pinned target must not be scaled by catalog window"
        );
        let pinned = spine
            .assemble(
                journal.read_context_snapshot().unwrap(),
                "t2",
                &[],
                "system",
                None,
                Some(&journal),
                RouteIdentity {
                    model: "gemini-2.5-pro",
                    protocol: Some("gemini"),
                    route: None,
                },
            )
            .unwrap();
        assert_eq!(pinned.stats.pressure.economic_target, Some(65_536));

        // Explicit disable (`0` -> None) stays disabled across local & catalog updates.
        spine.set_target_input_tokens(None);
        spine.set_local_endpoint(true);
        spine.set_catalog_window(1_048_576);
        assert_eq!(spine.state.lock().unwrap().target_input_tokens, None);
    }

    #[test]
    fn set_file_slate_populates_known_and_evicts_cleared_call_ids() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let old_file = workspace.path().join("old.rs");
        let keep_file = workspace.path().join("keep.rs");
        let old_body = format!(
            "old.rs  (1 lines, showing 1-1)\n    1\told-{}",
            "a".repeat(3800)
        );
        let keep_body = format!(
            "keep.rs  (1 lines, showing 1-1)\n    1\tkeep-{}",
            "b".repeat(3800)
        );
        std::fs::write(&old_file, format!("old-{}\n", "a".repeat(3800))).unwrap();
        std::fs::write(&keep_file, format!("keep-{}\n", "b".repeat(3800))).unwrap();

        let slate = std::sync::Arc::new(std::sync::Mutex::new(
            crate::memory::file_slate::FileSlate::new(workspace.path()).unwrap(),
        ));
        let mut journal = SessionJournal::Flat(Journal::new(home.path(), "s-slate").unwrap());
        journal
            .emit("objective", serde_json::json!({"text": "review files"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text": "inspect old and keep"}))
            .unwrap();

        let mut old_receipt_n = 0_u64;
        let mut keep_receipt_n = 0_u64;
        for i in 0..8_u64 {
            let id = format!("c{i}");
            let (path, body) = if i == 0 {
                ("old.rs", old_body.clone())
            } else if i == 7 {
                ("keep.rs", keep_body.clone())
            } else {
                (
                    "mid.rs",
                    format!(
                        "mid{i}.rs  (1 lines, showing 1-1)\n    1\t{}",
                        "m".repeat(3800)
                    ),
                )
            };
            journal
                .emit(
                    "assistant",
                    serde_json::json!({
                        "text": format!("read {i}"),
                        "tool_calls": [{"id": id, "name": "read", "arguments": {"path": path}}]
                    }),
                )
                .unwrap();
            journal
                .emit(
                    "action",
                    serde_json::json!({"call_id": id, "name": "read", "arguments": {"path": path}}),
                )
                .unwrap();
            let ev = journal
                .emit(
                    "tool_result",
                    serde_json::json!({"call_id": id, "name": "read", "status": "succeeded", "text": body}),
                )
                .unwrap();
            if i == 0 {
                old_receipt_n = ev.n().unwrap();
            } else if i == 7 {
                keep_receipt_n = ev.n().unwrap();
            }
        }

        {
            let mut guard = slate.lock().unwrap();
            guard.record_read_with_receipt(
                std::path::Path::new("old.rs"),
                1,
                1,
                &old_body,
                "c0",
                old_receipt_n,
            );
            guard.record_read_with_receipt(
                std::path::Path::new("keep.rs"),
                1,
                1,
                &keep_body,
                "c7",
                keep_receipt_n,
            );
        }

        let spine = ContextPipeline::open(
            ContextSpineConfig { enabled: true },
            home.path(),
            workspace.path(),
            "s-slate",
        )
        .unwrap();
        spine.set_window_override(1_048_576);
        spine.set_target_input_tokens(Some(4096));
        spine.set_file_slate(slate.clone());

        let prepared = spine
            .assemble(
                journal.read_context_snapshot().unwrap(),
                "t1",
                &[],
                "system",
                None,
                Some(&journal),
                RouteIdentity {
                    model: "claude-sonnet-4",
                    protocol: Some("anthropic"),
                    route: None,
                },
            )
            .unwrap();

        // Known slot was populated from the live FileSlate snapshot.
        assert!(
            prepared
                .projection
                .messages
                .iter()
                .any(|m| m.content.starts_with(KNOWN_SLOT_PREFIX)
                    && m.content.contains("held in slate")
                    && m.content.contains("keep.rs: held")
                    && !m.content.contains("old.rs: held")),
            "expected known slot from FileSlate in projection messages: {:?}",
            prepared
                .projection
                .messages
                .iter()
                .map(|m| (&m.role, &m.content[..m.content.len().min(80)]))
                .collect::<Vec<_>>()
        );

        // Economically cleared `c0` was synced out of FileSlate while intact `c7` survived.
        assert!(
            prepared.stats.evicted_call_ids().contains("c0"),
            "c0 should be economically cleared: {:?}",
            prepared.stats.evicted_call_ids()
        );
        assert!(
            !prepared.stats.evicted_call_ids().contains("c7"),
            "c7 should stay intact: {:?}",
            prepared.stats.evicted_call_ids()
        );
        let mut guard = slate.lock().unwrap();
        assert!(
            guard
                .covered_slice_receipt(std::path::Path::new("old.rs"), 1, 1)
                .is_none(),
            "cleared c0 must be evicted from FileSlate"
        );
        let kept = guard
            .covered_slice_receipt(std::path::Path::new("keep.rs"), 1, 1)
            .expect("intact c7 must remain in FileSlate");
        assert_eq!(kept.receipt_n, keep_receipt_n);
    }
}
