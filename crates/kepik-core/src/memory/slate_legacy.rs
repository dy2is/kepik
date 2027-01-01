//! Legacy `_slate` Part 1a/1b: pure inputs and composition for the
//! `<work-state>` keystone.
//!
//! Ports `pager._scan`'s render inputs (`pager.py:554-602`),
//! `_slate_objective` (`:605-615`), the legacy `_slate_plan` (`:724-738`),
//! `_slate_runtime` (`:618-703`), `_slate_deepthink` (`:706-721`) with the
//! module-level `engine.deepthink.deepthink_slate` (`:3058-3114`) and the
//! slate-relevant subset of the `DtRun` fold (`deepthink.py:247-378`), plus
//! the WORK-branch composition order of `_slate` (`:988-1025`). The legacy
//! (no-work) branch order is ported as pure helpers only and is never wired:
//! the assembler always has a typed `TaskProjection`.
//!
//! PURITY: no environment reads, no clock, no filesystem, no journal writes.
//! Every input is the event slice or an injected view (`SlateRuntimeView` for
//! the turn budget / degradation banner / deepthink flags, plus the explicit
//! `now: f64` render clock). Reused helpers live once: `context_assembly`'s
//! `python_splitlines`/`py_rstrip` and `workstate_projection::py_str_scalar`
//! are `pub(crate)` and shared here rather than re-implemented.
//!
//! Documented narrowings (see `docs/history/kern-python/RUST-PORT-STATUS.md`):
//! - out-of-contract todo/note item shapes are SKIPPED and counted (Python
//!   raises `AttributeError`/`TypeError`); the count is announced as
//!   `slate_plan: N malformed item(s) skipped`;
//! - `str()` for arrays/objects folds to `""` (the F3 `py_str_scalar`
//!   boundary); in-contract scalars are byte-exact;
//! - the plan/notes section is bounded by `SLATE_PLAN_SECTION_CHARS` with a
//!   census line (X6(a), an intentional Rust bound — Python `_slate` is
//!   uncapped) ONLY on total-cap overflow, so the closing `</work-state>` tag
//!   is never cut while a fitting section renders whole;
//! - the typed views make Python's present-null counter crashes
//!   (`null_step_renders_none`/`null_requests`/`null_no_effect`) and the
//!   rendered `Nones left` shape unrepresentable; a present-null degradation
//!   value maps to `?` (Option) instead of Python's `None` (documented, not a
//!   parity claim);
//! - only the slate-relevant subset of `DtRun` is ported (the full
//!   sheet/evidence/lemma model remains F6 work); the block bytes for the
//!   ported fields are exact.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;
use serde_json::Value;

pub use super::context_assembly::SLATE_EMPTY_PLAN_LINE;
use super::context_assembly::{py_rstrip, python_splitlines, state_query};
use super::pager::py_truthy;
use super::workstate_projection::{py_str_scalar, TaskProjection};
use crate::context_budget::{
    SLATE_PLAN_SECTION_CHARS, SUBAGENTS_MAX_ENDED, SUBAGENT_SECTION_CHARS, SUBAGENT_TASK_CHARS,
};

/// `_scan` inputs for the legacy plan section (`pager.py:554-602`). Pure over
/// the event slice; the objective reuses `context_assembly::state_query`
/// (the same last-wins + user-fallback rule the typed renderer ranks with).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SlateScan {
    /// `state_query(events)`: LAST objective text VERBATIM, else the LAST
    /// non-empty user text stripped (`None` objective text is narrowed to
    /// `""`, bytes identical).
    pub objective: String,
    /// The LAST `todo` event's `items` when it is a JSON array (verbatim).
    /// `Some(vec![])` is FALSY exactly like Python's empty list.
    pub todo_items: Option<Vec<Value>>,
    /// The LAST `todo` event's `items` was Python-truthy (ANY non-empty
    /// value). `todo_items: None` with `todo_present: true` is an
    /// out-of-contract shape: skipped and counted, never iterated.
    pub todo_present: bool,
    /// Any `subagent_spawn` with a truthy `handle` (`pager.py:571-575`); the
    /// runtime overlay only ANNOTATES existing handles, so presence is PURE.
    pub subagents_present: bool,
    /// The LAST `note` event's `items` when it is a JSON array, else `[]`
    /// (Python `items or []`; a note with only `text=` contributes nothing).
    pub note_items: Vec<Value>,
    /// Out-of-contract entries skipped (non-object items, truthy non-array
    /// `items` values). Announced; Python would crash the whole render.
    pub malformed_items: usize,
}

/// Python `str(v)` for the scalar shapes the journal emits.
pub(crate) fn py_str(value: Option<&Value>) -> String {
    py_str_scalar(value)
}

/// Python `_slate_objective` (`pager.py:605-615`): a verbatim objective line,
/// capped at 400 CODE POINTS with `U+2026 + space` and a pointer. `rstrip()`
/// runs AFTER the slice (`py_rstrip`); falsy input (only `""` for a string)
/// renders nothing. 400 exactly is NOT capped; 401 is.
pub fn slate_objective(objective: &str) -> Vec<String> {
    if objective.is_empty() {
        return Vec::new();
    }
    if objective.chars().count() > 400 {
        let head = objective.chars().take(400).collect::<String>();
        return vec![format!(
            "objective: {}… (full text: latest user turn / journal)",
            py_rstrip(&head)
        )];
    }
    vec![format!("objective: {objective}")]
}

/// One pure pass over the journal for the plan inputs (`pager.py:554-602`).
pub fn scan_slate_inputs(events: &[Value]) -> SlateScan {
    fn kind(event: &Value) -> &str {
        event.get("kind").and_then(Value::as_str).unwrap_or("")
    }
    let mut scan = SlateScan {
        objective: state_query(events),
        ..SlateScan::default()
    };
    // One forward pass, last-wins exactly like `_scan`: EVERY todo event
    // overwrites the previous plan (including a later falsy one), and any
    // truthy `subagent_spawn` handle marks presence.
    for event in events {
        match kind(event) {
            "todo" => {
                let items = event.get("items");
                scan.todo_present = items.is_some_and(py_truthy);
                // E7: `_scan` is LAST-WINS over every field; the malformed
                // count must reset per todo event so a SUPERSEDED malformed
                // plan never contradicts the rendered (clean) one.
                scan.malformed_items = 0;
                match items {
                    Some(Value::Array(list)) => {
                        scan.malformed_items = list.iter().filter(|item| !item.is_object()).count();
                        scan.todo_items = Some(list.clone());
                    }
                    _ => {
                        scan.todo_items = None;
                        if items.is_some_and(py_truthy) {
                            // Python iterates a truthy non-list `items` and
                            // raises; the narrowing skips it and announces.
                            scan.malformed_items = 1;
                        }
                    }
                }
            }
            "subagent_spawn" if event.get("handle").is_some_and(py_truthy) => {
                scan.subagents_present = true;
            }
            _ => {}
        }
    }
    // `_scan`'s notes pass is REVERSED with an early break: the LAST note event
    // wins, and `items or []` contributes nothing for a note that carries only
    // `text=` (fixture `scan_note_text_without_items_no_notes`).
    for event in events.iter().rev() {
        if kind(event) == "note" {
            match event.get("items") {
                Some(Value::Array(list)) => {
                    scan.malformed_items += list.iter().filter(|item| !item.is_object()).count();
                    scan.note_items = list.clone();
                }
                other => {
                    if other.is_some_and(py_truthy) {
                        scan.malformed_items += 1;
                    }
                }
            }
            break;
        }
    }
    scan
}

/// Python `_slate_plan` (`pager.py:724-738`): todo marks/index/fallback and
/// the independent notes block. Malformed entries are skipped (announced via
/// `SlateScan::malformed_items`), never a panic.
pub fn slate_plan_lines(scan: &SlateScan) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let renderable_todo = scan
        .todo_items
        .as_deref()
        .map(|items| items.iter().filter(|item| item.is_object()).count())
        .unwrap_or(0);
    // Python `if todo:` — ANY truthy value enters the todo block. The
    // narrowing skips out-of-contract entries; a truthy todo with nothing
    // renderable takes the no-plan branch rather than fabricating a header.
    if scan.todo_present && renderable_todo > 0 {
        lines.push("todo:".to_owned());
        for (index, item) in scan.todo_items.as_deref().unwrap_or(&[]).iter().enumerate() {
            if !item.is_object() {
                continue;
            }
            let mark = match item.get("status").and_then(Value::as_str) {
                Some("done") => "x",
                Some("active") => ">",
                // missing status (`get(..., "pending")`), null, and unknown
                // values all render a space.
                _ => " ",
            };
            // `str(item.get("text", ""))`: a MISSING key defaults to "" (not
            // `None`); an explicit null renders `None`.
            let text = match item.get("text") {
                Some(value) => py_str(Some(value)),
                None => String::new(),
            };
            lines.push(format!(" {mark} {number}. {text}", number = index + 1));
        }
    } else if !scan.subagents_present {
        // Fallback iff todo is falsy AND no subagent is present — it renders
        // EVEN BESIDE notes (`notes_only` fixture).
        lines.push(SLATE_EMPTY_PLAN_LINE.to_owned());
    }
    let renderable_notes = scan
        .note_items
        .iter()
        .filter(|note| note.is_object())
        .collect::<Vec<_>>();
    if !renderable_notes.is_empty() {
        lines.push("notes (durable findings — do NOT re-derive these):".to_owned());
        for note in renderable_notes {
            // `{n.get('id')}`: a MISSING/null id renders `None`.
            let id = py_str(note.get("id"));
            let text = match note.get("text") {
                Some(value) => py_str(Some(value)),
                None => String::new(),
            };
            lines.push(format!(" {id}. {text}"));
        }
    }
    lines
}

/// Python `_slate` work-branch composition (`pager.py:1001-1015`): the typed
/// body OR the legacy plan lines, then the fixed runtime/deepthink lines
/// (`slate_runtime_lines` then `slate_deepthink_lines`). Python truthiness:
/// ONLY the empty string falls back (`if typed:`), and a non-empty body is
/// normalized through `python_splitlines` (never `.lines()`/verbatim).
pub fn compose_keystone_lines(
    typed: &str,
    plan_lines: &[String],
    fixed_lines: &[String],
) -> Vec<String> {
    let mut segments = if typed.is_empty() {
        plan_lines.to_vec()
    } else {
        // `typed.splitlines()` — the Python boundary set, never `.lines()`,
        // never the verbatim body (a trailing boundary is dropped, \v splits).
        python_splitlines(typed)
    };
    segments.extend(fixed_lines.iter().cloned());
    segments
}

/// Python `"\n".join(["<work-state>", …lines…, "</work-state>"])`. An empty
/// body yields the ADJACENT tags `<work-state>\n</work-state>` (not a blank
/// line between them).
pub fn keystone_block(segments: &[String]) -> String {
    if segments.is_empty() {
        // Python joins ["<work-state>", "</work-state>"]: adjacent tags.
        return "<work-state>\n</work-state>".to_owned();
    }
    format!("<work-state>\n{}\n</work-state>", segments.join("\n"))
}

/// X6: whole plan/notes lines are trimmed from the END until the joined
/// section (including its census line) fits `SLATE_PLAN_SECTION_CHARS`.
/// Returns the number of lines dropped (0 = untouched). Never cuts characters
/// and never touches the wrapper. The census is
/// `  · N later plan/notes lines not shown` (E8: the trim direction is the
/// TAIL, so "earlier" contradicted the rendered content).
///
/// X6(a) trigger — post-hoc S2-D1 RECONCILIATION: the bound is
/// OVERFLOW-TRIGGERED. `render_capped_keystone` calls it only when the
/// composed block exceeds `TAIL_TOTAL_CHARS` and the plan substitutes for an
/// empty typed body. The FROZEN `context_budget.rs:176-184` doc and PLAN §4
/// X6 are the authority; round 1's "document + pin unconditional" was
/// REJECTED because it contradicted the frozen doc it could not edit. Once it
/// fires the trim is always announced (census + gap), never silent. Pinned by
/// `keystone_plan_bound_is_overflow_conditional` (fit arm) and
/// `keystone_plan_bound_trims_on_overflow_with_exact_census` (boundary arm).
pub fn bound_plan_section(lines: &mut Vec<String>) -> usize {
    let mut dropped = 0_usize;
    loop {
        // The census line is joined with the surviving lines by one '\n'.
        let census_chars = if dropped == 0 {
            0
        } else {
            plan_census(dropped).chars().count() + 1
        };
        let section_chars = lines.iter().map(|line| line.chars().count()).sum::<usize>()
            + lines.len().saturating_sub(1);
        if section_chars + census_chars <= SLATE_PLAN_SECTION_CHARS || lines.is_empty() {
            break;
        }
        lines.pop();
        dropped += 1;
    }
    if dropped > 0 {
        lines.push(plan_census(dropped));
    }
    dropped
}

/// The in-block announcement for the X6 plan-section bound. Whole lines only;
/// the count is the number of dropped todo/notes lines. E8: "later", not
/// "earlier" — `bound_plan_section` pops from the END of the section.
fn plan_census(dropped: usize) -> String {
    format!("  · {dropped} later plan/notes lines not shown")
}

// ---------------------------------------------------------------------------
// S3: `_slate_runtime` — turn budget + degradation banner (`pager.py:618-703`)
// ---------------------------------------------------------------------------

/// One render's turn-budget counters. All counters are the ENGINE publisher's
/// non-negative ints (`loop.py:_publish_budget`); an `Option` here would
/// recreate Python's `TypeError` crashes (`null_step_renders_none`/
/// `null_requests`/`null_no_effect`), so the typed view makes them
/// unrepresentable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TurnBudgetView {
    pub step: u64,
    pub steps: u64,
    pub seconds: u64,
    pub seconds_left: u64,
    pub requests: u64,
    pub requests_max: u64,
    pub no_effect: u64,
    /// `Option`, NOT `u64`: Python `_tb.get('no_effect_max', 40)` reads an
    /// ABSENT key as 40 for the pressure band while `if _tb.get('no_effect_max')`
    /// suppresses the parts line. Present 0 = no parts line AND no band.
    /// Present-null is out of contract (Python has no band); `None` here means
    /// ABSENT, so the band defaults to 40 — documented, no tri-state.
    pub no_effect_max: Option<u64>,
    pub steps_since_todo: u64,
    pub plan_stale_max: u64,
    /// Cumulative OBSERVED provider usage for this session, journal-derived
    /// at publish time (one `provider_done` observation per request_id).
    /// Informational only — never a subscription balance. Zeroed/`None`
    /// renders nothing, preserving legacy budget lines byte-for-byte.
    /// Dimensions are `Option`: `None` = never reported (rendered `?`),
    /// `Some(0)` = explicitly reported zero.
    pub observed_input_tokens: Option<u64>,
    /// Sum of per-request cache-read counts when at least one observation
    /// reported them; `None` = never reported on this route (absent, not 0).
    pub observed_cache_read_tokens: Option<u64>,
    pub observed_output_tokens: Option<u64>,
    pub observed_requests: u64,
    /// True when some attempts contributed no complete observation.
    pub observed_partial: bool,
    /// Ephemeral engine feedback for the next continuation only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_hint: Option<String>,
}

/// The degradation banner view. `None` = key absent OR present-null -> `?`
/// (Python renders a present-null as `None`; the `_degrade` producer always
/// writes ints, so that shape is out of contract — documented).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ContextDegradedView {
    pub before: Option<u64>,
    pub after: Option<u64>,
    pub available: Option<u64>,
    /// `(rungs or [])[:4]`, each `str()`, joined `", "`.
    pub rungs: Vec<String>,
}

/// Injected `_slate` runtime/deepthink inputs, resolved at the caller boundary
/// (the pure layer reads NO environment and NO clock). Defaults are the oracle
/// defaults: no budget line, no banner, deepthink ON, 600 s, 420-char cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlateRuntimeView {
    pub turn_budget: Option<TurnBudgetView>,
    pub context_degraded: Option<ContextDegradedView>,
    pub deepthink_enabled: bool,
    pub deepthink_max_seconds: u64,
    pub deepthink_slate_chars: usize,
    /// S4: the live `session._runtime["subagents"]` overlay, resolved at the
    /// caller boundary. The pure layer only ANNOTATES journal-known handles
    /// with it (never adds a handle, never sets `ended_n`). `BTreeMap` keeps
    /// iteration deterministic; an empty map is a no-op.
    pub subagent_runtime: BTreeMap<String, SubagentRuntimeEntry>,
}

impl Default for SlateRuntimeView {
    fn default() -> Self {
        Self {
            turn_budget: None,
            context_degraded: None,
            deepthink_enabled: true,
            deepthink_max_seconds: 600,
            deepthink_slate_chars: 420,
            subagent_runtime: BTreeMap::new(),
        }
    }
}

