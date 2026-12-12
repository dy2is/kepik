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
//! volatile_tail_start`, `evidence.rendered`, `is_work_state_message` and
//! `starts_with("known:\n")`. Nothing here re-derives a seat model, and
//! `ContextStats` is not extended.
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
    /// IR role `system`. Never empty, so it always survives.
    ToolsText,
    /// The genuine system prompt: HOISTED out of `messages` into
    /// `ProjectedRequest.system`. Empty => omitted entirely.
    System,
    /// The content-hashed `<work-anchor>` block. IR role `user`.
    Anchor,
    /// A volatile-tail harness block (`known:` or the recall block).
    /// IR role `system`.
    TailBlock,
    /// The `<work-state>` tail seat. IR role `user`.
    WorkState,
    /// A shipped dialogue message (`user` / `assistant` / `tool`), including
    /// the pinned-facts, mission-packet and evidence seats (all projection
    /// role `user`). IR role passthrough.
    History,
}

impl IrSeat {
    /// The Python-IR role this seat emits, or `None` when the seat is hoisted
    /// out of the message list entirely.
    fn ir_role(self) -> Option<&'static str> {
        match self {
            IrSeat::System => None,
            IrSeat::ToolsText | IrSeat::TailBlock => Some("system"),
            IrSeat::Anchor | IrSeat::WorkState => Some("user"),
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
    false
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
    let static_prefix_end = stats.breakpoints.static_prefix_end;
    let volatile_tail_start = stats.breakpoints.volatile_tail_start;
    // Static seat = the anchor = the last static-prefix block.
    let static_seat = static_prefix_end.saturating_sub(1);
    // Volatile-tail seat = the last HISTORY block (`volatile_tail_start` is
    // `prefix_end + history_len`). With no history the seat collapses into the
    // static seat and is deduped (F6-BRIEF §3.2).
    let tail_seat = volatile_tail_start.saturating_sub(1);
    let tail_distinct = tail_seat != static_seat;

    // A seat outside the view, or pointing at a message the wire will omit,
    // is a hard ON-path error. Checked up front so no partial mapping is
    // observable. Tool-call carriers are exempt (see `is_kept_despite_empty_text`).
    for (seat_name, index) in [("static", static_seat), ("volatile-tail", tail_seat)] {
        if seat_name == "volatile-tail" && !tail_distinct {
            continue;
        }
        match view.get(index) {
            None => {
                return Err(ProjectionError::DroppedSeat {
                    seat: seat_name,
                    index,
                })
            }
            Some(message) if message.text.is_empty() && !is_kept_despite_empty_text(message) => {
                return Err(ProjectionError::DroppedSeat {
                    seat: seat_name,
                    index,
                })
            }
            Some(_) => {}
        }
    }

    let mut system = String::new();
    let mut messages: Vec<ChatMessage> = Vec::new();
    let mut cache_breakpoints: Vec<usize> = Vec::new();

    for (index, message) in view.iter().enumerate() {
        let seat = classify_seat(
            index,
            message,
            stats,
            static_prefix_end,
            volatile_tail_start,
        );
        let is_seat = index == static_seat || (tail_distinct && index == tail_seat);

        // Python filters empty content blocks (`client.py` `_append_user`).
        // The shared predicate exempts tool-call carriers and tool results.
        if message.text.is_empty() && !is_kept_despite_empty_text(message) {
            // The seat check above already refused a dropped SEAT; any other
            // empty message is simply omitted.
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
        if is_seat {
            let ir_index = messages.len() - 1;
            if !cache_breakpoints.contains(&ir_index) {
                cache_breakpoints.push(ir_index);
            }
        }
    }

    Ok(ProjectedRequest {
        system,
        messages,
        cache_breakpoints,
    })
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
        if index + 1 == static_prefix_end {
            return IrSeat::Anchor;
        }
        return IrSeat::System;
    }
    if index >= volatile_tail_start {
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
        // The evidence seat is a projection `user` message at exactly
        // `volatile_tail_start` when rendered: passthrough, NOT a tail block
        // (its text is neither `<work-state>` nor `known:`).
        if index == volatile_tail_start && stats.evidence.rendered {
            return IrSeat::History;
        }
        // The recall block (and any other surviving tail harness text).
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
                banner: None,
                anchor_dropped: false,
                pins_survive: true,
                work_state_survives: true,
                static_floor_error: None,
                degraded_event: None,
                metrics_event: None,
                fold_proposal: None,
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
    fn projected_seat_pointing_at_dropped_message_is_a_hard_error() {
        // The volatile-tail seat is index 8 (the last history block,
        // `volatile_tail_start - 1`). Empty text => the wire omits it, so the
        // seat caches nothing. The mapper refuses rather than re-point.
        let mut view = scenario_view();
        view[8].text = String::new();
        let error = map_projection(&view, &scenario_stats()).unwrap_err();
        assert!(
            matches!(
                error,
                ProjectionError::DroppedSeat {
                    seat: "volatile-tail",
                    index: 8
                }
            ),
            "{error:?}"
        );
        assert!(error.to_string().contains("volatile-tail"));

        // The static seat is the anchor at index 2; same refusal.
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

        // But a truly empty non-tool-call seat message still raises DroppedSeat.
        let mut view2 = scenario_view();
        view2[8] = ContextMessage {
            role: "user".into(),
            text: String::new(),
            ..Default::default()
        };
        assert!(
            map_projection(&view2, &scenario_stats()).is_err(),
            "a plain empty seat message must still raise DroppedSeat"
        );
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

/// The result of one spine assembly pass over the durable journal view.
/// Fully owned (no borrows): the engine holds it across `.await` points.
#[derive(Debug, Clone)]
pub struct PreparedContext {
    /// The mapped provider-neutral request (genuine system hoisted, IR roles).
    pub projection: ProjectedRequest,
    /// The assembly report the projection was mapped from (seat breakpoints).
    pub stats: ContextStats,
    #[cfg(test)]
    rehearsed_episode_sha256: Option<String>,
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
    /// Resolved context window (KEPIK_CONTEXT_WINDOW, min 2048, default 32768
    /// — the Python resolution order `env > profile > 32768`, clamped).
    window: u64,
    /// Observability seam (F6a3 RED 5): how many assembly passes ran.
    assemble_calls: u64,
    /// Test-only deterministic assembly failure arm.
    #[cfg(test)]
    fail_assembly: bool,
    #[cfg(test)]
    rehearse_episode_write: bool,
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
        let window = std::env::var("KEPIK_CONTEXT_WINDOW")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .map(|value| value.max(2048))
            .unwrap_or(32768);
        Ok(Self {
            state: std::sync::Mutex::new(PipelineState {
                assembler: ContextAssembler::new(),
                memory,
                staged,
                staging_note,
                journal_path: String::new(),
                sid: session_id.to_owned(),
                window,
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
    pub(super) fn assemble(
        &self,
        snapshot: ContextJournalSnapshot,
        turn_id: &str,
        tools: &[Value],
        system: &str,
        max_output_tokens: Option<u64>,
        #[cfg(test)] journal: Option<&super::journal_port::SessionJournal>,
    ) -> Result<PreparedContext, AssemblyError> {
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
        // (`consolidation_inputs`); the journal events reach the assembler in
        // their exact durable encoding via the probe converter (T9).
        let native = to_native_events(snapshot.raw_events());
        let task = crate::memory::workstate_projection::TaskProjection::reduce(&native).map_err(
            |error| AssemblyError::Structure(format!("task projection failed: {error}")),
        )?;
        // History, the evidence cutoff, and pressure all receive this same
        // admissible view. Neither spill bytes nor episode prose feed WorkState.
        let ContextJournalProjection {
            events,
            journal_path,
            gaps,
        } = snapshot.into_projection();
        let scratch = JournalScratch;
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
            pressure: PressureSettings::default(),
            recall: RecallSettings::default(),
            journal_path: Some(&journal_path),
            slate: crate::memory::slate_legacy::SlateRuntimeView::default(),
        };
        let chars_per_token = crate::context_budget::resolve_chars_per_token(None);
        let profile = ModelProfile {
            window: guard.window,
            default_max_output: crate::context_budget::default_max_output(8192, max_output_tokens),
            chars_per_token: Some(chars_per_token),
            // The F6a1 deviation persists (`ModelProfile.model: &'static str`);
            // the spine leaks the model name once per pipeline, probe precedent.
            model: "",
        };
        let staging_note = guard.staging_note.clone();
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
            known: KnownState::default(),
            scratch,
            staged: staged.as_ref(),
            profile: &profile,
            settings: &settings,
        };
        let (view, mut stats) = assembler.assemble(inputs).map_err(|error| {
            AssemblyError::Structure(format!("memory assembly failed: {error}"))
        })?;
        stats.gaps.extend(gaps);
        if let Some(note) = staging_note {
            stats.gaps.push(note);
        }
        let projection = map_projection(&view.messages(), &stats)?;
        Ok(PreparedContext {
            projection,
            stats,
            #[cfg(test)]
            rehearsed_episode_sha256: rehearsal_scratch
                .and_then(|writer| writer.verified.into_inner())
                .map(|spill| spill.sha256),
        })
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
        state.window = window;
        state.rehearse_episode_write = write;
    }
}

/// The engine's scratch writer over the session journal directory. Offload is
/// fail-open by contract: a failure keeps the receipt body inline.
struct JournalScratch;

impl ScratchWriter for JournalScratch {
    fn offload(&self, _tag: &str, _content: &str) -> Option<String> {
        // The engine-owned offload seam is journaled through the evidence
        // renderer with the session directory the CALLER resolves; the spine
        // pass itself never writes (F6a3 scope: read-only spine + staged O
        // seam). Fail-open: nothing offloaded, body stays inline.
        None
    }
    fn stored_bytes(&self, path: &str) -> Option<u64> {
        std::fs::metadata(path).ok().map(|meta| meta.len())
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

/// The probe's exact `Value` → `NativeEvent` converter (T9): one shape, so
/// the spine's task projection reads the same bytes the probe corpus does.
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