/// The typed `turn_budget` parser (T9): MISSING keys default to 0; a
/// PRESENT-NULL counter is `Err`. The typed `u64` view cannot represent
/// Python's `TypeError` shapes (`null_step_renders_none`/`null_requests`/
/// `null_no_effect`), so every consumer fails closed rather than coercing a
/// null to 0 and byte-asserting a render the oracle never produced.
pub fn turn_budget_from_object(
    map: &serde_json::Map<String, Value>,
) -> Result<TurnBudgetView, String> {
    fn int_field(map: &serde_json::Map<String, Value>, key: &str) -> Result<u64, String> {
        match map.get(key) {
            None => Ok(0),
            Some(Value::Number(number)) => number
                .as_u64()
                .ok_or_else(|| format!("{key} is not a non-negative int")),
            Some(Value::Null) => Err(format!("{key} is null (unrepresentable in the typed view)")),
            Some(other) => Err(format!("{key} is not an int: {other}")),
        }
    }
    let no_effect_max = match map.get("no_effect_max") {
        // ABSENT and present-null both map to None; None means "absent"
        // (band default 40). The publisher always writes an int, so the
        // present-null quirk is out of contract and documented.
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => Some(
            number
                .as_u64()
                .ok_or_else(|| "no_effect_max is not a non-negative int".to_owned())?,
        ),
        Some(other) => return Err(format!("no_effect_max is not an int: {other}")),
    };
    let observed_dim = |key: &str| -> Result<Option<u64>, String> {
        match map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .map(Some)
                .ok_or_else(|| format!("{key} is not an int: {value}")),
        }
    };
    let observed_input_tokens = observed_dim("observed_input_tokens")?;
    let observed_cache_read_tokens = observed_dim("observed_cache_read_tokens")?;
    let observed_output_tokens = observed_dim("observed_output_tokens")?;
    let observed_partial = match map.get("observed_partial") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(value) => return Err(format!("observed_partial is not a bool: {value}")),
    };
    Ok(TurnBudgetView {
        step: int_field(map, "step")?,
        steps: int_field(map, "steps")?,
        seconds: int_field(map, "seconds")?,
        seconds_left: int_field(map, "seconds_left")?,
        requests: int_field(map, "requests")?,
        requests_max: int_field(map, "requests_max")?,
        no_effect: int_field(map, "no_effect")?,
        no_effect_max,
        steps_since_todo: int_field(map, "steps_since_todo")?,
        plan_stale_max: int_field(map, "plan_stale_max")?,
        observed_input_tokens,
        observed_cache_read_tokens,
        observed_output_tokens,
        observed_requests: int_field(map, "observed_requests")?,
        observed_partial,
        progress_hint: None,
    })
}

/// The degradation banner parser (E9): `rungs` is Python `str(r)` per element.
/// A STRING `rungs` iterates its CHARS (Python slices/iterates a `str`), and
/// non-string elements render with `str()` (`[1, 2]` -> `1, 2`), never the
/// silent string-only filter. Other shapes keep the documented empty
/// narrowing (Python raises).
pub fn degraded_from_object(map: &serde_json::Map<String, Value>) -> ContextDegradedView {
    let opt_int = |key: &str| match map.get(key) {
        Some(Value::Number(number)) => number.as_u64(),
        // absent OR present-null -> '?'
        _ => None,
    };
    let rungs = match map.get("rungs") {
        Some(Value::Array(items)) => items.iter().map(|item| py_str(Some(item))).collect(),
        Some(Value::String(text)) => text.chars().map(|ch| ch.to_string()).collect(),
        _ => Vec::new(),
    };
    ContextDegradedView {
        before: opt_int("before"),
        after: opt_int("after"),
        available: opt_int("available"),
        rungs,
    }
}

/// The ONE `session._runtime` parser (T9), shared by the probe boundary, the
/// keystone fixture sweep and the runtime fixture helper. `runtime` is the
/// raw JSON object; every counter is fail-closed on present-null.
pub fn runtime_view_from_object(
    runtime: &serde_json::Map<String, Value>,
) -> Result<SlateRuntimeView, String> {
    let mut view = SlateRuntimeView::default();
    if let Some(tb) = runtime
        .get("turn_budget")
        .and_then(Value::as_object)
        .filter(|map| !map.is_empty())
    {
        view.turn_budget = Some(turn_budget_from_object(tb)?);
    }
    if let Some(dg) = runtime
        .get("context_degraded")
        .and_then(Value::as_object)
        .filter(|map| !map.is_empty())
    {
        view.context_degraded = Some(degraded_from_object(dg));
    }
    if let Some(deepthink) = runtime.get("deepthink").and_then(Value::as_object) {
        if let Some(enabled) = deepthink.get("enabled").and_then(Value::as_bool) {
            view.deepthink_enabled = enabled;
        }
        if let Some(max_seconds) = deepthink.get("max_seconds").and_then(Value::as_u64) {
            view.deepthink_max_seconds = max_seconds;
        }
        if let Some(slate_chars) = deepthink.get("slate_chars").and_then(Value::as_u64) {
            view.deepthink_slate_chars = slate_chars as usize;
        }
    }
    // S4: the injected `session._runtime["subagents"]` overlay (verbatim).
    if let Some(subagents) = runtime.get("subagents").and_then(Value::as_object) {
        for (handle, entry) in subagents {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            view.subagent_runtime.insert(
                handle.clone(),
                SubagentRuntimeEntry {
                    completed: entry
                        .get("completed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    error: entry
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    report_path: entry
                        .get("report_path")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                },
            );
        }
    }
    Ok(view)
}

/// Python `_slate_runtime` (`pager.py:618-703`): the budget line FIRST, the
/// degradation banner SECOND. Pure over the injected view; the view is the
/// ENGINE's published state (this module never derives a budget, C9).
pub fn slate_runtime_lines(runtime: &SlateRuntimeView) -> Vec<String> {
    runtime_lines(runtime, false)
}

pub(super) fn runtime_lines(runtime: &SlateRuntimeView, native: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(tb) = &runtime.turn_budget {
        let mut parts: Vec<String> = Vec::new();
        // h15 honesty wording when there is no hard cap this turn.
        if native && tb.steps == 0 {
            parts.push(format!("Auto (no total step cap), {} steps used", tb.step));
        } else if native {
            parts.push(format!(
                "{} steps remaining ({} used)",
                tb.steps.saturating_sub(tb.step),
                tb.step
            ));
        } else if tb.steps != 0 {
            parts.push(format!("{}/{} steps", tb.step, tb.steps));
        } else {
            parts.push(format!("{} steps so far (no hard cap this turn)", tb.step));
        }
        if tb.seconds != 0 {
            parts.push(format!("{}s left", tb.seconds_left));
        }
        if tb.requests_max != 0 {
            if native {
                parts.push(format!(
                    "{} requests remaining ({} used)",
                    tb.requests_max.saturating_sub(tb.requests),
                    tb.requests
                ));
            } else {
                parts.push(format!("{}/{} requests", tb.requests, tb.requests_max));
            }
        } else {
            parts.push(format!("{} requests used (no cap)", tb.requests));
        }
        if let Some(max) = tb.no_effect_max {
            // A zero counter can suggest the chat needs a side effect before
            // any work has even started. Keep the legacy rendering stable.
            if max != 0 && (!native || tb.no_effect > 0) {
                parts.push(format!(
                    "{}/{} steps without a verified effect",
                    tb.no_effect, max
                ));
            }
        }
        if tb.observed_requests > 0 {
            let cached = match tb.observed_cache_read_tokens {
                Some(count) => format!(", {count} cached"),
                None => String::new(),
            };
            let partial = if tb.observed_partial {
                " (partial coverage)"
            } else {
                ""
            };
            let in_disp = tb
                .observed_input_tokens
                .map_or_else(|| "?".to_owned(), |v| v.to_string());
            let out_disp = tb
                .observed_output_tokens
                .map_or_else(|| "?".to_owned(), |v| v.to_string());
            let scope = if native { "session usage: " } else { "" };
            parts.push(format!(
                "{scope}observed {in_disp} in tokens{cached} / {out_disp} out over {} requests{partial}",
                tb.observed_requests
            ));
        }
        // h41: plan staleness is visible from 5 steps; the warning fires at
        // `max(5, plan_stale_max * 2 // 3)` (integer floor division).
        if tb.steps_since_todo >= 5 {
            let warn_at = std::cmp::max(5, (tb.plan_stale_max * 2) / 3);
            let warn = if tb.steps_since_todo >= warn_at {
                " ⚠"
            } else {
                ""
            };
            let tool = if native { "" } else { "todo() " };
            parts.push(format!(
                "plan: {} steps since the last {tool}update{}",
                tb.steps_since_todo, warn
            ));
        }
        // Budget-pressure gauge: inclusive tiers, f64 in the oracle's order.
        let mut ratios: Vec<f64> = Vec::new();
        if tb.steps > 0 {
            let remaining = tb.steps.saturating_sub(tb.step);
            ratios.push(remaining as f64 / tb.steps as f64);
        }
        if tb.requests_max > 0 {
            let remaining = tb.requests_max.saturating_sub(tb.requests);
            ratios.push(remaining as f64 / tb.requests_max as f64);
        }
        // An idle streak can call for a change of approach without implying
        // the user configured a step limit. Keep the legacy gauge byte-exact.
        let remaining = [(tb.steps, tb.step), (tb.requests_max, tb.requests)]
            .into_iter()
            .filter(|(limit, _)| *limit > 0)
            .map(|(limit, used)| limit.saturating_sub(used))
            .min();
        let low_budget = ratios.iter().any(|ratio| *ratio <= 0.25);
        let no_eff_max = tb.no_effect_max.unwrap_or(40);
        if no_eff_max != 0 && tb.no_effect as f64 >= no_eff_max as f64 * 0.7 {
            ratios.push(0.15);
        } else if no_eff_max != 0 && tb.no_effect as f64 >= no_eff_max as f64 * 0.5 {
            ratios.push(0.25);
        }
        let pressure_alert = if ratios.is_empty() {
            ""
        } else {
            let min_ratio = ratios.iter().copied().fold(f64::INFINITY, f64::min);
            // A turn can reach this point after reading a lot and producing
            // nothing. Suggesting checks and a report would then end it with
            // the requested file still missing.
            if native && !low_budget && min_ratio <= 0.25 {
                " | pressure: repeated work without new evidence. Change approach or report the specific blocker"
            } else if native && min_ratio <= 0.15 {
                " | pressure: critical — the budget is nearly spent. If the requested file or answer does not exist yet, produce it now from what you have and mark what is missing. Check it only with what remains"
            } else if native && min_ratio <= 0.25 {
                " | pressure: high — most of the budget is spent. Produce what the user asked for before any further checks"
            } else if min_ratio <= 0.15 {
                " | pressure: critical — the budget is nearly spent; verification and a closing report fit what is left"
            } else if min_ratio <= 0.25 {
                " | pressure: high — most of the budget is spent; the remaining room fits verification and wrap-up best"
            } else {
                ""
            }
        };
        if native {
            // Include the current request. Never force a text-only response:
            // a last authorized action can be more useful than a promise.
            let pacing = match remaining {
                Some(1) => " Last opportunity. Give the answer now or use the remaining action if essential. Do not promise another step or claim unchecked results.",
                Some(2..=4) => " Each tool batch and the final reply need separate steps. Prioritize the requested result now, its essential check, then the reply.",
                _ => "",
            };
            lines.push(format!(
                "Current turn budget: {}{pressure_alert}. Earlier budget reports do not apply to this turn.{pacing}",
                parts.join(", ")
            ));
        } else {
            lines.push(format!(
                "budget: {}{} (verified effect = a write/edit or a passing test; todo/note do not count)",
                parts.join(", "),
                pressure_alert
            ));
        }
        if let Some(hint) = &tb.progress_hint {
            lines.push(hint.clone());
        }
    }
    if let Some(dg) = &runtime.context_degraded {
        let render = |value: Option<u64>| value.map_or_else(|| "?".to_owned(), |v| v.to_string());
        let rungs = dg
            .rungs
            .iter()
            .take(4)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "context: DEGRADED to fit the window ({} -> {} tokens, allowance {}); rungs: {rungs}. Older bodies are in scratch, the full journal is on disk — verify state instead of assuming an old step is visible.",
            render(dg.before),
            render(dg.after),
            render(dg.available)
        ));
    }
    lines
}

// ---------------------------------------------------------------------------
// S3: `_slate_deepthink` — the `<deep-phases>` volatile block
// ---------------------------------------------------------------------------

/// The journal vocabulary the DeepThink fold consumes (`deepthink.py:61-63`).
const DT_KINDS: [&str; 10] = [
    "dt_phase",
    "dt_candidate",
    "dt_probe",
    "dt_lemma",
    "dt_verify",
    "dt_score",
    "dt_route",
    "dt_diversify",
    "dt_critique",
    "dt_revise",
];

/// Python `isinstance(value, int)`: JSON integers count, BOOLEANS count
/// (`True -> 1`, `False -> 0`), floats do NOT. Negative ints are out of
/// contract (`u64` cannot represent them; the publisher never writes one).
fn py_int(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Bool(flag) => Some(u64::from(*flag)),
        Value::Number(number) => number.as_u64(),
        _ => None,
    }
}

/// Python `isinstance(round, int) and round >= 1`: bool counts, float does not.
fn py_round_counts(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_i64().is_some_and(|round| round >= 1),
        _ => false,
    }
}

/// The slate-relevant subset of `DtRun` (`deepthink.py:100-378`). The full run
/// model (sheet/evidence/lemmas/angles) is out of scope.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeepthinkRunView {
    /// `"frame"` when no non-empty `dt_phase.phase` was seen.
    pub phase: String,
    pub k: u64,
    /// `len(run.candidates)`: the number of distinct truthy cids.
    pub candidates: usize,
    /// `str(p.get("hypothesis") or p.get("cid") or "")` over every probe (a
    /// probe with neither contributes `""`, still one set member).
    pub probed_cids: HashSet<String>,
    pub candidates_unprobed: usize,
    pub probes_used: u64,
    pub probes_allowed: u64,
    pub seconds_allowed: u64,
    /// The FIRST `dt_phase.ts` that was truthy (0.0 = never set).
    pub opened_ts: f64,
    pub closed: bool,
    /// `"code"` unless a `dt_route` fixed a non-code domain.
    pub domain: String,
    pub effort: String,
    pub escalated: bool,
    pub rounds_used: usize,
    pub critique_unaddressed: usize,
    pub converged: bool,
}

/// The mutable fold state for one run (the raw critique/revise payloads are
/// needed to derive the counters, then dropped from the public view).
#[derive(Default)]
struct DtRunFold {
    phase: String,
    k: u64,
    candidates: HashSet<String>,
    probes_used: u64,
    probed_cids: HashSet<String>,
    probes_allowed: u64,
    seconds_allowed: u64,
    opened_ts: f64,
    closed: bool,
    domain: String,
    effort: String,
    escalated: bool,
    critiques: Vec<Value>,
    revisions: Vec<Value>,
    converged: bool,
}

impl DtRunFold {
    fn new() -> Self {
        Self {
            phase: "frame".to_owned(),
            domain: "code".to_owned(),
            ..Self::default()
        }
    }

    fn absorb(&mut self, event: &serde_json::Map<String, Value>) {
        match event.get("kind").and_then(Value::as_str).unwrap_or("") {
            "dt_phase" => {
                let phase = if event.get("phase").is_some_and(py_truthy) {
                    py_str(event.get("phase"))
                } else {
                    String::new()
                };
                if !phase.is_empty() {
                    self.phase = phase;
                }
                if let Some(value) = py_int(event.get("k")) {
                    self.k = value;
                }
                if let Some(value) = py_int(event.get("probes_allowed")) {
                    self.probes_allowed = value;
                }
                if let Some(value) = py_int(event.get("seconds_allowed")) {
                    self.seconds_allowed = value;
                }
                if self.opened_ts == 0.0 {
                    // `float(ev.get("ts") or 0.0)`: a falsy ts leaves the
                    // stamp unset so the NEXT phase may set it.
                    self.opened_ts = event
                        .get("ts")
                        .filter(|value| py_truthy(value))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                }
            }
            "dt_candidate" => {
                let cid = event.get("cid");
                if cid.is_some_and(py_truthy) {
                    self.candidates.insert(py_str(cid));
                }
            }
            "dt_probe" => {
                self.probes_used += 1;
                let hypothesis = event.get("hypothesis");
                let cid = event.get("cid");
                let chosen = if hypothesis.is_some_and(py_truthy) {
                    hypothesis
                } else if cid.is_some_and(py_truthy) {
                    cid
                } else {
                    None
                };
                self.probed_cids
                    .insert(chosen.map(|value| py_str(Some(value))).unwrap_or_default());
            }
            "dt_route" => {
                // FROZEN at open: the first non-code domain fixes domain/effort
                // (a later route can only escalate).
                if self.domain.is_empty() || self.domain == "code" {
                    let domain_value = event.get("domain");
                    let domain = if domain_value.is_some_and(py_truthy) {
                        py_str(domain_value)
                    } else {
                        String::new()
                    };
                    if !domain.is_empty() && domain != "code" {
                        self.domain = domain;
                        if event.get("effort").is_some_and(py_truthy) {
                            self.effort = py_str(event.get("effort"));
                        }
                    }
                }
                if event.get("escalated").is_some_and(py_truthy) {
                    self.escalated = true;
                }
                if event.get("action").and_then(Value::as_str) == Some("escalate") {
                    self.escalated = true;
                }
            }
            "dt_critique" => self.critiques.push(Value::Object(event.clone())),
            "dt_revise" => {
                self.revisions.push(Value::Object(event.clone()));
                // The LAST revision carrying a BOOLEAN `converged` wins.
                if let Some(Value::Bool(converged)) = event.get("converged") {
                    self.converged = *converged;
                }
            }
            "dt_score" => self.closed = true,
            _ => {}
        }
    }

    fn to_view(&self) -> DeepthinkRunView {
        let candidates_unprobed = self
            .candidates
            .iter()
            .filter(|cid| !self.probed_cids.contains(*cid))
            .count();
        let rounds_used = self
            .critiques
            .iter()
            .filter(
                |critique| matches!(critique.get("round"), Some(value) if py_round_counts(value)),
            )
            .count();
        let addressed: HashSet<String> = self
            .revisions
            .iter()
            .flat_map(|revision| match revision.get("addresses") {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| py_str(Some(item)))
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        let critique_unaddressed = self
            .critiques
            .iter()
            .filter(|critique| {
                if critique.get("orphan").is_some_and(py_truthy) {
                    return false;
                }
                let cid = if critique.get("id").is_some_and(py_truthy) {
                    py_str(critique.get("id"))
                } else {
                    String::new()
                };
                let status = if critique.get("status").is_some_and(py_truthy) {
                    py_str(critique.get("status"))
                } else {
                    String::new()
                };
                status == "no_round" || !addressed.contains(&cid)
            })
            .count();
        DeepthinkRunView {
            phase: self.phase.clone(),
            k: self.k,
            candidates: self.candidates.len(),
            probed_cids: self.probed_cids.clone(),
            candidates_unprobed,
            probes_used: self.probes_used,
            probes_allowed: self.probes_allowed,
            seconds_allowed: self.seconds_allowed,
            opened_ts: self.opened_ts,
            closed: self.closed,
            domain: self.domain.clone(),
            effort: self.effort.clone(),
            escalated: self.escalated,
            rounds_used,
            critique_unaddressed,
            converged: self.converged,
        }
    }
}

/// Python `DtRun.fold` subset (`deepthink.py:247-378`): runs in FIRST-SEEN
/// order; non-object events, unknown kinds and falsy `run` ids are skipped.
pub fn fold_deepthink_runs(events: &[Value]) -> Vec<DeepthinkRunView> {
    let mut runs: Vec<DtRunFold> = Vec::new();
    let mut order: Vec<String> = Vec::new();
    for event in events {
        let Some(object) = event.as_object() else {
            continue;
        };
        let kind = object.get("kind").and_then(Value::as_str).unwrap_or("");
        if !DT_KINDS.contains(&kind) {
            continue;
        }
        let run_value = object.get("run");
        let run_id = if run_value.is_some_and(py_truthy) {
            py_str(run_value)
        } else {
            String::new()
        };
        if run_id.is_empty() {
            continue;
        }
        let index = match order.iter().position(|existing| existing == &run_id) {
            Some(index) => index,
            None => {
                order.push(run_id);
                runs.push(DtRunFold::new());
                runs.len() - 1
            }
        };
        runs[index].absorb(object);
    }
    runs.iter().map(DtRunFold::to_view).collect()
}

/// Python `DtRun.elapsed_s()` with the injected clock.
fn run_elapsed_s(run: &DeepthinkRunView, now: f64) -> f64 {
    if run.opened_ts == 0.0 {
        0.0
    } else {
        (now - run.opened_ts).max(0.0)
    }
}

/// Python `DtRun.seconds_left()`: `int()` truncates toward zero, floor 0.
fn run_seconds_left(run: &DeepthinkRunView, now: f64) -> i64 {
    if run.seconds_allowed == 0 {
        return 0;
    }
    let raw = run.seconds_allowed as f64 - run_elapsed_s(run, now);
    (raw.trunc() as i64).max(0)
}

/// Python `DtRun.budget_exhausted()`: probes first, then time.
fn run_budget_exhausted(run: &DeepthinkRunView, now: f64) -> String {
    if run.probes_allowed != 0 && run.probes_used >= run.probes_allowed {
        return format!("probe budget {}/{}", run.probes_used, run.probes_allowed);
    }
    let elapsed = run_elapsed_s(run, now);
    if run.seconds_allowed != 0 && elapsed >= run.seconds_allowed as f64 {
        return format!("time budget {}s/{}s", elapsed as i64, run.seconds_allowed);
    }
    String::new()
}

/// The internal render seam: `Err` is swallowed to no section by the wrapper
/// (the Python `except Exception` analogue); it never panics.
fn render_deepthink_block(
    run: &DeepthinkRunView,
    runtime: &SlateRuntimeView,
    now: f64,
) -> Result<String, String> {
    if run.phase.is_empty() {
        return Ok(String::new());
    }
    if !now.is_finite() {
        // Out of contract: `AssemblySettings.now` is validated finite at the
        // assemble boundary and Python's `time.time()` is always finite.
        return Err("non-finite render clock".to_owned());
    }
    // `secs = int(tb.seconds_left or 0) if tb.seconds else (max_seconds or 0)`;
    // a zero turn value falls through to the run's own left; a zero
    // `seconds_allowed` disables the clamp.
    let mut secs: i64 = match &runtime.turn_budget {
        Some(tb) if tb.seconds != 0 => tb.seconds_left as i64,
        _ => runtime.deepthink_max_seconds as i64,
    };
    if run.seconds_allowed != 0 {
        let run_left = run_seconds_left(run, now);
        let base = if secs == 0 { run_left } else { secs };
        secs = base.min(run_left);
    }
    let seconds_left = secs.max(0) as u64;
    let mut exit_condition = match run.phase.as_str() {
        "frame" => "propose candidates".to_owned(),
        "imagine" => format!(
            "{} candidate(s) to reach the quota",
            run.k.saturating_sub(run.candidates as u64)
        ),
        "falsify" => format!(
            "{} candidate(s) without a settled probe",
            run.candidates_unprobed
        ),
        "verify" => "proof obligations per survivor".to_owned(),
        "close" => "closed".to_owned(),
        "diversify" => "write the draft, then revise(addresses=[], artifact=…)".to_owned(),
        "critique" => format!("{} critique(s) unaddressed", run.critique_unaddressed),
        "revise" => {
            if run.converged {
                "converged: verify and close".to_owned()
            } else {
                "critique passes or verify".to_owned()
            }
        }
        _ => String::new(),
    };
    // Text-domain spine: the replacement condition is `domain · effort ·
    // rounds`, and the ORIGINAL phase exit follows as a SECOND `exit:` line.
    if matches!(run.domain.as_str(), "analysis" | "writing" | "science") {
        let effort = if run.effort == "full" || run.escalated {
            "full"
        } else {
            "quick"
        };
        let mut text = format!("domain {} · effort {}", run.domain, effort);
        if run.escalated {
            text.push_str(" (escalated)");
        }
        text.push_str(&format!(" · rounds {}", run.rounds_used));
        if !exit_condition.is_empty() {
            text.push_str(&format!("\nexit: {exit_condition}"));
        }
        exit_condition = text;
    }
    // `dt_algos.slate_block` (`dt_algos.py:655-681`).
    let mut parts = vec![format!("phase: {}", run.phase)];
    if run.k != 0 {
        parts.push(format!("K={}", run.k));
    }
    if run.candidates > 0 {
        parts.push(format!("candidates={}", run.candidates));
    }
    parts.push(format!("probed={}", run.probed_cids.len()));
    parts.push(format!(
        "probes_left={}",
        run.probes_allowed.saturating_sub(run.probes_used)
    ));
    parts.push(format!("seconds_left={seconds_left}"));
    let mut body = parts.join(" · ");
    if !exit_condition.is_empty() {
        body.push_str(&format!("\nexit: {exit_condition}"));
    }
    let facts = run_budget_exhausted(run, now);
    if !facts.is_empty() {
        body.push_str(&format!("\nfacts: {facts}"));
    }
    let cap = runtime.deepthink_slate_chars;
    // STRICT `>` at `cap - 30`; the slice is `cap - 31` CODE POINTS + U+2026.
    if body.chars().count() > cap.saturating_sub(30) {
        body = body
            .chars()
            .take(cap.saturating_sub(31))
            .collect::<String>()
            + "…";
    }
    Ok(format!("<deep-phases>\n{body}\n</deep-phases>"))
}

/// Python `dt_algos.slate_block`: the block, or `""` on an internal error
/// (never a panic).
pub fn deepthink_slate_block(
    run: &DeepthinkRunView,
    runtime: &SlateRuntimeView,
    now: f64,
) -> String {
    render_deepthink_block(run, runtime, now).unwrap_or_default()
}

/// Python `_slate_deepthink` (`pager.py:706-721`): disabled / no open run /
/// empty phase / any internal error -> no section. The LAST OPEN run wins (a
/// later closed run must not mask an earlier open one).
pub fn slate_deepthink_lines(
    events: &[Value],
    runtime: &SlateRuntimeView,
    now: f64,
) -> Vec<String> {
    if !runtime.deepthink_enabled {
        return Vec::new();
    }
    let runs = fold_deepthink_runs(events);
    let Some(run) = runs.iter().rev().find(|run| !run.closed) else {
        return Vec::new();
    };
    // T11: the `deepthink_slate_block` wrapper IS the production seam (the
    // direct `render_deepthink_block` call left it dead). Its `Err -> ""`
    // contract is pinned by `deepthink_slate_block_wrapper_err_swallows_to_empty`.
    let block = deepthink_slate_block(run, runtime, now);
    if block.is_empty() {
        return Vec::new();
    }
    python_splitlines(&block)
}

// ---------------------------------------------------------------------------
// S4: `_slate_subagents` — the child registry + the in-keystone section
// (`pager.py:838-889`; the `_scan` half at `:554-602`, `:565-591`)
// ---------------------------------------------------------------------------

/// The child status. Python compares the STATUS STRING: only `"finished"` and
/// `"failed"` are ENDED; every other string (including `"pending"` or an
/// unknown value) renders as a RUNNING line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SubagentStatus {
    Running,
    Finished,
    Failed,
}

impl SubagentStatus {
    /// Python `str(info.get("status")) in ("finished", "failed")`.
    fn is_ended(&self) -> bool {
        matches!(self, SubagentStatus::Finished | SubagentStatus::Failed)
    }
}

/// One child in the registry. Mirrors the Python dict value
/// (`pager.py:565-586`): `status`, `task`, `report`, `spawn_n`, `ended_n`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubagentRecord {
    pub handle: String,
    pub status: SubagentStatus,
    /// `str(ev.get("task", ""))`: an ABSENT task is `""`, an explicit JSON
    /// `null` is the STRING `"None"` (Python `str(None)`).
    pub task: String,
    /// `info.get("report")`: `None` when the finish carried no `report_path`
    /// (D27 then omits the suffix entirely).
    pub report: Option<String>,
    /// Journal position of the spawn event (`int(ev.get("n") or 0)`).
    pub spawn_n: u64,
    /// Journal position of the finish event. `None` = never finished (still
    /// running, or completed only through the runtime overlay). A stored `0`
    /// behaves exactly like `None` in the window test (`ended_n or since`).
    pub ended_n: Option<u64>,
}

/// The live `session._runtime["subagents"]` overlay, injected at the boundary
/// (the pure layer never reads a session/global/env). It only ANNOTATES
/// handles the journal already knows: it never adds a handle, never sets
/// `ended_n` and never touches `task`/`spawn_n` (`pager.py:587-591`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SubagentRuntimeEntry {
    pub completed: bool,
    pub error: Option<String>,
    pub report_path: Option<String>,
}

/// The renderer caps (C9/G4: one calculator — `context_budget.rs`). The
/// defaults are the oracle's `MAX_ENDED`/task cap and the Rust section bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentCaps {
    pub max_ended: usize,
    pub task_chars: usize,
    pub section_chars: usize,
}

impl Default for SubagentCaps {
    fn default() -> Self {
        Self {
            max_ended: SUBAGENTS_MAX_ENDED,
            task_chars: SUBAGENT_TASK_CHARS,
            section_chars: SUBAGENT_SECTION_CHARS,
        }
    }
}

/// Python `str(task)[:70]` — a CHARACTER (code-point) slice, never bytes.
fn truncate_task(task: &str, task_chars: usize) -> String {
    task.chars().take(task_chars).collect()
}

/// The oracle's window test: `int(info.get("ended_n") or since) >= int(since
/// or 0)`. A missing/zero `ended_n` falls back to `since`, so such a child is
/// ALWAYS visible (the runtime-only child); a real `ended_n` must be at or
/// after the window.
fn ended_in_window(record: &SubagentRecord, since: u64) -> bool {
    match record.ended_n {
        Some(ended_n) if ended_n != 0 => ended_n >= since,
        _ => true,
    }
}

/// Partition the registry the way the oracle does: ENDED vs RUNNING, both in
/// lexicographic handle order (`sorted(subagents.items())`). `BTreeMap`
/// iteration already IS that order.
fn partition_subagents(
    records: &BTreeMap<String, SubagentRecord>,
) -> (Vec<&SubagentRecord>, Vec<&SubagentRecord>) {
    let mut running = Vec::new();
    let mut ended = Vec::new();
    for record in records.values() {
        if record.status.is_ended() {
            ended.push(record);
        } else {
            running.push(record);
        }
    }
    (running, ended)
}

/// The oracle's selection counts (telemetry): the number of entry lines the
/// renderer emits and the number of ENDED children it collapses into the
/// counter line. Shares the renderer's partition/window rules — never a second
/// copy of the formula.
pub fn subagent_selection_counts(
    records: &BTreeMap<String, SubagentRecord>,
    since: u64,
    caps: SubagentCaps,
) -> (usize, usize) {
    let (running, ended) = partition_subagents(records);
    let in_window = ended
        .iter()
        .filter(|record| ended_in_window(record, since))
        .count();
    let shown_ended = in_window.min(caps.max_ended);
    (
        running.len() + shown_ended,
        ended.len().saturating_sub(shown_ended),
    )
}

/// Port of `pager._scan`'s subagent half (`pager.py:565-591`): the journal
/// registry plus the optional runtime overlay.
///
/// The overlay is INJECTED (`None` = no overlay): the pure layer never reads a
/// session, a global or the environment.
pub fn scan_subagents(
    events: &[Value],
    runtime: Option<&BTreeMap<String, SubagentRuntimeEntry>>,
) -> BTreeMap<String, SubagentRecord> {
    let mut registry: BTreeMap<String, SubagentRecord> = BTreeMap::new();
    for event in events {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
        let handle = event.get("handle");
        match kind {
            // A spawn WITHOUT a truthy handle is ignored.
            "subagent_spawn" if handle.is_some_and(py_truthy) => {
                let handle = py_str(handle);
                registry.insert(
                    handle.clone(),
                    SubagentRecord {
                        handle,
                        status: SubagentStatus::Running,
                        task: match event.get("task") {
                            Some(value) => py_str(Some(value)),
                            None => String::new(),
                        },
                        report: None,
                        spawn_n: py_int(event.get("n")).unwrap_or(0),
                        ended_n: None,
                    },
                );
            }
            // A finish for an UNKNOWN handle is ignored.
            "subagent_finish" if handle.is_some_and(py_truthy) => {
                let handle = py_str(handle);
                let Some(record) = registry.get_mut(&handle) else {
                    continue;
                };
                record.status = if event.get("error").is_some_and(py_truthy) {
                    SubagentStatus::Failed
                } else {
                    SubagentStatus::Finished
                };
                record.report = py_report(event.get("report_path"));
                record.ended_n = Some(py_int(event.get("n")).unwrap_or(0));
            }
            _ => {}
        }
    }
    if let Some(overlay) = runtime {
        for (handle, entry) in overlay {
            // An overlay-only handle is ignored: it never joins the registry.
            if !entry.completed {
                continue;
            }
            let Some(record) = registry.get_mut(handle) else {
                continue;
            };
            record.status = if entry
                .error
                .as_deref()
                .is_some_and(|error| !error.is_empty())
            {
                SubagentStatus::Failed
            } else {
                SubagentStatus::Finished
            };
            record.report = entry.report_path.clone();
            // `ended_n` is NOT set by the overlay: a runtime-completed child
            // keeps its window visibility (the oracle's `ended_n or since`).
        }
    }
    registry
}

/// Python `info.get("report")`: `None` for a missing key or an explicit
/// `null`; a scalar is rendered with Python's `str()`.
fn py_report(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(value) => Some(py_str(Some(value))),
    }
}

/// Port of `pager._slate_subagents` (`pager.py:838-889`).
///
/// Returns `None` for an EMPTY registry (Python renders NO `subagents:`
/// header at all), else the rendered lines (header first), PLUS the number of
/// whole entry lines shed by the internal `SUBAGENT_SECTION_CHARS` bound
/// (0 = untouched). The caller turns a non-zero count into the announced gap
/// (`context_budget`: the bound is "announced with a census line and a gap,
/// never silent"); post-hoc S4-4.
///
/// C3: the census line is NOT appended here. The KEYSTONE is the ONE census
/// emitter because its X6(b) pop would otherwise destroy this line and
/// replace it with a count that omits the internal drops (the model saw
/// "4 earlier subagent lines not shown" while 11 were hidden). The caller
/// adds `internal_dropped + entry_drops` as the single in-block census.
///
/// Intentional differences (named, pinned by the fixtures):
/// - **D26**: Python's counter line ends with
///   `— subagent(action="status", handle="sub_N") if one matters`; there is no
///   subagent tool in the Rust surface, so the instruction is NOT rendered.
/// - **D27**: Python renders the literal `(report: None)` for a finished child
///   without a report; the Rust bytes OMIT the suffix entirely (honesty:
///   no report is not the string "None").
pub fn slate_subagents(
    records: &BTreeMap<String, SubagentRecord>,
    since: u64,
    caps: SubagentCaps,
) -> (Option<Vec<String>>, usize) {
    if records.is_empty() {
        return (None, 0);
    }
    let (running, mut ended) = partition_subagents(records);
    let mut lines = vec!["subagents:".to_owned()];
    for record in &running {
        let task = truncate_task(&record.task, caps.task_chars);
        lines.push(format!("  \u{2026} {}: running ({task})", record.handle));
    }
    // STABLE sort by `ended_n` DESC (ties keep the lexicographic handle order).
    ended.sort_by_key(|left| std::cmp::Reverse(ended_key(left)));
    let in_window: Vec<&SubagentRecord> = ended
        .iter()
        .copied()
        .filter(|record| ended_in_window(record, since))
        .collect();
    let shown = &in_window[..in_window.len().min(caps.max_ended)];
    for record in shown {
        let task = truncate_task(&record.task, caps.task_chars);
        match record.status {
            SubagentStatus::Finished => match &record.report {
                Some(report) => lines.push(format!(
                    "  \u{2713} {}: finished [{task}] (report: {report})",
                    record.handle
                )),
                // D27: no report -> no suffix (Python renders `(report: None)`).
                None => lines.push(format!("  \u{2713} {}: finished [{task}]", record.handle)),
            },
            _ => lines.push(format!("  \u{2717} {}: failed [{task}]", record.handle)),
        }
    }
    let hidden = ended.len().saturating_sub(shown.len());
    if hidden > 0 {
        let failed = hidden_failed_count(&ended, shown);
        // D26: no absent-tool instruction.
        lines.push(format!(
            "  \u{00b7} {hidden} earlier ended not shown ({failed} failed)"
        ));
    }
    let dropped = bound_subagent_section(&mut lines, caps.section_chars);
    (Some(lines), dropped)
}

/// The sort key: `int(info.get("ended_n") or 0)`.
fn ended_key(record: &SubagentRecord) -> u64 {
    record.ended_n.unwrap_or(0)
}

/// The failed count over the HIDDEN children only.
fn hidden_failed_count(ended: &[&SubagentRecord], shown: &[&SubagentRecord]) -> usize {
    let shown_handles: HashSet<&str> = shown.iter().map(|record| record.handle.as_str()).collect();
    ended
        .iter()
        .filter(|record| {
            !shown_handles.contains(record.handle.as_str())
                && record.status == SubagentStatus::Failed
        })
        .count()
}

/// The in-block announcement for the section bound: whole lines only. Emitted
/// by the KEYSTONE, which owns the single census (C3).
pub(crate) fn subagent_census_line(dropped: usize) -> String {
    format!("  \u{00b7} {dropped} earlier subagent lines not shown")
}

/// True iff `line` is a rendered ENTRY line (running / finished / failed),
/// never the `subagents:` header and never a counter/census line
/// (`  · ...`). X6(b) may only pop entries: destroying the oracle's
/// `· K earlier ended not shown (F failed)` counter or the census would make
/// the model-visible section lie (C3 / verdict missed-defect 3).
pub(crate) fn is_subagent_entry_line(line: &str) -> bool {
    line.starts_with("  \u{2026} ")
        || line.starts_with("  \u{2713} ")
        || line.starts_with("  \u{2717} ")
}

/// X6(b) internal bound: whole subagent lines are trimmed from the END until
/// the joined section (including the census line the KEYSTONE will emit)
/// fits `cap` CHARACTERS. Never cuts characters and never drops the
/// `subagents:` header while an entry line remains. Returns the number of
/// lines dropped (0 = untouched). The census is RESERVED here but NOT
/// appended (C3: the keystone emits the one combined census).
pub fn bound_subagent_section(lines: &mut Vec<String>, cap: usize) -> usize {
    let mut dropped = 0_usize;
    loop {
        // The census line is joined with the surviving lines by one '\n'.
        let census_chars = if dropped == 0 {
            0
        } else {
            subagent_census_line(dropped).chars().count() + 1
        };
        let section_chars = lines.iter().map(|line| line.chars().count()).sum::<usize>()
            + lines.len().saturating_sub(1);
        if section_chars + census_chars <= cap || lines.len() <= 1 {
            break;
        }
        lines.pop();
        dropped += 1;
    }
    dropped
}

/// The relevance-window lower bound for the slate's own sections
/// (`pager._relevance_since`, `pager.py:808-835`; `workstate.py:1373-1390`):
/// `min(objective_ev, max(0, watermark - recent_events_cap))`.
///
/// This WRAPS the ONE formula (`workstate_render::relevance_since`) — the
/// arithmetic is not duplicated here. Event-number anchored, never a clock.
pub fn relevance_since(state: &TaskProjection, recent_events_cap: u64) -> u64 {
    super::workstate_render::relevance_since(state, recent_events_cap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_journal::NativeEvent;
    use serde_json::json;

    /// Probe-only JSON events -> native events (dense `seq` by position), the
    /// same translation the journal probe applies.
    fn native_events(events: &[Value]) -> Vec<NativeEvent> {
        events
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
                    event_id: format!("probe-{seq}"),
                    ts: 0.0,
                    kind,
                    payload,
                    legacy: None,
                    extra: serde_json::Map::new(),
                }
            })
            .collect()
    }

    const OBJECTIVE_FX: &str =
        include_str!("../../../../fixtures/context-memory/slate_legacy_1_v1/objective.json");
    const PLAN_FX: &str =
        include_str!("../../../../fixtures/context-memory/slate_legacy_1_v1/plan.json");

    fn load(raw: &str) -> Value {
        serde_json::from_str(raw).unwrap()
    }

    fn lines_of(case: &Value) -> Vec<String> {
        case["output_lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect()
    }

    fn plan_case<'a>(fixture: &'a Value, name: &str) -> &'a Value {
        fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap_or_else(|| panic!("fixture case {name} missing"))
    }

    /// Build the event slice a `_slate_plan` fixture case represents: the last
    /// todo/note events plus any spawned subagent handles.
    fn plan_scan(case: &Value) -> SlateScan {
        let mut events = vec![json!({"n": 0, "kind": "objective", "text": "objective"})];
        if let Some(todo) = case.get("todo") {
            if !todo.is_null() {
                events.push(json!({"n": 1, "kind": "todo", "items": todo.clone()}));
            }
        }
        if let Some(subagents) = case["subagents"].as_array() {
            for (index, handle) in subagents.iter().enumerate() {
                events.push(json!({
                    "n": 2 + index as u64,
                    "kind": "subagent_spawn",
                    "handle": handle.clone()
                }));
            }
        }
        if let Some(notes) = case["notes"].as_array() {
            if !notes.is_empty() {
                events.push(json!({"n": 20, "kind": "note", "items": Value::Array(notes.clone())}));
            }
        }
        scan_slate_inputs(&events)
    }

    // Report test 1. Every objective case, direct or `_scan`-produced, must be
    // byte-identical. Non-vacuity: the 400/401 pair (off-by-one), `single_space`
    // (trim-based truthiness), `unicode_multibyte` (byte slicing).
    #[test]
    fn slate_objective_matches_oracle() {
        let fixture = load(OBJECTIVE_FX);
        let mut checked = 0_usize;
        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let expected = lines_of(case);
            if let Some(events) = case.get("events") {
                let scan = scan_slate_inputs(events.as_array().unwrap());
                assert_eq!(
                    scan.objective,
                    case["scan_objective"].as_str().unwrap(),
                    "scan objective for {name}"
                );
                assert_eq!(slate_objective(&scan.objective), expected, "case {name}");
                assert_eq!(
                    serde_json::to_value(&scan.todo_items).unwrap(),
                    case["scan_todo"],
                    "scan todo for {name}"
                );
                assert_eq!(
                    Value::Array(scan.note_items.clone()),
                    case["scan_notes"],
                    "scan notes for {name}"
                );
                let handles = case["scan_subagents"].as_array().unwrap();
                assert_eq!(
                    scan.subagents_present,
                    !handles.is_empty(),
                    "scan subagent presence for {name}"
                );
            } else {
                let input = case.get("input").and_then(Value::as_str).unwrap_or("");
                assert_eq!(slate_objective(input), expected, "case {name}");
            }
            checked += 1;
        }
        assert_eq!(checked, 19, "every objective fixture case is executed");
        // T14: the fixture's objective events carry no todo/note/subagent, so
        // the per-scan assertions above would pin only empty shapes. This
        // synthetic case gives the scan assertions teeth.
        let mixed = vec![
            json!({"n": 0, "kind": "objective", "text": "ship it"}),
            json!({"n": 1, "kind": "todo", "items": [{"status": "active", "text": "a"}]}),
            json!({"n": 2, "kind": "note", "items": [{"id": "rt1", "text": "found"}]}),
            json!({"n": 3, "kind": "subagent_spawn", "handle": "sub_1"}),
        ];
        let scan = scan_slate_inputs(&mixed);
        assert_eq!(scan.objective, "ship it");
        assert_eq!(scan.todo_items.as_deref().map(<[Value]>::len), Some(1));
        assert!(scan.todo_present);
        assert_eq!(scan.note_items.len(), 1);
        assert!(scan.subagents_present);
    }

    // Report test 2. `_scan` keeps a whitespace-only objective VERBATIM (only
    // `""` falls through to the user text, which is stripped).
    #[test]
    fn scan_objective_whitespace_is_kept_verbatim() {
        let events = vec![
            json!({"n": 0, "kind": "objective", "text": "   "}),
            json!({"n": 1, "kind": "user", "text": "hello"}),
        ];
        let scan = scan_slate_inputs(&events);
        assert_eq!(scan.objective, "   ");
        assert_eq!(
            slate_objective(&scan.objective),
            vec!["objective:    ".to_owned()]
        );
        let fallthrough = vec![
            json!({"n": 0, "kind": "objective", "text": ""}),
            json!({"n": 1, "kind": "user", "text": "  hello  "}),
        ];
        assert_eq!(scan_slate_inputs(&fallthrough).objective, "hello");
        // A null objective text is narrowed to "" and takes the same fallback.
        let null = vec![
            json!({"n": 0, "kind": "objective", "text": null}),
            json!({"n": 1, "kind": "user", "text": "u"}),
        ];
        assert_eq!(scan_slate_inputs(&null).objective, "u");
    }

    // Report test 16. Marks, 1-based numbering, empty/null todo fallback, and
    // subagents-present suppression. Non-vacuity: numbering must not start at
    // 0; a non-empty todo must REPLACE the fallback.
    #[test]
    fn slate_plan_marks_numbering_fallback() {
        let fixture = load(PLAN_FX);
        let mut checked = 0_usize;
        let mut raises = 0_usize;
        for case in fixture["cases"].as_array().unwrap() {
            if case.get("raises").is_some() {
                raises += 1;
                continue;
            }
            let name = case["name"].as_str().unwrap();
            let scan = plan_scan(case);
            assert_eq!(slate_plan_lines(&scan), lines_of(case), "case {name}");
            checked += 1;
        }
        // T14: a case census, never a silent skip.
        assert_eq!(checked, 11, "11 oracle plan cases are executed");
        assert_eq!(
            raises, 3,
            "3 Python-crash narrowings are asserted separately"
        );
        assert_eq!(
            checked + raises,
            14,
            "every plan fixture case is accounted for"
        );
    }

    // Report test 17. `str()`-style scalar rendering for todo text: missing ->
    // "", null -> None, 0/False/7/True/1.5, multiline preserved. Non-vacuous
    // against str-vs-"" conflations.
    #[test]
    fn slate_plan_py_str_scalars() {
        let fixture = load(PLAN_FX);
        let case = plan_case(&fixture, "text_variants");
        let scan = plan_scan(case);
        assert!(scan.todo_present);
        assert_eq!(slate_plan_lines(&scan), lines_of(case));
        assert_eq!(
            slate_plan_lines(&scan)[1..],
            [
                "   1. ".to_owned(),
                "   2. None".to_owned(),
                "   3. 0".to_owned(),
                "   4. False".to_owned(),
                "   5. 7".to_owned(),
                "   6. ".to_owned(),
                "   7. True".to_owned(),
                "   8. 1.5".to_owned(),
            ]
        );
    }

    // Report test 18. The notes block is INDEPENDENT of todo: it renders after
    // the fallback (F4c fix), after a todo block, and never for a note event
    // that carries only `text=`. id missing/null renders `None`.
    #[test]
    fn slate_plan_notes_block() {
        let fixture = load(PLAN_FX);
        let notes_only = plan_case(&fixture, "notes_only");
        assert_eq!(
            slate_plan_lines(&plan_scan(notes_only)),
            vec![
                SLATE_EMPTY_PLAN_LINE.to_owned(),
                "notes (durable findings — do NOT re-derive these):".to_owned(),
                " rt1. found X".to_owned(),
            ],
            "fallback THEN notes"
        );
        let both = plan_case(&fixture, "todo_and_notes");
        assert_eq!(slate_plan_lines(&plan_scan(both)), lines_of(both));
        let ids = plan_case(&fixture, "notes_id_variants");
        assert_eq!(slate_plan_lines(&plan_scan(ids)), lines_of(ids));
        // A note event with `text=` and no `items` contributes NOTHING.
        let text_only = vec![
            json!({"n": 0, "kind": "objective", "text": "o"}),
            json!({"n": 1, "kind": "note", "text": "tool completion text"}),
        ];
        assert_eq!(
            slate_plan_lines(&scan_slate_inputs(&text_only)),
            vec![SLATE_EMPTY_PLAN_LINE.to_owned()]
        );
    }

    // Documented narrowing (report §5.4): malformed todo/note shapes are
    // SKIPPED and counted, never a panic. Python raises AttributeError. T6:
    // the EXACT narrowed bytes are pinned for all three cases (the fixture has
    // no oracle bytes — Python crashed — so the documented Rust contract is
    // the golden): the fallback line, and NEVER a notes header with zero
    // entries (the header gate is `renderable_notes`, not `note_items`).
    #[test]
    fn slate_plan_malformed_items_are_skipped_and_announced() {
        let fixture = load(PLAN_FX);
        for name in [
            "malformed_todo_dict",
            "malformed_todo_items_strings",
            "malformed_notes_items_strings",
        ] {
            let case = plan_case(&fixture, name);
            assert!(case.get("raises").is_some(), "{name} is a Python crash");
            let scan = plan_scan(case);
            assert_eq!(scan.malformed_items, 1, "malformed count for {name}");
            // Rendering is fail-open: no panic, no fabricated entry line.
            let lines = slate_plan_lines(&scan);
            assert!(
                !lines.iter().any(|line| line.contains("just a string")),
                "no malformed entry may be rendered: {name}"
            );
            assert_eq!(
                lines,
                vec![SLATE_EMPTY_PLAN_LINE.to_owned()],
                "exact narrowed bytes for {name}"
            );
            assert!(
                !lines
                    .iter()
                    .any(|line| line.starts_with("notes (durable findings")),
                "a zero-entry notes header must never render: {name}"
            );
        }
        // A truthy todo whose only entries are malformed has no renderable
        // item: the fallback line is emitted (Python would have crashed).
        let case = plan_case(&fixture, "malformed_todo_items_strings");
        assert_eq!(
            slate_plan_lines(&plan_scan(case)),
            vec![SLATE_EMPTY_PLAN_LINE.to_owned()]
        );
    }

    // E7: `_scan` is LAST-WINS over every field, so a SUPERSEDED malformed
    // todo must not announce against the clean plan that actually renders.
    // Before the fix the count accumulated over every todo event and the
    // telemetry contradicted the rendered content.
    #[test]
    fn scan_malformed_count_is_last_wins_over_superseded_todos() {
        let events = vec![
            json!({"n": 0, "kind": "objective", "text": "o"}),
            json!({"n": 1, "kind": "todo", "items": ["just a string"]}),
            json!({"n": 2, "kind": "todo", "items": [{"status": "pending", "text": "ok"}]}),
        ];
        let scan = scan_slate_inputs(&events);
        assert_eq!(
            scan.malformed_items, 0,
            "the superseded malformed plan is not counted"
        );
        assert_eq!(
            slate_plan_lines(&scan),
            vec!["todo:".to_owned(), "   1. ok".to_owned()]
        );
        // The reverse order: a LATER malformed todo still wins and is counted.
        let later = vec![
            json!({"n": 0, "kind": "objective", "text": "o"}),
            json!({"n": 1, "kind": "todo", "items": [{"status": "pending", "text": "ok"}]}),
            json!({"n": 2, "kind": "todo", "items": ["just a string"]}),
        ];
        let scan = scan_slate_inputs(&later);
        assert_eq!(scan.malformed_items, 1);
        assert_eq!(
            slate_plan_lines(&scan),
            vec![SLATE_EMPTY_PLAN_LINE.to_owned()]
        );
    }

    // Report test 19 (D11). Python `if typed:` — ONLY the empty string falls
    // back. Whitespace renders verbatim after `python_splitlines` (trailing
    // boundaries dropped, \v a boundary). `.lines()`/verbatim embedding fails.
    #[test]
    fn keystone_typed_truthiness_not_trim() {
        let cases = [
            (" ", "<work-state>\n \n</work-state>"),
            ("\n\n", "<work-state>\n\n\n</work-state>"),
            ("\n", "<work-state>\n\n</work-state>"),
            ("a\u{0b}b", "<work-state>\na\nb\n</work-state>"),
            ("a\n", "<work-state>\na\n</work-state>"),
            ("a\r\n", "<work-state>\na\n</work-state>"),
            ("a\r", "<work-state>\na\n</work-state>"),
        ];
        for (typed, expected) in cases {
            let segments = compose_keystone_lines(typed, &[SLATE_EMPTY_PLAN_LINE.to_owned()], &[]);
            assert_eq!(keystone_block(&segments), expected, "typed {typed:?}");
        }
        // Whitespace-only typed bodies are TRUTHY: the fallback is suppressed.
        let whitespace = compose_keystone_lines(" ", &[SLATE_EMPTY_PLAN_LINE.to_owned()], &[]);
        assert!(!whitespace.iter().any(|line| line == SLATE_EMPTY_PLAN_LINE));
        // Only the empty string takes the plan/fallback branch.
        let empty = compose_keystone_lines("", &[SLATE_EMPTY_PLAN_LINE.to_owned()], &[]);
        assert_eq!(empty, vec![SLATE_EMPTY_PLAN_LINE.to_owned()]);
        assert_eq!(
            keystone_block(&empty),
            format!("<work-state>\n{SLATE_EMPTY_PLAN_LINE}\n</work-state>")
        );
        // An EMPTY BODY renders adjacent tags, never a blank line between them.
        assert_eq!(keystone_block(&[]), "<work-state>\n</work-state>");
        // The typed body is never embedded verbatim: a trailing boundary is
        // dropped by Python splitlines.
        let typed = compose_keystone_lines("next: a\n", &[], &[]);
        assert_eq!(typed, vec!["next: a".to_owned()]);
        assert!(!typed.iter().any(|line| line.ends_with('\n')));
    }

    // Post-hoc S2-F2 caller contract: an UNGUARDED `python_splitlines("")`
    // (the S3 `block.splitlines() if block else []` shape) must yield NO
    // lines — an empty typed/deepthink body renders adjacent tags, never a
    // phantom blank line between them.
    #[test]
    fn python_splitlines_empty_emits_no_blank_line_for_unguarded_callers() {
        let lines = python_splitlines("");
        assert_eq!(
            lines,
            Vec::<String>::new(),
            "unguarded callers must see [], not [\"\"]"
        );
        assert_eq!(
            keystone_block(&python_splitlines("")),
            "<work-state>\n</work-state>"
        );
    }

    // Partial report test 23 (ordering seam): the S3 fixed runtime/deepthink
    // lines FOLLOW the typed-or-plan body in both branches. The fixed lines
    // are empty in S2, so this pins the seam the next slice appends to.
    #[test]
    fn keystone_fixed_lines_follow_the_body() {
        let plan = vec!["todo:".to_owned(), "   1. a".to_owned()];
        let fixed = vec!["budget: 3/20 steps".to_owned()];
        let planned = compose_keystone_lines("", &plan, &fixed);
        assert_eq!(
            planned,
            vec![
                "todo:".to_owned(),
                "   1. a".to_owned(),
                "budget: 3/20 steps".to_owned()
            ],
            "fixed lines follow the plan body"
        );
        let typed = compose_keystone_lines("next:\n - a", &plan, &fixed);
        assert_eq!(
            typed,
            vec![
                "next:".to_owned(),
                " - a".to_owned(),
                "budget: 3/20 steps".to_owned()
            ],
            "fixed lines follow the typed body and the plan stays suppressed"
        );
    }

    /// T8: panic-safe process-env restore. Cargo runs the unit tests in
    /// parallel THREADS of one process, so a leaked `KEPIK_DEEPTHINK*` value is
    /// visible to every other test; the guard restores the previous value on
    /// Drop, including when an assertion unwinds.
    struct EnvGuard {
        key: &'static str,
        previous: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, previous }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    // T8: the Drop guard restores the env even when the test body unwinds.
    // Mutating the Drop body to a no-op (or to the success-path-only
    // `remove_var`) leaks the value and fails this test.
    #[test]
    fn env_guard_restores_after_unwind() {
        std::env::remove_var("KEPIK_TEST_ENV_GUARD");
        let unwound = std::panic::catch_unwind(|| {
            let _guard = EnvGuard::set("KEPIK_TEST_ENV_GUARD", "leaked");
            assert_eq!(
                std::env::var("KEPIK_TEST_ENV_GUARD").as_deref(),
                Ok("leaked")
            );
            panic!("forced unwind: the guard must still restore");
        });
        assert!(unwound.is_err(), "the inner panic unwinds");
        assert!(
            std::env::var_os("KEPIK_TEST_ENV_GUARD").is_none(),
            "Drop restored the pre-test absence after the unwind"
        );
    }

    // T8: the boundary resolver maps every `KEPIK_DEEPTHINK*` flag into the
    // injected view. The fixture records env as JSON; the pure layer never
    // reads the process env, so this resolver IS the boundary seam.
    #[test]
    fn deepthink_env_flags_resolve_into_the_injected_view() {
        let case = json!({
            "env": {
                "KEPIK_DEEPTHINK": "0",
                "KEPIK_DEEPTHINK_MODE": "off",
                "KEPIK_DEEPTHINK_MAX_SECONDS": "120",
                "KEPIK_DEEPTHINK_SLATE_CHARS": "80"
            }
        });
        let view = deepthink_case_view(&case).unwrap();
        assert!(!view.deepthink_enabled, "KEPIK_DEEPTHINK=0 disables");
        assert_eq!(view.deepthink_max_seconds, 120);
        assert_eq!(view.deepthink_slate_chars, 80);
        let mode_off = json!({"env": {"KEPIK_DEEPTHINK_MODE": "off"}});
        assert!(!deepthink_case_view(&mode_off).unwrap().deepthink_enabled);
        let enabled = json!({"env": {"KEPIK_DEEPTHINK": "1", "KEPIK_DEEPTHINK_MODE": "on"}});
        let view = deepthink_case_view(&enabled).unwrap();
        assert!(view.deepthink_enabled);
        assert_eq!(view.deepthink_max_seconds, 600, "default preserved");
        assert_eq!(view.deepthink_slate_chars, 420, "default preserved");
        // Non-numeric env values are ignored, never a panic.
        let garbage = json!({"env": {
            "KEPIK_DEEPTHINK_MAX_SECONDS": "soon",
            "KEPIK_DEEPTHINK_SLATE_CHARS": ""
        }});
        let view = deepthink_case_view(&garbage).unwrap();
        assert_eq!(view.deepthink_max_seconds, 600);
        assert_eq!(view.deepthink_slate_chars, 420);
    }

    // Report test 27 (S2 + S3). The pure module reads no environment, no
    // clock and never mutates its inputs: the same event slice composes the
    // same bytes twice and the slice is unchanged. S3 extends this to the
    // injected runtime/deepthink views and the render clock: the process env
    // is set to the DISABLED/1-second values and the injected values must
    // still win (the module never reads env). T8: the env values are installed
    // through Drop guards, so an assertion panic can never leak them into a
    // concurrently running test.
    #[test]
    fn slate_purity_no_env_no_clock() {
        let events = vec![
            json!({"n": 0, "kind": "objective", "text": "make fold abort safe"}),
            json!({"n": 1, "kind": "todo", "items": [
                {"status": "done", "text": "a"},
                {"status": "active", "text": "b"}
            ]}),
            json!({"n": 2, "kind": "note", "items": [{"id": "rt1", "text": "found X"}]}),
            json!({"n": 3, "kind": "subagent_spawn", "handle": "sub_1", "task": "read"}),
        ];
        let before = serde_json::to_string(&events).unwrap();
        let first_scan = scan_slate_inputs(&events);
        let second_scan = scan_slate_inputs(&events);
        assert_eq!(first_scan, second_scan, "scan is deterministic");
        let first = slate_plan_lines(&first_scan);
        let second = slate_plan_lines(&second_scan);
        assert_eq!(first, second, "plan composition is deterministic");
        assert_eq!(
            serde_json::to_string(&events).unwrap(),
            before,
            "the events slice is never mutated"
        );
        assert_eq!(
            slate_objective(&first_scan.objective),
            slate_objective(&second_scan.objective)
        );
        let typed = "next:\n - a";
        assert_eq!(
            compose_keystone_lines(typed, &first, &[]),
            compose_keystone_lines(typed, &second, &[])
        );

        // S3: env set to the disabled / 1-second values; injected values win.
        let _deepthink_guard = EnvGuard::set("KEPIK_DEEPTHINK", "0");
        let _seconds_guard = EnvGuard::set("KEPIK_DEEPTHINK_MAX_SECONDS", "1");
        let runtime = SlateRuntimeView {
            turn_budget: Some(TurnBudgetView {
                steps: 20,
                step: 3,
                seconds: 300,
                seconds_left: 250,
                requests: 2,
                requests_max: 30,
                ..TurnBudgetView::default()
            }),
            deepthink_enabled: true,
            deepthink_max_seconds: 600,
            deepthink_slate_chars: 420,
            ..SlateRuntimeView::default()
        };
        let dt_events = vec![
            json!({"n": 0, "kind": "objective", "text": "o"}),
            json!({"n": 2, "kind": "dt_phase", "run": "r1", "phase": "frame",
                   "task": "prove it", "ts": 1799999990.0}),
        ];
        let dt_before = serde_json::to_string(&dt_events).unwrap();
        let runtime_first = slate_runtime_lines(&runtime);
        let runtime_second = slate_runtime_lines(&runtime);
        assert_eq!(
            runtime_first, runtime_second,
            "runtime render is deterministic"
        );
        let deep_first = slate_deepthink_lines(&dt_events, &runtime, 1_800_000_000.0);
        let deep_second = slate_deepthink_lines(&dt_events, &runtime, 1_800_000_000.0);
        assert_eq!(deep_first, deep_second, "deepthink render is deterministic");
        assert!(
            deep_first.iter().any(|line| line.contains("seconds_left=250")),
            "the INJECTED turn-budget seconds win over KEPIK_DEEPTHINK_MAX_SECONDS=1: {deep_first:?}"
        );
        assert!(
            !deep_first.is_empty(),
            "the INJECTED deepthink_enabled=true wins over KEPIK_DEEPTHINK=0"
        );
        assert_eq!(
            serde_json::to_string(&dt_events).unwrap(),
            dt_before,
            "the deepthink event slice is never mutated"
        );
        // The Drop guards restore the env at scope exit (T8).
    }

    #[test]
    fn budget_line_renders_observed_usage_only_when_present() {
        let runtime = SlateRuntimeView {
            turn_budget: Some(TurnBudgetView {
                steps: 20,
                step: 3,
                requests: 2,
                requests_max: 30,
                observed_input_tokens: Some(120_000),
                observed_cache_read_tokens: Some(45_000),
                observed_output_tokens: Some(900),
                observed_requests: 4,
                observed_partial: true,
                ..TurnBudgetView::default()
            }),
            ..SlateRuntimeView::default()
        };
        let lines = slate_runtime_lines(&runtime);
        assert!(
            lines.iter().any(|line| {
                line.contains("observed 120000 in tokens, 45000 cached / 900 out over 4 requests (partial coverage)")
            }),
            "{lines:?}"
        );
        // Dimensions never reported render as `?`, never as observed 0.
        let unknown_dims = SlateRuntimeView {
            turn_budget: Some(TurnBudgetView {
                steps: 20,
                step: 3,
                observed_requests: 2,
                ..TurnBudgetView::default()
            }),
            ..SlateRuntimeView::default()
        };
        let unknown_lines = slate_runtime_lines(&unknown_dims);
        assert!(
            unknown_lines
                .iter()
                .any(|line| line.contains("observed ? in tokens / ? out over 2 requests")),
            "{unknown_lines:?}"
        );
        // Zero observed requests keeps the legacy line byte-identical.
        let legacy = SlateRuntimeView {
            turn_budget: Some(TurnBudgetView {
                steps: 20,
                step: 3,
                ..TurnBudgetView::default()
            }),
            ..SlateRuntimeView::default()
        };
        let legacy_lines = slate_runtime_lines(&legacy);
        assert!(
            !legacy_lines.iter().any(|line| line.contains("observed")),
            "{legacy_lines:?}"
        );
    }

    // ---- S3: runtime + deepthink section fixtures -------------------------

    const RUNTIME_FX: &str =
        include_str!("../../../../fixtures/context-memory/slate_legacy_1_v1/runtime.json");
    const DEEPTHINK_FX: &str =
        include_str!("../../../../fixtures/context-memory/slate_legacy_1_v1/deepthink.json");

    fn fixture_case<'a>(fixture: &'a Value, name: &str) -> &'a Value {
        fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap_or_else(|| panic!("fixture case {name} missing"))
    }

    /// Test-only parser for the oracle's Python `repr()` strings: the section
    /// fixtures store `runtime` as a repr (not JSON) and rewriting them would
    /// break the byte-copy hashes. Shapes are exactly what the probe emitted:
    /// None/True/False, ints, floats, single-quoted strings, lists, dicts.
    struct PyRepr {
        chars: Vec<char>,
        pos: usize,
    }

    impl PyRepr {
        fn new(text: &str) -> Self {
            Self {
                chars: text.chars().collect(),
                pos: 0,
            }
        }

        fn skip_ws(&mut self) {
            while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
                self.pos += 1;
            }
        }

        fn peek(&self) -> Option<char> {
            self.chars.get(self.pos).copied()
        }

        fn value(&mut self) -> Result<Value, String> {
            self.skip_ws();
            match self.peek().ok_or("unexpected end of repr")? {
                '\'' | '"' => self.string(),
                '[' => self.list(),
                '{' => self.dict(),
                _ => self.atom(),
            }
        }

        fn string(&mut self) -> Result<Value, String> {
            let quote = self.chars[self.pos];
            self.pos += 1;
            let mut out = String::new();
            while let Some(c) = self.peek() {
                self.pos += 1;
                if c == quote {
                    return Ok(Value::String(out));
                }
                if c == '\\' {
                    let escaped = self.peek().ok_or("bad escape")?;
                    self.pos += 1;
                    out.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        other => other,
                    });
                } else {
                    out.push(c);
                }
            }
            Err("unterminated string".into())
        }

        fn list(&mut self) -> Result<Value, String> {
            self.pos += 1;
            let mut out = Vec::new();
            self.skip_ws();
            if self.peek() == Some(']') {
                self.pos += 1;
                return Ok(Value::Array(out));
            }
            loop {
                out.push(self.value()?);
                self.skip_ws();
                match self.peek() {
                    Some(',') => self.pos += 1,
                    Some(']') => {
                        self.pos += 1;
                        return Ok(Value::Array(out));
                    }
                    _ => return Err("bad list".into()),
                }
            }
        }

        fn dict(&mut self) -> Result<Value, String> {
            self.pos += 1;
            let mut map = serde_json::Map::new();
            self.skip_ws();
            if self.peek() == Some('}') {
                self.pos += 1;
                return Ok(Value::Object(map));
            }
            loop {
                self.skip_ws();
                let key = match self.value()? {
                    Value::String(key) => key,
                    _ => return Err("non-string dict key".into()),
                };
                self.skip_ws();
                if self.peek() != Some(':') {
                    return Err("missing colon".into());
                }
                self.pos += 1;
                let value = self.value()?;
                map.insert(key, value);
                self.skip_ws();
                match self.peek() {
                    Some(',') => self.pos += 1,
                    Some('}') => {
                        self.pos += 1;
                        return Ok(Value::Object(map));
                    }
                    _ => return Err("bad dict".into()),
                }
            }
        }

        fn atom(&mut self) -> Result<Value, String> {
            let start = self.pos;
            while let Some(c) = self.peek() {
                if c == ',' || c == '}' || c == ']' || c == ')' || c.is_whitespace() {
                    break;
                }
                self.pos += 1;
            }
            let token: String = self.chars[start..self.pos].iter().collect();
            match token.as_str() {
                "None" => Ok(Value::Null),
                "True" => Ok(Value::Bool(true)),
                "False" => Ok(Value::Bool(false)),
                _ => {
                    if let Ok(int) = token.parse::<i64>() {
                        Ok(Value::from(int))
                    } else if let Ok(float) = token.parse::<f64>() {
                        serde_json::Number::from_f64(float)
                            .map(Value::Number)
                            .ok_or_else(|| format!("non-finite float {token}"))
                    } else {
                        Err(format!("unparseable atom {token:?}"))
                    }
                }
            }
        }
    }

    fn parse_py_repr(text: &str) -> Result<Value, String> {
        let mut parser = PyRepr::new(text);
        let value = parser.value()?;
        parser.skip_ws();
        if parser.pos != parser.chars.len() {
            return Err(format!("trailing bytes at char {}", parser.pos));
        }
        Ok(value)
    }

    /// `_slate_runtime` gate: an absent/raising/`None`/`{}`/non-dict runtime
    /// and a falsy `turn_budget` (`{}`, null, non-dict) render NO line. An
    /// empty dict is falsy in Python; the typed view maps it to `None`.
    fn runtime_view_from_value(value: &Value) -> Result<SlateRuntimeView, String> {
        let Value::Object(obj) = value else {
            return Ok(SlateRuntimeView::default());
        };
        // T9: ONE parser for every consumption point (probe, keystone sweep,
        // runtime fixtures) — present-null counters fail closed.
        runtime_view_from_object(obj)
    }

    fn runtime_view_from_repr(text: &str) -> Result<SlateRuntimeView, String> {
        if text == "<raises>" || text == "'<attr-raises>'" {
            // `session_without_runtime_attr` / `runtime_property_raises`: the
            // Python gate swallows the failure and renders nothing.
            return Ok(SlateRuntimeView::default());
        }
        runtime_view_from_value(&parse_py_repr(text)?)
    }

    fn fixture_runtime_view(case: &Value) -> Result<SlateRuntimeView, String> {
        match case.get("runtime") {
            None | Some(Value::Null) => Ok(SlateRuntimeView::default()),
            Some(Value::String(text)) => runtime_view_from_repr(text),
            Some(value @ Value::Object(_)) => runtime_view_from_value(value),
            Some(other) => Err(format!("unexpected runtime shape {other}")),
        }
    }

    // T9: no local counters — the fixture helper delegates to the ONE shared
    // parser (`turn_budget_from_object` / `degraded_from_object`), so the
    // sweep, the runtime fixtures and the probe agree on present-null.

    /// The deepthink fixture records env flags instead of a view; the boundary
    /// resolves them (KEPIK_DEEPTHINK / KEPIK_DEEPTHINK_MODE / MAX_SECONDS /
    /// SLATE_CHARS) into the injected `SlateRuntimeView`.
    fn deepthink_case_view(case: &Value) -> Result<SlateRuntimeView, String> {
        let mut view = fixture_runtime_view(case)?;
        if let Some(env) = case.get("env").and_then(Value::as_object) {
            if let Some(raw) = env.get("KEPIK_DEEPTHINK").and_then(Value::as_str) {
                if raw.trim() == "0" {
                    view.deepthink_enabled = false;
                }
            }
            if let Some(raw) = env.get("KEPIK_DEEPTHINK_MODE").and_then(Value::as_str) {
                if raw == "off" {
                    view.deepthink_enabled = false;
                }
            }
            if let Some(raw) = env
                .get("KEPIK_DEEPTHINK_MAX_SECONDS")
                .and_then(Value::as_str)
            {
                if let Ok(seconds) = raw.trim().parse::<u64>() {
                    view.deepthink_max_seconds = seconds;
                }
            }
            if let Some(raw) = env
                .get("KEPIK_DEEPTHINK_SLATE_CHARS")
                .and_then(Value::as_str)
            {
                if let Ok(chars) = raw.trim().parse::<usize>() {
                    view.deepthink_slate_chars = chars;
                }
            }
        }
        Ok(view)
    }

    fn deepthink_lines_for(case: &Value) -> Vec<String> {
        let view = deepthink_case_view(case).unwrap();
        let events = case["events"].as_array().unwrap();
        let now = case["now"].as_f64().unwrap();
        slate_deepthink_lines(events, &view, now)
    }

    // Report test 3. Absent / `None` / `{}` / non-dict runtime and an empty or
    // non-dict `turn_budget` render NO line (a default budget line fails).
    #[test]
    fn slate_runtime_absent_renders_nothing() {
        let fixture = load(RUNTIME_FX);
        for name in [
            "session_without_runtime_attr",
            "runtime_none",
            "runtime_empty_dict",
            "turn_budget_empty_dict",
            "turn_budget_not_dict",
        ] {
            let view = fixture_runtime_view(fixture_case(&fixture, name)).unwrap();
            assert_eq!(
                slate_runtime_lines(&view),
                Vec::<String>::new(),
                "case {name}"
            );
        }
    }

    // Report test 4. All 62 runtime cases minus the 3 Python-TypeError shapes
    // and the 2 documented rendered-None shapes are byte-exact. Anchors:
    // `mid_turn_all_axes` (full line), `no_caps_h15_honesty` (h15 wording),
    // `only_step_key`/`seconds_cap_only`/`requests_cap_without_requests_key`/
    // `no_effect_cap_without_no_effect_key` (partial defaults).
    #[test]
    fn slate_runtime_exact_lines() {
        let fixture = load(RUNTIME_FX);
        let mut checked = 0_usize;
        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            if case.get("raises").is_some()
                || name == "null_seconds_left"
                || name == "degraded_banner_none_values"
            {
                continue;
            }
            let view = fixture_runtime_view(case).unwrap();
            assert_eq!(slate_runtime_lines(&view), lines_of(case), "case {name}");
            checked += 1;
        }
        assert_eq!(
            checked, 57,
            "62 cases minus 3 TypeError + 2 documented shapes"
        );
        // h15 wording is load-bearing (a bare "N steps" / "N requests" fails).
        let h15 = lines_of(fixture_case(&fixture, "no_caps_h15_honesty"));
        assert!(h15[0].contains("4 steps so far (no hard cap this turn)"));
        assert!(h15[0].contains("7 requests used (no cap)"));
        let full = lines_of(fixture_case(&fixture, "mid_turn_all_axes"));
        assert_eq!(
            full[0],
            "budget: 3/20 steps, 240s left, 2/30 requests, 1/40 steps without a verified \
             effect (verified effect = a write/edit or a passing test; todo/note do not count)"
        );
    }

    // Report test 4 narrowing. Python crashes on a present-null counter
    // (`TypeError`) and renders `Nones left` for a null seconds_left; the typed
    // u64 view makes those shapes unrepresentable (fail-closed: no fabricated
    // line). A present-null banner value maps to `?` via Option (documented).
    #[test]
    fn slate_runtime_unrepresentable_null_shapes_are_documented() {
        let fixture = load(RUNTIME_FX);
        for name in [
            "null_step_renders_none",
            "null_requests",
            "null_no_effect",
            "null_seconds_left",
        ] {
            let case = fixture_case(&fixture, name);
            assert!(
                fixture_runtime_view(case).is_err(),
                "{name}: a null counter cannot be represented (fail-closed)"
            );
        }
        for name in ["null_step_renders_none", "null_requests", "null_no_effect"] {
            assert!(
                fixture_case(&fixture, name).get("raises").is_some(),
                "{name} is a Python TypeError shape"
            );
        }
        // `degraded_banner_none_values`: Python renders `None -> None …
        // allowance None`; Option maps present-null to None -> '?', so the Rust
        // bytes equal the EMPTY-RUNGS case, never the Python bytes.
        let view =
            fixture_runtime_view(fixture_case(&fixture, "degraded_banner_none_values")).unwrap();
        let rust = slate_runtime_lines(&view);
        assert_eq!(
            rust,
            lines_of(fixture_case(&fixture, "degraded_banner_empty_rungs")),
            "present-null -> '?'"
        );
        assert_ne!(
            rust,
            lines_of(fixture_case(&fixture, "degraded_banner_none_values")),
            "Python's `None` bytes are deliberately NOT reproduced"
        );
    }

    // Report test 5. Staleness renders at `_ps >= 5`; the warning fires at
    // `_ps >= max(5, plan_stale_max*2//3)` (integer floor division). Kills M5
    // (`>` at the line gate) and M6 (missing `max(5, …)`): `(5,0)` warns.
    #[test]
    fn slate_runtime_staleness_threshold() {
        let fixture = load(RUNTIME_FX);
        let mut checked = 0_usize;
        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            if !name.starts_with("staleness_") {
                continue;
            }
            let lines = slate_runtime_lines(&fixture_runtime_view(case).unwrap());
            assert_eq!(lines, lines_of(case), "case {name}");
            if name == "staleness_4_0" {
                assert!(
                    !lines[0].contains("plan: "),
                    "4 steps since the last todo renders no staleness line"
                );
            } else {
                assert!(lines[0].contains("plan: "), "line present for {name}");
            }
            let expected_warn = matches!(
                name,
                "staleness_5_0"
                    | "staleness_6_0"
                    | "staleness_20_30"
                    | "staleness_5_7"
                    | "staleness_5_8"
                    | "staleness_10_15"
                    | "staleness_10_16"
                    | "staleness_5_6"
            );
            assert_eq!(
                lines[0].contains(" ⚠"),
                expected_warn,
                "warn tier for {name}: {}",
                lines[0]
            );
            checked += 1;
        }
        assert_eq!(checked, 11, "all staleness cases");
        let below = slate_runtime_lines(
            &fixture_runtime_view(fixture_case(&fixture, "staleness_4_0")).unwrap(),
        );
        assert!(
            !below[0].contains("plan: "),
            "4 steps since the last todo renders no staleness line"
        );
    }

    // Report test 6. Pressure tiers are INCLUSIVE at 0.15 (critical) and 0.25
    // (high); the no-effect band is `0.7*40 == 28.0` inclusive. Kills M7
    // (`<` instead of `<=`) and M8 (band threshold drift).
    #[test]
    fn slate_runtime_pressure_boundaries() {
        let fixture = load(RUNTIME_FX);
        for name in [
            "pressure_steps_17_20",
            "pressure_steps_16_20",
            "pressure_steps_15_20",
            "pressure_steps_14_20",
            "pressure_steps_20_20",
            "pressure_steps_0_20",
            "pressure_steps_19_20",
            "pressure_requests_9_10",
            "pressure_requests_8_10",
            "pressure_requests_7_10",
            "pressure_requests_10_10",
            "pressure_requests_0_10",
            "pressure_no_effect_19_40",
            "pressure_no_effect_20_40",
            "pressure_no_effect_27_40",
            "pressure_no_effect_28_40",
            "pressure_no_effect_29_40",
            "pressure_no_effect_40_40",
            "pressure_no_effect_30_40",
            "pressure_no_effect_0_40",
            "pressure_no_effect_5_0",
        ] {
            let case = fixture_case(&fixture, name);
            assert_eq!(
                slate_runtime_lines(&fixture_runtime_view(case).unwrap()),
                lines_of(case),
                "case {name}"
            );
        }
        let tier = |name: &str| {
            let line =
                &slate_runtime_lines(&fixture_runtime_view(fixture_case(&fixture, name)).unwrap())
                    [0];
            if line.contains("pressure: critical") {
                "critical"
            } else if line.contains("pressure: high") {
                "high"
            } else {
                "none"
            }
        };
        assert_eq!(
            tier("pressure_steps_17_20"),
            "critical",
            "0.15 is INCLUSIVE"
        );
        assert_eq!(tier("pressure_steps_16_20"), "high");
        assert_eq!(tier("pressure_steps_15_20"), "high", "0.25 is INCLUSIVE");
        assert_eq!(tier("pressure_steps_14_20"), "none");
        assert_eq!(tier("pressure_steps_20_20"), "critical");
        assert_eq!(tier("pressure_requests_9_10"), "critical");
        assert_eq!(tier("pressure_requests_8_10"), "high");
        assert_eq!(tier("pressure_requests_7_10"), "none");
        assert_eq!(
            tier("pressure_no_effect_28_40"),
            "critical",
            "0.7*40 == 28.0 inclusive"
        );
        assert_eq!(tier("pressure_no_effect_27_40"), "high");
        assert_eq!(tier("pressure_no_effect_19_40"), "none");
        assert_eq!(tier("pressure_no_effect_5_0"), "none");
    }

    // Report test 7. An ABSENT `no_effect_max` defaults to 40 for the pressure
    // BAND while the parts line stays omitted (`if _tb.get('no_effect_max')` is
    // falsy). Present 0 disables both. Kills M9 (band only when the parts line
    // renders) and M27 (`no_effect_max` as plain u64 conflating absent with 0).
    #[test]
    fn slate_runtime_no_effect_absent_key_band() {
        let fixture = load(RUNTIME_FX);
        for (name, tier) in [
            ("no_effect_without_cap_key_band_defaults_40", "critical"),
            ("no_effect_without_cap_key_high_band", "high"),
            ("no_effect_without_cap_key_below_band", "none"),
        ] {
            let case = fixture_case(&fixture, name);
            let lines = slate_runtime_lines(&fixture_runtime_view(case).unwrap());
            assert_eq!(lines, lines_of(case), "case {name}");
            assert!(
                !lines[0].contains("steps without a verified effect"),
                "the parts line is omitted when the key is ABSENT: {name}"
            );
            if tier == "none" {
                assert!(!lines[0].contains("pressure:"), "no band for {name}");
            } else {
                assert!(
                    lines[0].contains(&format!("pressure: {tier}")),
                    "band default 40 -> {tier} for {name}: {}",
                    lines[0]
                );
            }
        }
        // Present 0 disables the parts line AND the band.
        let zero = slate_runtime_lines(
            &fixture_runtime_view(fixture_case(&fixture, "pressure_no_effect_5_0")).unwrap(),
        );
        assert!(!zero[0].contains("steps without a verified effect"));
        assert!(!zero[0].contains("pressure:"));
    }

    #[test]
    fn native_idle_and_final_action_have_distinct_guidance() {
        let line = |steps, requests_max| {
            let view = SlateRuntimeView {
                turn_budget: Some(TurnBudgetView {
                    step: 30,
                    steps,
                    requests: 35,
                    requests_max,
                    no_effect: 30,
                    ..Default::default()
                }),
                ..Default::default()
            };
            runtime_lines(&view, true).remove(0)
        };
        let idle = line(0, 0);
        assert!(idle.contains("pressure: repeated work") && !idle.contains("nearly spent"));
        assert!(!line(35, 0).contains("separate steps"));
        assert!(line(34, 0).contains("separate steps"));
        assert!(line(200, 38).contains("separate steps"));
        assert!(line(31, 100).contains("remaining action if essential"));
        assert!(line(0, 36).contains("Last opportunity"));
    }

    #[test]
    fn native_pressure_asks_for_the_missing_result_before_more_checks() {
        let line = |step| {
            let view = SlateRuntimeView {
                turn_budget: Some(TurnBudgetView {
                    step,
                    steps: 20,
                    ..Default::default()
                }),
                ..Default::default()
            };
            runtime_lines(&view, true).remove(0)
        };
        assert!(!line(14).contains("pressure:"));
        let high = line(15);
        assert!(high.contains("pressure: high") && high.contains("before any further checks"));
        let critical = line(17);
        assert!(critical.contains("pressure: critical") && critical.contains("produce it now"));
        for text in [high, critical] {
            assert!(!text.contains("closing report") && !text.contains("wrap-up"));
        }
    }

    // Report test 8. The pressure gauge takes the MIN ratio across axes: steps
    // ~0.99 + requests 0.1 -> critical (first/max fails).
    #[test]
    fn slate_runtime_pressure_min_across_axes() {
        let fixture = load(RUNTIME_FX);
        let lines = slate_runtime_lines(
            &fixture_runtime_view(fixture_case(&fixture, "pressure_min_across_axes")).unwrap(),
        );
        assert!(
            lines[0].contains("pressure: critical"),
            "the MIN ratio wins, not the first/max: {}",
            lines[0]
        );
        assert!(lines[0].contains("1/100 steps"));
        assert!(lines[0].contains("9/10 requests"));
    }

    // Report test 9. Degradation banner exact bytes: first FOUR rungs, comma
    // join, `?` defaults, U+2014, and budget-then-banner order.
    #[test]
    fn slate_runtime_degraded_banner_bytes() {
        let fixture = load(RUNTIME_FX);
        for name in [
            "degraded_banner_rungs_capped_4",
            "degraded_banner_empty_rungs",
            "degraded_one_rung",
            "degraded_not_dict",
            "degraded_empty_dict",
            "budget_then_degraded",
        ] {
            let case = fixture_case(&fixture, name);
            assert_eq!(
                slate_runtime_lines(&fixture_runtime_view(case).unwrap()),
                lines_of(case),
                "case {name}"
            );
        }
        let capped = slate_runtime_lines(
            &fixture_runtime_view(fixture_case(&fixture, "degraded_banner_rungs_capped_4"))
                .unwrap(),
        );
        assert!(
            capped[0].contains(
                "rungs: deterministic-episode:0-33, shrink-bodies:2000, drop-evidence, \
                 dropped-messages:3."
            ),
            "first four rungs joined with ', '"
        );
        assert!(
            !capped[0].contains("salience-evict"),
            "the fifth rung is sliced off"
        );
        assert!(capped[0].contains("disk — verify"), "em dash U+2014");
        let empty = slate_runtime_lines(
            &fixture_runtime_view(fixture_case(&fixture, "degraded_banner_empty_rungs")).unwrap(),
        );
        assert!(empty[0].contains("(? -> ? tokens, allowance ?)"));
        assert!(empty[0].contains("rungs: . Older"), "empty rungs join");
        let ordered = slate_runtime_lines(
            &fixture_runtime_view(fixture_case(&fixture, "budget_then_degraded")).unwrap(),
        );
        assert_eq!(ordered.len(), 2);
        assert!(ordered[0].starts_with("budget: "), "budget line FIRST");
        assert!(ordered[1].starts_with("context: DEGRADED"), "banner SECOND");
    }

    // E9: the degradation `rungs` list is Python `str()` per element, and a
    // STRING `rungs` iterates its chars. Before the fix the boundary narrowed
    // to string-only elements, silently rendering `rungs: , .` for `[1, 2]`.
    #[test]
    fn degraded_rungs_use_python_str_per_element() {
        let numeric = json!({"rungs": [1, 2]});
        let view = degraded_from_object(numeric.as_object().unwrap());
        assert_eq!(view.rungs, vec!["1".to_owned(), "2".to_owned()]);
        let mixed = json!({"rungs": ["x", true, null, 1.5]});
        let view = degraded_from_object(mixed.as_object().unwrap());
        assert_eq!(
            view.rungs,
            vec!["x", "True", "None", "1.5"],
            "Python str() per element"
        );
        let text = json!({"rungs": "abcd"});
        let view = degraded_from_object(text.as_object().unwrap());
        assert_eq!(view.rungs, vec!["a", "b", "c", "d"], "a str iterates chars");
        // The rendered banner carries the joined str() values.
        let runtime = SlateRuntimeView {
            context_degraded: Some(ContextDegradedView {
                before: Some(100),
                after: Some(50),
                available: Some(10),
                rungs: view.rungs.clone(),
            }),
            ..SlateRuntimeView::default()
        };
        let lines = slate_runtime_lines(&runtime);
        assert!(lines[0].contains("rungs: a, b, c, d."), "{:?}", lines[0]);
        // A non-array/non-string shape keeps the documented empty narrowing.
        let other = json!({"rungs": 7});
        assert!(degraded_from_object(other.as_object().unwrap())
            .rungs
            .is_empty());
    }

    // Report test 10. No dt events, a scored (closed) run, deepthink disabled
    // by either env flag, and the internal-error seam render nothing. The
    // Python monkeypatch exception has no Rust analogue: the wrapper swallows
    // an internal Result::Err (a non-finite clock, out of contract at the
    // assemble boundary) and never panics.
    #[test]
    fn slate_deepthink_bare_and_closed_render_nothing() {
        let fixture = load(DEEPTHINK_FX);
        for name in [
            "bare_session_no_dt_events",
            "bare_session_with_non_dt_events",
            "closed_run_scored",
            "env_deepthink_off",
            "env_mode_off",
        ] {
            assert_eq!(
                deepthink_lines_for(fixture_case(&fixture, name)),
                Vec::<String>::new(),
                "case {name}"
            );
        }
        let case = fixture_case(&fixture, "deepthink_slate_exception_swallowed");
        let view = deepthink_case_view(case).unwrap();
        let events = case["events"].as_array().unwrap();
        assert_eq!(
            slate_deepthink_lines(events, &view, f64::NAN),
            Vec::<String>::new(),
            "internal-error seam swallows to no section"
        );
        assert!(
            !slate_deepthink_lines(events, &view, 1_800_000_000.0).is_empty(),
            "non-vacuity: the same inputs render with a finite clock"
        );
    }

    // Report test 11. An open frame run renders the exact wrapper and
    // middle-dot separators. Any formatting drift changes bytes.
    #[test]
    fn slate_deepthink_open_run_exact() {
        let fixture = load(DEEPTHINK_FX);
        for name in [
            "open_run_frame_no_session",
            "open_run_frame_turn_budget_seconds",
            "open_run_no_seconds_axis_uses_max_seconds",
            "open_run_empty_runtime_uses_max_seconds",
        ] {
            let case = fixture_case(&fixture, name);
            let lines = deepthink_lines_for(case);
            assert_eq!(lines, lines_of(case), "case {name}");
            assert_eq!(lines.first().unwrap(), "<deep-phases>");
            assert_eq!(lines.last().unwrap(), "</deep-phases>");
        }
        let lines = deepthink_lines_for(fixture_case(&fixture, "open_run_frame_no_session"));
        assert_eq!(
            lines[1], "phase: frame · probed=0 · probes_left=0 · seconds_left=600",
            "U+00B7 middle-dot separator"
        );
        assert_eq!(lines[2], "exit: propose candidates");
    }

    // Report test 12. Seconds source `or` semantics: the turn budget wins when
    // `seconds` is truthy; an off axis falls back to `deepthink_max_seconds`;
    // the run's own `seconds_left` clamps (truncating toward zero, floor 0).
    #[test]
    fn slate_deepthink_seconds_sources() {
        let fixture = load(DEEPTHINK_FX);
        for (name, seconds) in [
            ("open_run_frame_turn_budget_seconds", "seconds_left=250"),
            (
                "open_run_no_seconds_axis_uses_max_seconds",
                "seconds_left=600",
            ),
            (
                "open_run_empty_runtime_uses_max_seconds",
                "seconds_left=600",
            ),
            ("run_seconds_clamp_min", "seconds_left=49"),
            ("facts_time_budget_exhausted", "seconds_left=0"),
        ] {
            let case = fixture_case(&fixture, name);
            let lines = deepthink_lines_for(case);
            assert_eq!(lines, lines_of(case), "case {name}");
            assert!(
                lines[1].contains(seconds),
                "case {name} must render {seconds}: {}",
                lines[1]
            );
        }
        let facts = deepthink_lines_for(fixture_case(&fixture, "facts_time_budget_exhausted"));
        assert!(
            facts
                .iter()
                .any(|line| line == "facts: time budget 100s/100s"),
            "elapsed 100.5s truncates to 100"
        );
    }

    // Report test 13. The phase exit map and the text-domain spine (double
    // `exit:` lines). Unknown phases render NO exit line.
    #[test]
    fn slate_deepthink_exit_map_and_text_spine() {
        let fixture = load(DEEPTHINK_FX);
        for name in [
            "falsify_k3_two_candidates_one_probed",
            "imagine_k3_one_candidate",
            "verify_phase",
            "close_phase_runs_but_unclosed",
            "facts_probe_budget_exhausted",
            "text_domain_diversify",
            "text_domain_critique_two_rounds",
            "text_domain_quick_effort",
            "text_domain_escalated",
            "text_domain_revise_converged",
            "text_domain_critique_unaddressed",
        ] {
            let case = fixture_case(&fixture, name);
            assert_eq!(deepthink_lines_for(case), lines_of(case), "case {name}");
        }
        // Text domains render TWO `exit:`-prefixed lines.
        for name in ["text_domain_diversify", "text_domain_escalated"] {
            let lines = deepthink_lines_for(fixture_case(&fixture, name));
            assert_eq!(
                lines
                    .iter()
                    .filter(|line| line.starts_with("exit: "))
                    .count(),
                2,
                "text-domain double exit for {name}"
            );
        }
        let escalated = deepthink_lines_for(fixture_case(&fixture, "text_domain_escalated"));
        assert_eq!(
            escalated[2], "exit: domain science · effort full (escalated) · rounds 0",
            "effort is full iff effort==full or escalated"
        );
        // Unknown phase -> no exit line (folded runs default to `frame`, but
        // the map's default is "").
        let events = vec![json!({"n": 2, "kind": "dt_phase", "run": "r1",
                                  "phase": "mystery", "ts": 1799999990.0})];
        let lines = slate_deepthink_lines(&events, &SlateRuntimeView::default(), 1_800_000_000.0);
        assert_eq!(
            lines,
            vec![
                "<deep-phases>".to_owned(),
                "phase: mystery · probed=0 · probes_left=0 · seconds_left=600".to_owned(),
                "</deep-phases>".to_owned(),
            ]
        );
    }

    // Report test 14. Run selection: the LAST OPEN run wins; a later CLOSED
    // run must not mask an earlier open one; runs keep first-seen order.
    #[test]
    fn slate_deepthink_run_selection() {
        let fixture = load(DEEPTHINK_FX);
        let case = fixture_case(&fixture, "two_runs_last_open_wins");
        let lines = deepthink_lines_for(case);
        assert_eq!(lines, lines_of(case));
        assert!(
            lines[1].starts_with("phase: falsify"),
            "the LAST open run wins"
        );
        // r1 open, r2 closed: r1 must still render.
        let events = vec![
            json!({"n": 2, "kind": "dt_phase", "run": "r1", "phase": "frame", "ts": 1799999990.0}),
            json!({"n": 3, "kind": "dt_phase", "run": "r2", "phase": "falsify", "k": 2,
                   "ts": 1799999990.0}),
            json!({"n": 4, "kind": "dt_score", "run": "r2"}),
        ];
        let lines = slate_deepthink_lines(&events, &SlateRuntimeView::default(), 1_800_000_000.0);
        assert!(
            lines[1].starts_with("phase: frame"),
            "a later closed run does not mask the earlier open one: {lines:?}"
        );
        assert!(!lines.iter().any(|line| line.contains("falsify")));
    }

    // Report test 15. Cap boundary: body 390 no cut; 391 -> 389 chars + U+2026;
    // multibyte slices CODE POINTS (382 é + …); the env cap 80 threshold is 50.
    #[test]
    fn slate_deepthink_cap_boundary() {
        let fixture = load(DEEPTHINK_FX);
        for name in [
            "cap_body_390_no_truncate",
            "cap_body_391_truncates",
            "cap_truncation_long_phase",
            "cap_env_80",
            "cap_env_80_long_phase",
            "cap_multibyte_phase",
        ] {
            let case = fixture_case(&fixture, name);
            assert_eq!(deepthink_lines_for(case), lines_of(case), "case {name}");
        }
        let no_cut = deepthink_lines_for(fixture_case(&fixture, "cap_body_390_no_truncate"));
        assert_eq!(no_cut[1].chars().count(), 390);
        assert!(!no_cut[1].ends_with('…'), "390 is NOT cut (`>` is strict)");
        let cut = deepthink_lines_for(fixture_case(&fixture, "cap_body_391_truncates"));
        assert_eq!(cut[1].chars().count(), 390);
        assert!(cut[1].ends_with('…'));
        let multibyte = deepthink_lines_for(fixture_case(&fixture, "cap_multibyte_phase"));
        assert_eq!(multibyte[1].chars().count(), 390);
        assert_eq!(
            multibyte[1].chars().filter(|c| *c == 'é').count(),
            382,
            "a CHARACTER slice: `phase: ` + 382 é + …"
        );
        let cap80 = deepthink_lines_for(fixture_case(&fixture, "cap_env_80"));
        assert_eq!(cap80[1].chars().count(), 50);
        assert_eq!(
            cap80[1], "phase: frame · probed=0 · probes_left=0 · seconds…",
            "cap 80 -> threshold 50"
        );
    }

    // T1: the deepthink fixture sweep is EXACT and CENSUSED. Before this test
    // `empty_phase_keeps_default_frame` (index 29) was referenced by nothing,
    // so the `if !phase.is_empty()` guard and the `phase: "frame"` fold
    // default were both unpinned (the manifest overstated executed exact
    // comparisons by one). Every one of the 31 cases is now executed and
    // counted; the exception-swallow control is executed through its Rust
    // analogue (a non-finite clock -> internal error -> no section).
    #[test]
    fn slate_deepthink_all_cases_exact_with_census() {
        let fixture = load(DEEPTHINK_FX);
        let mut checked = 0_usize;
        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            if name == "deepthink_slate_exception_swallowed" {
                // Python's monkeypatched exception has no Rust analogue: the
                // internal-error seam is the non-finite render clock.
                let view = deepthink_case_view(case).unwrap();
                let events = case["events"].as_array().unwrap();
                assert_eq!(
                    slate_deepthink_lines(events, &view, f64::NAN),
                    Vec::<String>::new(),
                    "{name}: the internal-error seam swallows to no section"
                );
                checked += 1;
                continue;
            }
            assert_eq!(deepthink_lines_for(case), lines_of(case), "case {name}");
            checked += 1;
        }
        assert_eq!(checked, 31, "every deepthink fixture case is executed");
        // The empty-phase mechanism itself: a truthy `phase: ""` is NOT copied
        // into the fold, so the run keeps the `frame` default and renders.
        let empty = fixture_case(&fixture, "empty_phase_keeps_default_frame");
        let lines = deepthink_lines_for(empty);
        assert_eq!(lines, lines_of(empty));
        assert_eq!(
            lines[1], "phase: frame · probed=0 · probes_left=0 · seconds_left=250",
            "the fold default `frame` and the empty-phase guard"
        );
    }

    // T11: the `deepthink_slate_block` wrapper is the production seam and its
    // `Err -> ""` contract is asserted DIRECTLY (never a panic). Before this
    // test the whole function was deletable with every test still green.
    #[test]
    fn deepthink_slate_block_wrapper_err_swallows_to_empty() {
        let runtime = SlateRuntimeView::default();
        let run = DeepthinkRunView {
            phase: "frame".to_owned(),
            ..DeepthinkRunView::default()
        };
        assert_eq!(
            deepthink_slate_block(&run, &runtime, 1_800_000_000.0),
            "<deep-phases>\nphase: frame · probed=0 · probes_left=0 · seconds_left=600\n\
             exit: propose candidates\n</deep-phases>"
        );
        // Internal error (non-finite clock) swallows to the empty string.
        assert_eq!(deepthink_slate_block(&run, &runtime, f64::NAN), "");
        // An empty phase is the no-section branch, never a `phase: ` line.
        let empty_phase = DeepthinkRunView {
            phase: String::new(),
            ..DeepthinkRunView::default()
        };
        assert_eq!(
            deepthink_slate_block(&empty_phase, &runtime, 1_800_000_000.0),
            ""
        );
    }

    // ---- S4: `_slate_subagents` (fixtures/slate_subagents_v1) --------------

    const SUBAGENTS_FX: &str =
        include_str!("../../../../fixtures/context-memory/slate_subagents_v1/cases.json");

    fn subagent_record_from_fixture(handle: &str, value: &Value) -> SubagentRecord {
        let status = match value.get("status").and_then(Value::as_str) {
            Some("finished") => SubagentStatus::Finished,
            Some("failed") => SubagentStatus::Failed,
            _ => SubagentStatus::Running,
        };
        SubagentRecord {
            handle: handle.to_owned(),
            status,
            task: value
                .get("task")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            report: value
                .get("report")
                .and_then(Value::as_str)
                .map(str::to_owned),
            spawn_n: value.get("spawn_n").and_then(Value::as_u64).unwrap_or(0),
            ended_n: value.get("ended_n").and_then(Value::as_u64),
        }
    }

    fn subagent_records_from_fixture(value: &Value) -> BTreeMap<String, SubagentRecord> {
        value
            .as_object()
            .unwrap()
            .iter()
            .map(|(handle, record)| (handle.clone(), subagent_record_from_fixture(handle, record)))
            .collect()
    }

    fn runtime_overlay_from_fixture(
        value: Option<&Value>,
    ) -> Option<BTreeMap<String, SubagentRuntimeEntry>> {
        let value = value?;
        let subagents = value.get("subagents")?.as_object()?;
        let mut overlay = BTreeMap::new();
        for (handle, entry) in subagents {
            overlay.insert(
                handle.clone(),
                SubagentRuntimeEntry {
                    completed: entry
                        .get("completed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    error: entry
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    report_path: entry
                        .get("report_path")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                },
            );
        }
        Some(overlay)
    }

    fn oracle_lines(value: &Value) -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap().to_owned())
            .collect()
    }

    /// The D26/D27 transform of the ORACLE lines. Everything else (glyphs,
    /// order, window, task truncation, counter arithmetic) is asserted
    /// byte-for-byte against the fixture.
    fn expected_rust_subagent_lines(oracle: &[String]) -> Vec<String> {
        oracle
            .iter()
            .map(|line| {
                let line = line
                    .strip_suffix(" — subagent(action=\"status\", handle=\"sub_N\") if one matters")
                    .unwrap_or(line);
                // D27: Python's literal `(report: None)` suffix is omitted.
                line.strip_suffix(" (report: None)")
                    .unwrap_or(line)
                    .to_owned()
            })
            .collect()
    }

    fn assert_registry_eq(scan: &BTreeMap<String, SubagentRecord>, expected: &Value, name: &str) {
        let expected = expected.as_object().unwrap();
        assert_eq!(scan.len(), expected.len(), "{name}: registry size");
        for (handle, record) in expected {
            let actual = scan
                .get(handle)
                .unwrap_or_else(|| panic!("{name}: handle {handle} missing"));
            let status = match actual.status {
                SubagentStatus::Running => "running",
                SubagentStatus::Finished => "finished",
                SubagentStatus::Failed => "failed",
            };
            assert_eq!(
                status,
                record["status"].as_str().unwrap(),
                "{name}/{handle}: status"
            );
            assert_eq!(
                actual.task,
                record["task"].as_str().unwrap_or(""),
                "{name}/{handle}: task"
            );
            assert_eq!(
                actual.report.as_deref(),
                record.get("report").and_then(Value::as_str),
                "{name}/{handle}: report"
            );
            assert_eq!(
                actual.spawn_n,
                record["spawn_n"].as_u64().unwrap_or(0),
                "{name}/{handle}: spawn_n"
            );
            assert_eq!(
                actual.ended_n,
                record.get("ended_n").and_then(Value::as_u64),
                "{name}/{handle}: ended_n"
            );
        }
    }

    // R1: every renderer case, byte-exact after the named D26/D27 transforms.
    #[test]
    fn subagent_section_bytes_match_oracle_fixtures() {
        let fixture = load(SUBAGENTS_FX);
        let cases = fixture["cases"].as_object().unwrap();
        for name in [
            "empty",
            "running_only",
            "ended_mixed",
            "ended_sorted_desc",
            "finished_no_report",
            "max6_counter_3failed_hidden",
            "runtime_only_no_ended_n_stays_visible",
            "since_window",
            "task_truncated_70",
            "unknown_status_is_running",
        ] {
            let case = &cases[name];
            let records = match (case.get("subagents"), case.get("task")) {
                (Some(subagents), _) => subagent_records_from_fixture(subagents),
                (None, Some(task)) => {
                    // `task_truncated_70` records only the 90-char input task.
                    let mut records = BTreeMap::new();
                    records.insert(
                        "sub_1".to_owned(),
                        SubagentRecord {
                            handle: "sub_1".to_owned(),
                            status: SubagentStatus::Running,
                            task: task.as_str().unwrap().to_owned(),
                            report: None,
                            spawn_n: 1,
                            ended_n: None,
                        },
                    );
                    records
                }
                // `empty` records neither: the empty registry arm.
                (None, None) => BTreeMap::new(),
            };
            let since = case.get("since").and_then(Value::as_u64).unwrap_or(0);
            let expected = expected_rust_subagent_lines(&oracle_lines(&case["output"]));
            let rendered = slate_subagents(&records, since, SubagentCaps::default()).0;
            if expected.is_empty() {
                assert_eq!(
                    rendered, None,
                    "case {name}: no header for an empty registry"
                );
            } else {
                assert_eq!(
                    rendered.as_deref(),
                    Some(expected.as_slice()),
                    "case {name}"
                );
            }
        }
        // F6 census (S4-minor): the hardcoded renderer list above is 10 of
        // the fixture's 15 cases; the other 5 (3 `scan_*`, 2 `since_*`) are
        // exercised by `subagent_scan_matches_oracle` and
        // `subagent_since_matches_oracle_formula`. Pinning the total means a
        // new fixture case cannot silently go unwired here.
        assert_eq!(cases.len(), 15, "fixture case census: {cases:?}");
        // Non-vacuity: exact glyph bytes, two leading spaces, sort order.
        let records = subagent_records_from_fixture(&cases["ended_mixed"]["subagents"]);
        let lines = slate_subagents(&records, 0, SubagentCaps::default())
            .0
            .unwrap();
        assert_eq!(lines[0], "subagents:");
        assert_eq!(lines[1], "  \u{2717} sub_2: failed [run the corpus]");
        assert_eq!(
            lines[2],
            "  \u{2713} sub_1: finished [read the design doc] (report: /tmp/reports/sub_1.md)"
        );
        // D26/D27 non-vacuity: the oracle bytes really contain the dropped forms.
        let max6 = oracle_lines(&cases["max6_counter_3failed_hidden"]["output"]);
        assert!(max6[1].ends_with("(report: None)"));
        assert!(max6.last().unwrap().contains("subagent(action=\"status\""));
        let rust_max6 = expected_rust_subagent_lines(&max6);
        assert_eq!(rust_max6[1], "  ✓ sub_8: finished [job 8]");
        assert_eq!(
            rust_max6.last().unwrap(),
            "  · 2 earlier ended not shown (1 failed)"
        );
    }

    // R2: an empty registry renders NOTHING (no header), and no scan.
    #[test]
    fn subagent_empty_registry_renders_nothing() {
        assert_eq!(
            slate_subagents(&BTreeMap::new(), 0, SubagentCaps::default()).0,
            None
        );
        assert!(scan_subagents(&[], None).is_empty());
        // A journal with no subagent events yields no registry either.
        let events = vec![
            json!({"n": 1, "kind": "user", "text": "hello"}),
            json!({"n": 2, "kind": "todo", "items": []}),
        ];
        assert!(scan_subagents(&events, None).is_empty());
    }

    // R3: `_scan`'s subagent half (spawn/finish, overlay, ignored shapes).
    #[test]
    fn subagent_scan_matches_oracle() {
        let fixture = load(SUBAGENTS_FX);
        let cases = fixture["cases"].as_object().unwrap();
        for name in ["scan_events_only", "scan_runtime_overlay"] {
            let case = &cases[name];
            let events = case["events"].as_array().unwrap();
            let overlay = runtime_overlay_from_fixture(case.get("runtime_overlay"));
            let scan = scan_subagents(events, overlay.as_ref());
            assert_registry_eq(&scan, &case["scan_subagents"], name);
        }
        // `scan_edge_shapes` captured the WHOLE `_scan` tuple; index 2 is the
        // registry (the probe recorded `_scan(...)`, not `_scan(...)[2]`).
        let case = &cases["scan_edge_shapes"];
        let events = case["events"].as_array().unwrap();
        let overlay = runtime_overlay_from_fixture(case.get("runtime_overlay"));
        let scan = scan_subagents(events, overlay.as_ref());
        assert_registry_eq(&scan, &case["scan_subagents"][2], "scan_edge_shapes");
        assert_eq!(
            scan["sub_null"].task, "None",
            "a JSON null task is the STRING `None` (Python str(None))"
        );
        let rendered = slate_subagents(&scan, 0, SubagentCaps::default())
            .0
            .unwrap();
        assert_eq!(rendered, oracle_lines(&case["render"]));
        assert_eq!(rendered[1], "  … sub_null: running (None)");
    }

    // R4: the `since` formula (both oracle derivations) + the window fixture.
    #[test]
    fn subagent_since_matches_oracle_formula() {
        // `_relevance_since` derives from the SAME projection the typed
        // renderer ranks with: objective_ev moves only when the objective TEXT
        // changes; watermark is the journal position (event count).
        let since_fixture = |objective_at: usize, total: usize| {
            let mut events: Vec<Value> = (0..total)
                .map(|index| {
                    json!({"n": index as u64, "kind": "user", "text": format!("filler {index}")})
                })
                .collect();
            events[objective_at] = json!({
                "n": objective_at as u64,
                "kind": "objective",
                "text": "the current objective"
            });
            let task = TaskProjection::reduce(&native_events(&events)).unwrap();
            assert_eq!(task.objective_ev, objective_at as u64);
            assert_eq!(task.watermark, total as u64);
            task
        };
        // `since_live_workstate`: objective_ev 122, watermark 153.
        let live = since_fixture(122, 153);
        assert_eq!(relevance_since(&live, 1500), 0);
        assert_eq!(relevance_since(&live, 10), 122);
        // `since_default_cap_1500`: objective at 55 of 200 events.
        let fallback = since_fixture(55, 200);
        assert_eq!(relevance_since(&fallback, 1500), 0);
        assert_eq!(relevance_since(&fallback, 10), 55);
        // The fixture's window case: old(50) hidden, mid(120)+new(140) shown.
        let fixture = load(SUBAGENTS_FX);
        let case = &fixture["cases"]["since_window"];
        let records = subagent_records_from_fixture(&case["subagents"]);
        let expected = expected_rust_subagent_lines(&oracle_lines(&case["output"]));
        assert_eq!(
            slate_subagents(
                &records,
                case["since"].as_u64().unwrap(),
                SubagentCaps::default()
            )
            .0
            .unwrap(),
            expected
        );
        // Non-vacuity: since=0 keeps every ended child (no counter line).
        let all = slate_subagents(&records, 0, SubagentCaps::default())
            .0
            .unwrap();
        assert!(
            !all.iter().any(|line| line.contains("not shown")),
            "{all:?}"
        );
    }

    // R18: the task cap is a CHARACTER slice, never bytes.
    #[test]
    fn subagent_task_truncates_by_chars() {
        let task = "漢".repeat(90);
        let mut records = BTreeMap::new();
        records.insert(
            "sub_1".to_owned(),
            SubagentRecord {
                handle: "sub_1".to_owned(),
                status: SubagentStatus::Running,
                task,
                report: None,
                spawn_n: 1,
                ended_n: None,
            },
        );
        let lines = slate_subagents(&records, 0, SubagentCaps::default())
            .0
            .unwrap();
        let rendered = lines[1]
            .strip_prefix("  \u{2026} sub_1: running (")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap();
        assert_eq!(rendered.chars().count(), 70, "70 CODE POINTS");
        assert_eq!(rendered, "漢".repeat(70));
        assert!(
            rendered.len() > 70,
            "90 multi-byte chars: a BYTE slice would panic or cut short"
        );
    }

    // X6(b) / report §4.3-10: the section bound drops WHOLE lines from the
    // END, never characters, and never the header. C3: the renderer RESERVES
    // room for the census but does not append it — the keystone emits the one
    // combined census (internal drops + X6(b) drops).
    #[test]
    fn subagent_section_bound_drops_whole_lines_reserving_the_census() {
        let mut records = BTreeMap::new();
        for index in 0..40_u32 {
            records.insert(
                format!("sub_{index:02}"),
                SubagentRecord {
                    handle: format!("sub_{index:02}"),
                    status: SubagentStatus::Running,
                    task: "a long child task ".repeat(9),
                    report: None,
                    spawn_n: u64::from(index),
                    ended_n: None,
                },
            );
        }
        let (lines, dropped) = slate_subagents(&records, 0, SubagentCaps::default());
        assert!(dropped > 0, "the internal bound must fire for this shape");
        let lines = lines.unwrap();
        assert_eq!(lines[0], "subagents:", "the header is never dropped");
        // C3: the renderer does NOT append its census; the KEYSTONE emits the
        // one combined census. The bound still RESERVES room for it.
        assert!(
            !lines.iter().any(|line| line.contains("not shown")),
            "no census in the renderer output (the keystone owns it): {lines:?}"
        );
        let section_chars: usize = lines.iter().map(|line| line.chars().count()).sum::<usize>()
            + lines.len().saturating_sub(1);
        let reserved_census = subagent_census_line(dropped).chars().count() + 1;
        assert!(
            section_chars + reserved_census <= SUBAGENT_SECTION_CHARS,
            "section bounded with the census reserved: {section_chars} + {reserved_census}"
        );
        for line in &lines[1..] {
            assert!(
                line.starts_with("  \u{2026} ") && line.ends_with(')'),
                "whole lines only: {line:?}"
            );
        }
        // Non-vacuity: a huge cap keeps every entry and appends no census.
        let unbounded = slate_subagents(
            &records,
            0,
            SubagentCaps {
                section_chars: usize::MAX / 2,
                ..SubagentCaps::default()
            },
        )
        .0
        .unwrap();
        assert_eq!(unbounded.len(), 41);
        assert!(!unbounded.iter().any(|line| line.contains("not shown")));
    }

    // C3 / verdict missed-defect 3: the X6(b) pop may only remove ENTRY
    // lines. The `subagents:` header, the oracle's `· K earlier ended not
    // shown (F failed)` counter and any census (`· N earlier subagent lines
    // not shown`) are NOT entries; popping them would make the model-visible
    // section lie about what is hidden.
    #[test]
    fn subagent_entry_line_predicate_excludes_header_counter_and_census() {
        assert!(is_subagent_entry_line(
            "  \u{2026} sub_1: running (read the doc)"
        ));
        assert!(is_subagent_entry_line(
            "  \u{2713} sub_1: finished [read the doc]"
        ));
        assert!(is_subagent_entry_line(
            "  \u{2717} sub_1: failed [read the doc]"
        ));
        assert!(!is_subagent_entry_line("subagents:"));
        assert!(!is_subagent_entry_line(
            "  \u{00b7} 14 earlier ended not shown (0 failed)"
        ));
        assert!(!is_subagent_entry_line(
            "  \u{00b7} 11 earlier subagent lines not shown"
        ));
    }

    // F6 (S4-minor): the ended sort is STABLE and ties keep the lexicographic
    // handle order; running children always precede ended ones. The oracle
    // fixture set has no tie or mixed running+ended case (`ended_mixed` and
    // `max6` are ended-only; `running_only` is running-only), so pin the
    // in-memory tie/mixed shapes here.
    #[test]
    fn subagent_ended_ties_and_mixed_partition_keep_handle_order() {
        let record = |handle: &str, status: SubagentStatus, ended_n: Option<u64>| SubagentRecord {
            handle: handle.to_owned(),
            status,
            task: "task".to_owned(),
            report: None,
            spawn_n: 1,
            ended_n,
        };
        let mut records = BTreeMap::new();
        for handle in ["run_b", "run_a", "run_c"] {
            records.insert(
                handle.to_owned(),
                record(handle, SubagentStatus::Running, None),
            );
        }
        // Equal `ended_n` on purpose: the DESC sort must be stable, so the
        // lexicographic handle order survives the tie.
        for handle in ["end_d", "end_a", "end_c", "end_b"] {
            records.insert(
                handle.to_owned(),
                record(handle, SubagentStatus::Finished, Some(7)),
            );
        }
        let (lines, dropped) = slate_subagents(&records, 0, SubagentCaps::default());
        assert_eq!(dropped, 0);
        let lines = lines.unwrap();
        assert_eq!(lines[0], "subagents:");
        // Mixed partition: every running child precedes every ended child.
        assert_eq!(lines[1], "  \u{2026} run_a: running (task)");
        assert_eq!(lines[2], "  \u{2026} run_b: running (task)");
        assert_eq!(lines[3], "  \u{2026} run_c: running (task)");
        // Ties: equal ended_n keeps handle order (stable sort).
        assert_eq!(lines[4], "  \u{2713} end_a: finished [task]");
        assert_eq!(lines[5], "  \u{2713} end_b: finished [task]");
        assert_eq!(lines[6], "  \u{2713} end_c: finished [task]");
        assert_eq!(lines[7], "  \u{2713} end_d: finished [task]");
        // MAX_ENDED truncation under a tie keeps the FIRST ties (the stable
        // order), and the hidden counter counts the rest.
        let (capped, dropped) = slate_subagents(
            &records,
            0,
            SubagentCaps {
                max_ended: 2,
                ..SubagentCaps::default()
            },
        );
        assert_eq!(dropped, 0);
        let capped = capped.unwrap();
        assert_eq!(capped[4], "  \u{2713} end_a: finished [task]");
        assert_eq!(capped[5], "  \u{2713} end_b: finished [task]");
        assert_eq!(capped[6], "  \u{00b7} 2 earlier ended not shown (0 failed)");
        assert_eq!(capped.len(), 7);
        // Tie-HEAVY arm: 30 ended children where a handful of distinct
        // `ended_n` values split the big equal-`ended_n` tie group into
        // blocks. A STABLE descending sort must keep lexicographic handle
        // order inside each block; an unstable sort reorders them (verified
        // empirically: `sort_unstable_by_key` scrambles this exact shape).
        let mut tie_heavy = BTreeMap::new();
        for index in 0..30_u32 {
            let key = match index {
                1 | 28 => 9,
                7 | 17 => 3,
                _ => 7,
            };
            tie_heavy.insert(
                format!("h{index:02}"),
                record(&format!("h{index:02}"), SubagentStatus::Finished, Some(key)),
            );
        }
        let (heavy, dropped) = slate_subagents(
            &tie_heavy,
            0,
            SubagentCaps {
                max_ended: 40,
                section_chars: usize::MAX / 2,
                ..SubagentCaps::default()
            },
        );
        assert_eq!(dropped, 0);
        let heavy = heavy.unwrap();
        let mut index = 1;
        // 9s: h01, h28 (lexicographic inside the tie).
        assert_eq!(heavy[index], "  \u{2713} h01: finished [task]", "{heavy:?}");
        assert_eq!(heavy[index + 1], "  \u{2713} h28: finished [task]");
        index += 2;
        // 7s: every 7-key handle in lexicographic order.
        for handle in (0..30_u32)
            .filter(|i| !matches!(i, 1 | 28 | 7 | 17))
            .map(|i| format!("h{i:02}"))
        {
            assert_eq!(
                heavy[index],
                format!("  \u{2713} {handle}: finished [task]")
            );
            index += 1;
        }
        // 3s: h07, h17.
        assert_eq!(heavy[index], "  \u{2713} h07: finished [task]");
        assert_eq!(heavy[index + 1], "  \u{2713} h17: finished [task]");
        assert_eq!(heavy.len(), index + 2);
    }

    // R17: the runtime overlay is INJECTED ONLY, and the production half of
    // this module reads no env/fs/process/clock.
    #[test]
    fn subagent_runtime_overlay_is_injected_only() {
        let events = vec![
            json!({"n": 1, "kind": "subagent_spawn", "handle": "done_child", "task": "a"}),
            json!({"n": 2, "kind": "subagent_finish", "handle": "done_child",
                   "error": null, "report_path": "r"}),
            json!({"n": 3, "kind": "subagent_spawn", "handle": "live_child", "task": "b"}),
        ];
        let journal_only = scan_subagents(&events, None);
        assert_eq!(
            journal_only["done_child"].status,
            SubagentStatus::Finished,
            "no overlay: the journal finish stands"
        );
        assert_eq!(
            journal_only["live_child"].status,
            SubagentStatus::Running,
            "no overlay: the journal spawn stays running"
        );
        let mut overlay = BTreeMap::new();
        overlay.insert(
            "live_child".to_owned(),
            SubagentRuntimeEntry {
                completed: true,
                error: Some("late failure".to_owned()),
                report_path: None,
            },
        );
        overlay.insert(
            "ghost".to_owned(),
            SubagentRuntimeEntry {
                completed: true,
                error: None,
                report_path: Some("g".to_owned()),
            },
        );
        let with_overlay = scan_subagents(&events, Some(&overlay));
        assert_eq!(
            with_overlay["live_child"].status,
            SubagentStatus::Failed,
            "the overlay flips status"
        );
        assert_eq!(
            with_overlay["live_child"].ended_n, None,
            "the overlay never sets ended_n"
        );
        assert!(
            !with_overlay.contains_key("ghost"),
            "an overlay-only handle is ignored"
        );
        assert_eq!(
            with_overlay["done_child"].status,
            SubagentStatus::Finished,
            "an overlay for another handle does not disturb this one"
        );
        // A runtime-completed child with no ended_n stays visible at ANY since.
        let lines = slate_subagents(&with_overlay, 10_000, SubagentCaps::default())
            .0
            .unwrap();
        assert!(
            lines.iter().any(|line| line.contains("live_child")),
            "runtime-only child stays visible: {lines:?}"
        );

        // C14 purity (compile/contract test): the production half of this
        // module must not reach the environment, the filesystem, processes or
        // a wall clock. The needles are built at runtime so this assertion
        // cannot match itself.
        const SELF_SRC: &str = include_str!("slate_legacy.rs");
        let production = &SELF_SRC[..SELF_SRC.find("mod tests {").unwrap()];
        for needle in [
            format!("std::{}", "env"),
            format!("std::{}", "fs"),
            format!("std::{}", "process"),
            format!("std::time::{}", "SystemTime"),
        ] {
            assert!(
                !production.contains(needle.as_str()),
                "the pure layer must not use {needle}"
            );
        }
    }
}
