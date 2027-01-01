//! Pure WorkState renderers (F3 step 1) — `render_anchor_body`, `render_state`
//! and the opt-in `compass`, as methods on `TaskProjection`.
//!
//! Golden-tested byte-for-byte against the frozen Python oracle fixtures in
//! `fixtures/context-memory/ws_seeded_v2/` (port of `kern/workstate.py:2180-2519`).
//!
//! PURITY (R-C): the Python renderers are NOT pure — `targets_unchanged`
//! `os.stat`s the filesystem (workstate.py:2050-2066) and the dead-ends section
//! scans raw `session.events` via `pager.repeat_failures` (pager.py:203-235).
//! These Rust renderers take `&self` only: no `&mut`, no journal/store handle,
//! no filesystem stat, no clock. The impure inputs are INJECTED through
//! [`RenderInputs`] (a freshness callback and a precomputed repeated-failure
//! slice); when absent they default to "no tail" / "omit", and the gap is
//! announced OUT-OF-BAND (docs / telemetry), never fabricated into the hashed
//! anchor body (which would change `version = sha1(body)[:12]` and break h130).
//!
//! Deferred gaps (announced, never fabricated): MW-07 constraints (a `tidy()`
//! product; the section is omitted when the caller supplies none), MW-08 salient
//! targets (`py` receipts classify as "other"), MW-04 held completeness (the
//! census renders counts only), and `repeat_failures` (injected slice or omit).
//!
//! Oracle behaviors reproduced, NOT "fixed": the anchor cap clamps UP to 1200;
//! `render_state` floors at 240 and its final cut appends the census AFTER
//! truncation (a SOFT cap — output may exceed the budget); `_section` is
//! all-or-nothing with a one-line floor guarantee.

use super::recall::{Bm25Index, RecallDoc, RecallOptions};
use super::workstate_projection::{
    norm_text, one_line, origin_rank, truncate_chars, AttemptProjectionRecord,
    DecisionProjectionRecord, HypothesisProjectionRecord, NoteProjectionRecord, TaskProjection,
    TaskProjectionRecord,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// Explicit injected inputs that keep the renderers pure (R-C). The oracle reads
/// these from the environment / filesystem / raw journal; here the caller
/// supplies them at the boundary. Defaults match the oracle defaults: compass
/// OFF (`KEPIK_COMPASS` default "0"), recent-events window 1500
/// (`KEPIK_WS_RECENT_EVENTS`), no freshness oracle (→ no targets tail), no
/// precomputed repeated failures (→ sub-section omitted + announced).
/// Freshness oracle: a path's current `(size, mtime_ns)` signature, or `None`
/// when the path is missing. Injected so the renderer never stats the filesystem.
pub type FreshnessFn<'a> = &'a dyn Fn(&str) -> Option<(i64, i64)>;

pub struct RenderInputs<'a> {
    /// Native provider view. Its command summary already covers these receipts.
    pub command_receipts: Option<&'a HashSet<u64>>,
    /// Opt-in compass synthesis (oracle `compass_enabled()`, default OFF).
    pub compass_enabled: bool,
    /// Relevance-window recency floor (oracle `KEPIK_WS_RECENT_EVENTS`, 1500).
    pub recent_events_cap: u64,
    /// Freshness oracle for `targets_unchanged`: path → current `(size,
    /// mtime_ns)` or `None` (missing). `None` (absent) → unchanged=false, no
    /// tail. The renderer itself never stats the filesystem.
    pub freshness: Option<FreshnessFn<'a>>,
    /// Precomputed repeated-failure rows `(key, count, "ev:A,B,C", sample)`
    /// (oracle `pager.repeat_failures`, not ported). Empty → omit + announce.
    pub repeated_failures: &'a [(String, u64, String, String)],
}

impl Default for RenderInputs<'_> {
    fn default() -> Self {
        Self {
            command_receipts: None,
            compass_enabled: false,
            recent_events_cap: 1500,
            freshness: None,
            repeated_failures: &[],
        }
    }
}

/// Python `_POLARITY` (workstate.py:2781-2783): substring polarity pairs checked
/// against the NORMALIZED decision texts. Flag only, never auto-resolve (C5).
const POLARITY: [(&str, &str); 7] = [
    ("must", "must not"),
    ("always", "never"),
    ("enable", "disable"),
    ("keep", "remove"),
    ("use", "avoid"),
    ("should", "should not"),
    ("before", "after"),
];

/// Python `_section` all-or-nothing (workstate.py:2161-2178). A section that does
/// not fit becomes ONE census line naming the exact retrieval call — never a
/// partial render, never a silent drop. All lengths are CHARACTER counts. The
/// per-line floor `cap_chars = max(pct, line_cap + len(head) + 4)` guarantees one
/// line always fits at the budget floor.
pub(crate) fn section(
    name: &str,
    lines: &[String],
    cap_chars: usize,
    cap_lines: usize,
    line_cap: usize,
    census: &str,
) -> Vec<String> {
    if lines.is_empty() {
        return Vec::new();
    }
    let body: Vec<String> = lines
        .iter()
        .take(cap_lines)
        .map(|line| truncate_chars(line, line_cap))
        .collect();
    let head = format!("{name}:");
    let head_len = head.chars().count();
    let cap_chars = cap_chars.max(line_cap + head_len + 4);
    let total = head_len + body.iter().map(|b| b.chars().count() + 2).sum::<usize>();
    if total > cap_chars || lines.len() > cap_lines {
        return vec![format!("{name}: {census}")];
    }
    let mut out = vec![head];
    out.extend(body.iter().map(|b| format!(" {b}")));
    out
}

/// Relevance window lower bound (workstate.py:1373-1390):
/// `min(objective_ev, max(0, watermark - recent_events_cap))`. Derived from event
/// numbers only — never a clock — so an unchanged state yields the same bytes.
///
/// S4 (planned unfreeze, VISIBILITY ONLY): the formula is now shared with the
/// legacy `_slate` subagent section through `slate_legacy::relevance_since`,
/// which WRAPS this function — the formula itself is unchanged and exists
/// exactly once.
pub(crate) fn relevance_since(state: &TaskProjection, recent_events_cap: u64) -> u64 {
    let recency = state.watermark.saturating_sub(recent_events_cap);
    state.objective_ev.min(recency)
}

/// Tasks that MOVED inside the window and are not dropped/rolled back
/// (workstate.py:1392-1397).
fn current_task_ids(state: &TaskProjection, since: u64) -> HashSet<String> {
    state
        .tasks
        .values()
        .filter(|t| t.updated_ev >= since && t.status != "dropped" && t.status != "rolled_back")
        .map(|t| t.id.clone())
        .collect()
}

fn is_current_attempt(
    attempt: &AttemptProjectionRecord,
    since: u64,
    cur_tasks: &HashSet<String>,
) -> bool {
    attempt.last_ev >= since
        || (!attempt.goal_id.is_empty() && cur_tasks.contains(&attempt.goal_id))
}

fn is_current_hypothesis(
    hypothesis: &HypothesisProjectionRecord,
    since: u64,
    cur_attempts: &HashSet<String>,
) -> bool {
    hypothesis.ev >= since || hypothesis.attempts.iter().any(|a| cur_attempts.contains(a))
}

/// Open (pending/active) tasks in id order (workstate.py:1345-1346). `BTreeMap`
/// iteration is id order (UTF-8 byte order == Python str code-point order).
fn tasks_open(state: &TaskProjection) -> Vec<&TaskProjectionRecord> {
    state
        .tasks
        .values()
        .filter(|t| t.status == "pending" || t.status == "active")
        .collect()
}

/// A task's verification badge is honest only when its cited attempt exists,
/// is verified, still belongs to it and has not been rolled back. A task
/// carrying an `a:` link that no longer resolves (dropped or rolled-back
/// attempt) is "unverified" in the render, never a fabricated green.
fn task_is_verified(state: &TaskProjection, task: &TaskProjectionRecord) -> bool {
    task.verified
        .strip_prefix("a:")
        .and_then(|id| state.attempts.get(id))
        .is_some_and(|attempt| {
            attempt.verified && attempt.verdict != "rolled_back" && attempt.goal_id == task.id
        })
}

/// Active decisions sorted by authority rank DESC then id, capped
/// (workstate.py:1348-1351).
fn active_decisions(state: &TaskProjection, limit: usize) -> Vec<&DecisionProjectionRecord> {
    let mut rows: Vec<&DecisionProjectionRecord> = state
        .decisions
        .values()
        .filter(|d| d.status == "active")
        .collect();
    rows.sort_by(|a, b| {
        origin_rank(&b.origin)
            .cmp(&origin_rank(&a.origin))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows.truncate(limit);
    rows
}

/// Active notes in NUMERIC id order (workstate.py:1353-1356). Note ids are i64;
/// the projection keys them by string, so sort by the numeric id, not the key.
fn note_list_active(state: &TaskProjection) -> Vec<&NoteProjectionRecord> {
    let mut rows: Vec<&NoteProjectionRecord> = state
        .notes
        .values()
        .filter(|n| n.status == "active")
        .collect();
    rows.sort_by_key(|n| n.id);
    rows
}

fn note_priority(kind: &str) -> u8 {
    match kind {
        "constraint" => 5,
        "ruled_out" => 4,
        "pitfall" => 3,
        "hypothesis" => 2,
        "decision" => 1,
        _ => 0,
    }
}

/// A named pair of competing active decisions (flag only, never resolved).
type ClaimPair<'a> = (&'a DecisionProjectionRecord, &'a DecisionProjectionRecord);

/// Named competing active-decision pairs (workstate.py:1409-1437): normalized
/// texts, shared words >= 2, a `_POLARITY` substring pair, deterministic id
/// order. FLAG only — never resolves or supersedes (C5 render half).
fn competing_claims(state: &TaskProjection, limit: usize) -> Vec<ClaimPair<'_>> {
    let mut act: Vec<&DecisionProjectionRecord> = state
        .decisions
        .values()
        .filter(|d| d.status == "active")
        .collect();
    act.sort_by(|a, b| a.id.cmp(&b.id));
    let norms: Vec<String> = act.iter().map(|d| norm_text(&d.text)).collect();
    let words: Vec<HashSet<&str>> = norms
        .iter()
        .map(|n| n.split_whitespace().collect())
        .collect();
    let mut pairs = Vec::new();
    for i in 0..act.len() {
        let na = &norms[i];
        if na.is_empty() {
            continue;
        }
        for j in (i + 1)..act.len() {
            let nb = &norms[j];
            if nb.is_empty() || na == nb {
                continue;
            }
            if words[i].intersection(&words[j]).count() < 2 {
                continue;
            }
            for (pos, neg) in POLARITY {
                if (na.contains(pos) && nb.contains(neg)) || (na.contains(neg) && nb.contains(pos))
                {
                    pairs.push((act[i], act[j]));
                    break;
                }
            }
        }
    }
    pairs.truncate(limit);
    pairs
}

/// Dead-end ranking chooses MEMBERSHIP only (workstate.py:1317-1331): BM25 over
/// `"{tool} {target} {why}"` with `now = 0.0` (no clock/age/score), top-`limit`
/// ids; the caller renders by stable id. Fallback `rows[-limit:]` on no hits.
/// Reuses the shared `recall.rs` BM25 (parity-verified), never re-invented.
// The named lifetime is meaningful: the returned references borrow the
// underlying attempt records ('a), not the slice borrow, so it cannot be elided.
#[allow(clippy::needless_lifetimes)]
fn rank_dead_ends<'a>(
    rows: &[&'a AttemptProjectionRecord],
    query: &str,
    limit: usize,
) -> Vec<&'a AttemptProjectionRecord> {
    let docs: Vec<RecallDoc> = rows
        .iter()
        .map(|a| RecallDoc {
            id: a.id.clone(),
            text: format!("{} {} {}", a.tool, a.target, a.why),
            tokens: Vec::new(),
            pinned: false,
            ts: 0.0,
            source: String::new(),
            importance: 1,
            access_count: 0,
            kind: String::new(),
            half_life_s: None,
        })
        .collect();
    let mut index = Bm25Index::default();
    index.build(docs);
    let options = RecallOptions {
        now: 0.0,
        ..RecallOptions::default()
    };
    let hits = index.search(query, options);
    if !hits.is_empty() {
        let chosen: HashSet<String> = hits.iter().take(limit).map(|h| h.id.clone()).collect();
        let picked: Vec<&'a AttemptProjectionRecord> = rows
            .iter()
            .copied()
            .filter(|a| chosen.contains(&a.id))
            .take(limit)
            .collect();
        if !picked.is_empty() {
            return picked;
        }
    }
    rows.iter()
        .copied()
        .skip(rows.len().saturating_sub(limit))
        .collect()
}

/// Pure `targets_unchanged` (workstate.py:2050-2066) via the INJECTED freshness
/// oracle. `(False, [])` when `touched` is empty or no freshness is supplied —
/// the renderer never stats the filesystem. MW-08: creation-time `touched` stays
/// empty, so the tail is omitted and the gap announced out-of-band.
fn targets_unchanged(
    attempt: &AttemptProjectionRecord,
    freshness: Option<FreshnessFn<'_>>,
) -> bool {
    if attempt.touched.is_empty() {
        return false;
    }
    let Some(fresh) = freshness else {
        return false;
    };
    for (i, path) in attempt.touched.iter().enumerate() {
        let old = attempt
            .touched_sigs
            .get(i)
            .and_then(|sig| *sig)
            .map(|[size, mtime]| (size, mtime));
        if fresh(path) != old {
            return false;
        }
    }
    true
}

/// A process-only exit or a separately summarized failure must not
/// compete with real outstanding operations for the six available slots.
fn dead_end(a: &AttemptProjectionRecord, inputs: &RenderInputs) -> bool {
    matches!(a.verdict.as_str(), "failed" | "inconclusive")
        && !(a.tool == "exec"
            && inputs
                .command_receipts
                .is_some_and(|ids| ids.contains(&a.last_ev)))
}

// A dispatch boundary records a possible effect, never proof that the action
// succeeded. The same boundary is emitted for ordinary reads and searches.
fn plan_warning(events: &[Value], plan: u64) -> Option<String> {
    for row in events.iter().rev() {
        let Some(n) = row["n"].as_u64() else {
            continue;
        };
        if n <= plan {
            break;
        }
        if row["kind"] == "effect_started"
            && row["protocol"] == "kepik.receipt.v1"
            && row["executed"] == true
        {
            if let Some(tool @ ("write" | "edit" | "exec" | "py" | "mcp_call")) =
                row["tool"].as_str()
            {
                return Some(format!(
                    "Plan ev:{plan} may be stale after {tool} dispatch ev:{n}. Check state before repeating."
                ));
            }
        }
    }
    None
}

/// Only a native file receipt can attest a prior publication. A later
/// failure can concern a retry, and says nothing about the previous bytes.
/// Keep result bodies and paths out of this reminder.
fn publication_event(row: &Value) -> Option<u64> {
    (row["kind"] == "tool_result"
        && row["protocol"] == crate::tools::model::TOOL_RESULT_PROTOCOL
        && matches!(row["tool"].as_str(), Some("write" | "edit"))
        && row["status"] == "succeeded"
        && row["executed"] == true
        && row["error_kind"].is_null()
        && row["meta"]["idempotent_replay"] != true
        && row["meta"]["file_publication"] != "not_published")
        .then(|| row["n"].as_u64())
        .flatten()
}

// Keep tool output out of the system layer. Only the local plan validator's
// exact identifier grammar may supply a variable part of the explanation.
fn receipt_cause(events: &[Value], attempt: &AttemptProjectionRecord) -> String {
    let Some(row) = events.iter().rev().find(|row| row["n"] == attempt.last_ev) else {
        return String::new();
    };
    if row["kind"] != "tool_result" || (row["tool"] != attempt.tool && row["name"] != attempt.tool)
    {
        return String::new();
    }
    if attempt.verdict == "not_run" && row["meta"]["outcome"] == "sibling_aborted" {
        return " · stopped by an earlier call in the same batch".into();
    }
    let reason = match row["error_kind"].as_str() {
        Some("arguments") => {
            if attempt.tool == "update_plan"
                && row["status"] == "rejected"
                && row["executed"] == false
                && row["meta"]["untrusted"] != true
            {
                if let Some(field) = row["text"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("unknown argument '"))
                    .and_then(|s| s.strip_suffix('\''))
                    .filter(|s| !s.is_empty() && s.len() <= 32)
                    .filter(|s| s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
                {
                    return format!(" · unknown argument '{field}'");
                }
            }
            "invalid arguments, check the tool schema"
        }
        Some("input") if row["meta"]["input_missing"] == true => "input not found",
        Some("input") => "invalid input, check the requested target",
        Some("constraint") => "tool constraint",
        Some("permission") => "permission denied",
        Some("approval") => "approval required or denied",
        Some("timeout") => "timeout",
        Some("network") => "network error",
        Some("environment") => "environment error",
        Some("protocol") => "protocol error",
        Some("cancelled") => "cancelled",
        Some("uncertain") => "outcome uncertain",
        _ => return String::new(),
    };
    format!(" · {reason}")
}

/// All-time census line (workstate.py:1480-1497). Appended AFTER the overflow cut,
/// so it carries the watermark and the relevance bound. Counts only — MW-04 held
/// completeness is deferred but `len(held)` + stale counts are present.
fn render_census(state: &TaskProjection, inputs: &RenderInputs) -> String {
    let tasks_open = state
        .tasks
        .values()
        .filter(|t| t.status == "pending" || t.status == "active")
        .count();
    let tasks_done = state.tasks.values().filter(|t| t.status == "done").count();
    let dead = state
        .attempts
        .values()
        .filter(|a| dead_end(a, inputs))
        .count();
    let hyps_open = state
        .hypotheses
        .values()
        .filter(|h| h.status == "open" || h.status == "testing")
        .count();
    let decs_active = state
        .decisions
        .values()
        .filter(|d| d.status == "active")
        .count();
    let notes_active = state
        .notes
        .values()
        .filter(|n| n.status == "active")
        .count();
    let mut bits = vec![
        format!("tasks {tasks_open} open/{tasks_done} done (all-time)"),
        format!("attempts {} ({dead} dead-ends)", state.attempts.len()),
        format!("hypotheses {hyps_open} open"),
        format!("decisions {decs_active}"),
        format!("notes {notes_active}"),
        format!("held {} files", state.held.len()),
    ];
    if state.conflicts != 0 {
        bits.push(format!("⚠ {} competing claims", state.conflicts));
    }
    bits.push(format!(
        "current ≥ ev:{}",
        relevance_since(state, inputs.recent_events_cap)
    ));
    format!(
        "wstate: {} · watermark {}",
        bits.join(" · "),
        state.watermark
    )
}

/// Breakdown `"{count} {class}, ..."` sorted by class name; empty class → "other".
fn class_breakdown(rows: &[&AttemptProjectionRecord]) -> String {
    let mut by_class: BTreeMap<&str, usize> = BTreeMap::new();
    for a in rows {
        let class = if a.fp_class.is_empty() {
            "other"
        } else {
            a.fp_class.as_str()
        };
        *by_class.entry(class).or_default() += 1;
    }
    by_class
        .iter()
        .map(|(class, count)| format!("{count} {class}"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl TaskProjection {
    /// The anchor BODY (workstate.py:2180-2213), BEFORE the final cap-cut/hash.
    /// The caller passes this to `context_engine::render_anchor`, which re-applies
    /// the cap clamp (UP to 1200), drops the trailing partial line, hashes
    /// `sha1(body)[:12]` and wraps `<work-anchor>`. No wall-clock/age/score.
    ///
    /// `constraints` is caller-supplied (MW-07: the projection has no constraints
    /// storage; `tidy()` promotion is deferred). Empty → the section is omitted
    /// (oracle byte-parity); the gap is announced out-of-band, never fabricated.
    pub fn render_anchor_body(
        &self,
        budget_chars: usize,
        prior_session: &str,
        constraints: &[String],
    ) -> String {
        let cap = budget_chars.max(1200);
        let obj_cap = (cap - 400).clamp(800, 2000);
        let mut body: Vec<String> = Vec::new();
        if !self.objective.is_empty() {
            body.push(format!("objective: {}", one_line(&self.objective, obj_cap)));
        }
        let cons: Vec<&String> = constraints.iter().filter(|c| !c.is_empty()).collect();
        if !cons.is_empty() {
            body.push("constraints (user):".to_owned());
            for c in cons.iter().take(4) {
                body.push(truncate_chars(&format!("- {c}"), 160));
            }
        }
        let dw: Vec<(&str, &str)> = self
            .tasks
            .values()
            .filter(|t| {
                !t.done_when.is_empty()
                    && (t.status == "pending" || t.status == "active" || t.status == "blocked")
            })
            .map(|t| (t.id.as_str(), t.done_when.as_str()))
            .collect();
        if !dw.is_empty() {
            body.push("done-when:".to_owned());
            for (id, w) in dw.iter().take(4) {
                body.push(truncate_chars(&format!("- {id}: {w}"), 160));
            }
        }
        let verified: Vec<&str> = self
            .tasks
            .values()
            .filter(|t| t.status == "done" && task_is_verified(self, t))
            .map(|t| t.id.as_str())
            .collect();
        if !verified.is_empty() {
            body.push(format!(
                "verified done: {}",
                verified
                    .iter()
                    .take(8)
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !prior_session.is_empty() {
            body.push(truncate_chars(prior_session, 600));
        }
        body.join("\n")
    }

    /// The volatile tail block (workstate.py:2283-2519). FIXED section order;
    /// intra-section order by stable id; ranking chooses membership only. Every
    /// record line carries `ev:` provenance. Omissions are announced with the
    /// exact retrieval call — never silent. The final cut appends the census
    /// AFTER truncation (oracle SOFT cap; output may exceed `budget_chars`).
    pub fn render_state(&self, budget_chars: usize, query: &str, inputs: &RenderInputs) -> String {
        self.render_state_with_events(budget_chars, query, inputs, &[])
    }

    pub(super) fn render_state_with_events(
        &self,
        budget_chars: usize,
        query: &str,
        inputs: &RenderInputs,
        events: &[Value],
    ) -> String {
        let native = inputs.command_receipts.is_some();
        let events = if native { events } else { &[] };
        let budget = budget_chars.max(240);
        let q = if !query.is_empty() {
            query.to_owned()
        } else if !self.objective.is_empty() {
            self.objective.clone()
        } else {
            String::new()
        };
        let mut out: Vec<String> = Vec::new();
        if inputs.compass_enabled {
            let compass = self.compass(200, inputs);
            if !compass.is_empty() {
                out.push(compass);
            }
        }
        let since = relevance_since(self, inputs.recent_events_cap);
        let cur_tasks = current_task_ids(self, since);
        let cur_attempt_ids: HashSet<String> = self
            .attempts
            .values()
            .filter(|a| is_current_attempt(a, since, &cur_tasks))
            .map(|a| a.id.clone())
            .collect();

        // 1 — next. The native view prioritizes active work within the
        // current line. The legacy view retains the oracle's ID order.
        let opens_all = tasks_open(self);
        let opens: Vec<&TaskProjectionRecord> = opens_all
            .iter()
            .copied()
            .filter(|t| cur_tasks.contains(&t.id))
            .collect();
        let stale_opens: Vec<&TaskProjectionRecord> = opens_all
            .iter()
            .copied()
            .filter(|t| !cur_tasks.contains(&t.id))
            .collect();
        if let Some(plan) = opens.iter().map(|t| t.updated_ev).max() {
            out.extend(plan_warning(events, plan));
        }
        let active = opens
            .iter()
            .copied()
            .find(|t| native && t.status == "active");
        let remaining = opens
            .iter()
            .copied()
            .filter(|t| active.is_none_or(|a| t.id != a.id));
        let mut lines = Vec::new();
        for t in active.into_iter().chain(remaining).take(3) {
            let dw = if t.done_when.is_empty() {
                String::new()
            } else {
                format!(" · done-when: {}", t.done_when)
            };
            let mut line = format!(
                "- {} [{}] {}{} (ev:{})",
                t.id,
                t.status,
                one_line(&t.text, 110),
                dw,
                t.updated_ev
            );
            if native && t.status == "active" && line.chars().count() > 140 {
                // A long ID should not crowd out the step or its evidence.
                line = format!(
                    "- [active] {}{} (ev:{})",
                    one_line(&t.text, 58),
                    truncate_chars(&dw, 42),
                    t.updated_ev
                );
            }
            lines.push(line);
        }
        let mut census = format!("{} open tasks (current line)", opens.len());
        if !native {
            census.push_str(" — todo() to list them");
        }
        let mut next = section(
            "next",
            &lines,
            (budget as f64 * 0.12) as usize,
            3,
            140,
            &census,
        );
        // A tight budget can collapse both next and tasks into counts.
        // Keep the first active step inside the one-line floor in that case.
        if next.len() == 1 && active.is_some() {
            next.push(format!(" {}", lines[0]));
        }
        out.extend(next);

        // 2 — tasks (current line; stale announced apart) + h67 done recency
        let mut lines = Vec::new();
        for t in &opens {
            let mark = if t.status == "active" { ">" } else { " " };
            let ver = if t.status != "done" {
                ""
            } else if !t.verified.is_empty() {
                " ✓"
            } else {
                " (unverified)"
            };
            lines.push(format!(
                "{mark} {}. {}{ver} (ev:{})",
                t.id,
                one_line(&t.text, 100),
                t.updated_ev
            ));
        }
        let mut done_all: Vec<&TaskProjectionRecord> =
            self.tasks.values().filter(|t| t.status == "done").collect();
        done_all.sort_by_key(|t| std::cmp::Reverse(t.updated_ev));
        let done: Vec<&TaskProjectionRecord> = done_all
            .iter()
            .copied()
            .filter(|t| cur_tasks.contains(&t.id))
            .collect();
        for t in done.iter().take(2) {
            let vmark = if task_is_verified(self, t) {
                format!(" ✓ {}", t.verified)
            } else {
                " (unverified)".to_owned()
            };
            lines.push(format!(
                "x {}. {}{vmark} (ev:{})",
                t.id,
                one_line(&t.text, 90),
                t.updated_ev
            ));
        }
        let unverified = done.iter().filter(|t| !task_is_verified(self, t)).count();
        out.extend(section(
            "tasks",
            &lines,
            (budget as f64 * 0.20) as usize,
            8,
            110,
            &format!(
                "{} open, {} done (current line) ({} unverified)",
                opens.len(),
                done.len(),
                unverified
            ),
        ));
        if !stale_opens.is_empty() {
            out.push(format!(
                "stale: {} open tasks from earlier work lines (before ev:{since}) — not current",
                stale_opens.len()
            ));
        }

        // 3 — blocked (current line)
        let blocked: Vec<&TaskProjectionRecord> = self
            .tasks
            .values()
            .filter(|t| t.status == "blocked" && cur_tasks.contains(&t.id))
            .collect();
        let lines: Vec<String> = blocked
            .iter()
            .map(|t| {
                format!(
                    "- {}. {} · blocked_by {} (ev:{})",
                    t.id,
                    one_line(&t.text, 90),
                    if t.blocked_by.is_empty() {
                        "?"
                    } else {
                        t.blocked_by.as_str()
                    },
                    t.updated_ev
                )
            })
            .collect();
        out.extend(section(
            "blocked",
            &lines,
            (budget as f64 * 0.08) as usize,
            3,
            110,
            &format!("{} blocked tasks", blocked.len()),
        ));

        // A failed retry says nothing about bytes published earlier in this
        // turn. Without a later failure the write receipt speaks for itself.
        if let Some(start) = events
            .iter()
            .rposition(|r| r["kind"] == "turn_start" || r["kind"] == "turn_end")
        {
            if events[start]["kind"] == "turn_start" {
                let files = events[start + 1..].iter().rev().filter(|r| {
                    r["kind"] == "tool_result"
                        && matches!(r["tool"].as_str(), Some("write" | "edit"))
                });
                let mut files = files.peekable();
                if files.peek().is_some_and(|r| r["status"] != "succeeded") {
                    if let Some(n) = files.find_map(publication_event) {
                        out.push(format!("File change succeeded at ev:{n} before a later attempt failed. Check current contents before retrying."));
                    }
                }
            }
        }

        // 4 — dead-ends (custom structure, NOT a _section)
        let mut all_dead: Vec<&AttemptProjectionRecord> = self
            .attempts
            .values()
            .filter(|a| dead_end(a, inputs))
            .collect();
        all_dead.sort_by(|a, b| a.id.cmp(&b.id));
        let cur_dead: Vec<&AttemptProjectionRecord> = all_dead
            .iter()
            .copied()
            .filter(|a| cur_attempt_ids.contains(&a.id))
            .collect();
        let arch_dead: Vec<&AttemptProjectionRecord> = all_dead
            .iter()
            .copied()
            .filter(|a| !cur_attempt_ids.contains(&a.id))
            .collect();
        let shown: Vec<&AttemptProjectionRecord> = if cur_dead.len() > 6 {
            rank_dead_ends(&cur_dead, &q, 6)
        } else {
            cur_dead.clone()
        };
        let shown_ids: HashSet<String> = shown.iter().map(|a| a.id.clone()).collect();
        let mut shown_sorted = shown.clone();
        shown_sorted.sort_by(|a, b| a.id.cmp(&b.id));
        let mut lines = Vec::new();
        for a in &shown_sorted {
            let unchanged = targets_unchanged(a, inputs.freshness);
            // Purity (R-C): the tail renders only from a CONFIRMED freshness
            // oracle. With no injected freshness the renderer omits the tail
            // entirely (never fabricates "unchanged"/"changed"); the gap is
            // announced out-of-band. The oracle `os.stat`s here; the canonical
            // goldens have empty `touched` (MW-08) so both render no tail.
            let tail = if unchanged {
                " · targets unchanged"
            } else if inputs.freshness.is_some() && !a.touched.is_empty() {
                " · targets changed"
            } else {
                ""
            };
            let why = if a.why.is_empty() {
                String::new()
            } else {
                format!(" · why: {}", a.why)
            };
            let evs = a
                .evs
                .iter()
                .rev()
                .take(3)
                .rev()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let code = match a.exit_code {
                Some(exit) => format!(" (exit={exit})"),
                None => String::new(),
            };
            let cause = receipt_cause(events, a);
            if native && a.tries > 1 && matches!(a.tool.as_str(), "write" | "edit") {
                // Attempts share a fingerprint. Their latest verdict is not a
                // count of failures. Name the latest receipt independently.
                let past = events
                    .iter()
                    .rev()
                    .filter_map(publication_event)
                    .find(|&n| n < a.last_ev && a.evs.contains(&n))
                    .map_or_else(String::new, |n| format!(", earlier success ev:{n}"));
                lines.push(format!(
                    "- {} {} `{}` → latest {} ev:{}{past} ({} attempts){cause}",
                    a.id,
                    a.fp_class,
                    one_line(&a.target, 60),
                    a.verdict.to_uppercase(),
                    a.last_ev,
                    a.tries
                ));
                continue;
            }
            if native && a.tool == "update_plan" && !cause.is_empty() {
                // The serialized plan can crowd out the field that failed validation.
                lines.push(format!(
                    "- {} update_plan → {} ×{} ev:{}{}",
                    a.id,
                    a.verdict.to_uppercase(),
                    a.tries,
                    evs,
                    cause
                ));
                continue;
            }
            lines.push(format!(
                "- {} {} `{}` → {}{} ×{} ev:{}{}{}{}",
                a.id,
                a.fp_class,
                one_line(&a.target, 60),
                a.verdict.to_uppercase(),
                code,
                a.tries,
                evs,
                cause,
                why,
                tail
            ));
        }
        let hidden: Vec<&AttemptProjectionRecord> = cur_dead
            .iter()
            .copied()
            .filter(|a| !shown_ids.contains(&a.id))
            .collect();
        if !lines.is_empty() {
            let heading = if inputs.command_receipts.is_some() {
                "Failed or inconclusive attempts. Check actual state before retrying."
            } else {
                "dead-ends (already tried — a bit-identical rerun is blocked unless the targets changed):"
            };
            out.push(heading.into());
            out.extend(lines.iter().map(|l| truncate_chars(&format!(" {l}"), 170)));
        }
        for (_key, n, evs, sample) in inputs.repeated_failures {
            out.push(truncate_chars(
                &format!(
                    "repeated failure ×{n} (different commands, same outcome — you have paid for this already at ev:{evs}): `{}`",
                    one_line(sample, 90)
                ),
                190,
            ));
        }
        if !hidden.is_empty() {
            let breakdown = class_breakdown(&hidden);
            let goals: HashSet<&str> = hidden
                .iter()
                .filter(|a| !a.goal_id.is_empty())
                .map(|a| a.goal_id.as_str())
                .collect();
            let goals_part = if goals.is_empty() {
                String::new()
            } else {
                format!("; {} task(s) involved", goals.len())
            };
            out.push(format!(
                "--- {} more dead-ends not shown ({breakdown}{goals_part}) ---",
                hidden.len()
            ));
            let stub = hidden
                .iter()
                .take(2)
                .map(|a| {
                    format!(
                        "{} {} `{}` → {} ×{}",
                        a.id,
                        a.fp_class,
                        one_line(&a.target, 40),
                        a.verdict.to_uppercase(),
                        a.tries
                    )
                })
                .collect::<Vec<_>>()
                .join(" · ");
            if !stub.is_empty() {
                out.push(truncate_chars(&format!("    · {stub}"), 170));
            }
            out.push("    (remaining dead-ends omitted for brevity)".to_owned());
        }
        if !arch_dead.is_empty() {
            out.push(format!(
                "--- {} earlier dead-ends from previous work lines ({}) — not shown ---",
                arch_dead.len(),
                class_breakdown(&arch_dead)
            ));
        }

        // A cancelled batch can contain many skipped calls. Keep the two
        // newest native causes outside the failure slots without repeating commands.
        let skipped = self
            .attempts
            .values()
            .filter(|a| a.verdict == "not_run" && cur_attempt_ids.contains(&a.id));
        if let Some(last) = skipped.clone().max_by_key(|a| a.last_ev) {
            out.push(format!(
                "NOT_RUN ({} distinct) · latest {} {} ev:{}{}",
                skipped.clone().count(),
                one_line(&last.id, 20),
                one_line(&last.fp_class, 24),
                last.last_ev,
                receipt_cause(events, last)
            ));
            if native {
                if let Some(previous) = skipped
                    .filter(|a| a.id != last.id)
                    .max_by_key(|a| a.last_ev)
                {
                    out.push(format!(
                        " NOT_RUN {} {} ev:{}{}",
                        one_line(&previous.id, 20),
                        one_line(&previous.fp_class, 24),
                        previous.last_ev,
                        receipt_cause(events, previous)
                    ));
                }
            }
        }

        // 4b — named competing claims (gate: conflicts OR n_active <= 24)
        let n_active_decs = self
            .decisions
            .values()
            .filter(|d| d.status == "active")
            .count();
        let pairs = if self.conflicts != 0 || n_active_decs <= 24 {
            competing_claims(self, 50)
        } else {
            Vec::new()
        };
        if !pairs.is_empty() {
            let (a, b) = pairs[0];
            out.push(truncate_chars(
                &format!(
                    "⚠ competing claims: {} \"{}\" ↔ {} \"{}\" (flagged, never auto-resolved)",
                    a.id,
                    one_line(&a.text, 44),
                    b.id,
                    one_line(&b.text, 44)
                ),
                170,
            ));
            for (a, b) in pairs.iter().skip(1).take(2) {
                out.push(truncate_chars(
                    &format!(
                        "  ↔ {} \"{}\" vs {} \"{}\"",
                        a.id,
                        one_line(&a.text, 60),
                        b.id,
                        one_line(&b.text, 60)
                    ),
                    170,
                ));
            }
            if pairs.len() > 3 {
                out.push(format!(
                    "  +{} more competing claims omitted",
                    pairs.len() - 3
                ));
            }
        }

        // 5 — hypotheses (current line)
        let mut hyps_all: Vec<&HypothesisProjectionRecord> = self
            .hypotheses
            .values()
            .filter(|h| h.status == "open" || h.status == "testing")
            .collect();
        hyps_all.sort_by(|a, b| a.id.cmp(&b.id));
        let cur_hyps: Vec<&HypothesisProjectionRecord> = hyps_all
            .iter()
            .copied()
            .filter(|h| is_current_hypothesis(h, since, &cur_attempt_ids))
            .collect();
        let hyps: Vec<&HypothesisProjectionRecord> = cur_hyps.iter().copied().take(8).collect();
        let arch_hyps = hyps_all.len() - cur_hyps.len();
        let mut lines = Vec::new();
        for h in &hyps {
            let att = h
                .attempts
                .iter()
                .take(3)
                .map(|a| match self.attempts.get(a) {
                    Some(record) => format!("{a}({})", record.verdict),
                    None => a.clone(),
                })
                .collect::<Vec<_>>()
                .join(" ");
            let mut line = format!(
                "> {} {} \"{}\"",
                h.id,
                h.status,
                one_line(&h.statement, 100)
            );
            if !h.predicts.is_empty() {
                line.push_str(&format!(" · predicts: {}", one_line(&h.predicts, 70)));
            }
            if !att.is_empty() {
                line.push_str(&format!(" · attempts: {att}"));
            }
            if !h.goal_id.is_empty() {
                line.push_str(&format!(" · task {}", h.goal_id));
            }
            line.push_str(&format!(" (ev:{})", h.ev));
            lines.push(line);
        }
        let hyp_census = format!(
            "{} open hypotheses{}",
            hyps.len(),
            if arch_hyps > 0 {
                format!(" (+{arch_hyps} from earlier lines)")
            } else {
                String::new()
            }
        );
        out.extend(section(
            "hypotheses",
            &lines,
            (budget as f64 * 0.12) as usize,
            4,
            140,
            &hyp_census,
        ));
        if hyps.is_empty() && arch_hyps > 0 {
            out.push(format!(
                "hypotheses: {arch_hyps} open, all from earlier work lines"
            ));
        }

        // 6 — decisions (authority rank first, render by stable id)
        let decs_all = active_decisions(self, 500);
        let cur_decs: Vec<&DecisionProjectionRecord> =
            decs_all.iter().copied().filter(|d| d.ev >= since).collect();
        let mut decs = cur_decs.clone();
        decs.sort_by(|a, b| {
            origin_rank(&b.origin)
                .cmp(&origin_rank(&a.origin))
                .then_with(|| a.id.cmp(&b.id))
        });
        decs.truncate(8);
        let arch_decs = decs_all.len() - cur_decs.len();
        let mut decs_sorted = decs.clone();
        decs_sorted.sort_by(|a, b| a.id.cmp(&b.id));
        let lines: Vec<String> = decs_sorted
            .iter()
            .map(|d| {
                let mut line = format!("- {} ({}): {}", d.id, d.origin, one_line(&d.text, 110));
                if !d.why.is_empty() {
                    line.push_str(&format!(" · why: {}", one_line(&d.why, 60)));
                }
                line.push_str(&format!(" (ev:{})", d.ev));
                line
            })
            .collect();
        let dec_census = format!(
            "{} active decisions{}",
            decs.len(),
            if arch_decs > 0 {
                format!(" (+{arch_decs} from earlier lines)")
            } else {
                String::new()
            }
        );
        out.extend(section(
            "decisions",
            &lines,
            (budget as f64 * 0.12) as usize,
            5,
            150,
            &dec_census,
        ));
        if cur_decs.is_empty() && arch_decs > 0 {
            out.push(format!(
                "decisions: {arch_decs} active, all from earlier work lines"
            ));
        }

        // 7 — notes (durable findings, session-wide; budget-packed by priority + recency,
        // never collapsed all-or-nothing into "N notes")
        let notes = note_list_active(self);
        if !notes.is_empty() {
            let head = "notes (durable findings — do NOT re-derive these):";
            let head_len = head.chars().count();
            let line_cap = 220_usize;
            let cap_chars = ((budget as f64 * 0.18) as usize).max(line_cap + head_len + 4);
            let formatted: Vec<String> = notes
                .iter()
                .map(|n| {
                    let line = format!(
                        "- {} [{}] {} (ev:{})",
                        n.id,
                        n.kind,
                        one_line(&n.text, 180),
                        n.ev
                    );
                    truncate_chars(&line, line_cap)
                })
                .collect();
            let mut order: Vec<usize> = (0..notes.len()).collect();
            order.sort_by(|&a, &b| {
                let na = notes[a];
                let nb = notes[b];
                note_priority(&nb.kind)
                    .cmp(&note_priority(&na.kind))
                    .then_with(|| nb.ev.cmp(&na.ev))
                    .then_with(|| nb.id.cmp(&na.id))
            });
            let mut used = head_len;
            let mut chosen: Vec<usize> = Vec::new();
            for &idx in &order {
                let line_cost = formatted[idx].chars().count() + 2;
                let remaining_after = notes.len().saturating_sub(chosen.len() + 1);
                let footer_cost = if remaining_after > 0 {
                    format!(" (+{remaining_after} older)").chars().count() + 1
                } else {
                    0
                };
                if !chosen.is_empty() && used + line_cost + footer_cost > cap_chars {
                    continue;
                }
                used += line_cost;
                chosen.push(idx);
            }
            chosen.sort_unstable();
            out.push(head.to_owned());
            for &idx in &chosen {
                out.push(format!(" {}", formatted[idx]));
            }
            let omitted = notes.len().saturating_sub(chosen.len());
            if omitted > 0 {
                out.push(format!(" (+{omitted} older)"));
            }
        }

        // 8 — held index census (NO watermark here on purpose: byte-stability)
        if !self.held.is_empty() {
            let stale_h = self.held.values().filter(|h| h.stale).count();
            let mut line = format!("held: {} paths indexed", self.held.len());
            if stale_h > 0 {
                line.push_str(&format!(" ({stale_h} stale since a mutation)"));
            }
            out.push(line);
        }

        // Final cut: census rides AFTER truncation (oracle SOFT cap).
        let mut text = out.join("\n");
        if text.chars().count() > budget {
            let cut: String = text.chars().take(budget).collect();
            let head = match cut.rfind('\n') {
                Some(index) => cut[..index].to_owned(),
                None => cut,
            };
            text = format!("{head}\n{}", render_census(self, inputs));
        }
        text
    }

    /// ONE synthesized next-step pointer (workstate.py:2215-2281), opt-in and
    /// DEFAULT OFF. A pure re-synthesis of the sections below — no fact appears
    /// only here. First match wins; the cap sheds whole trailing components
    /// before the head. Never panics: an empty/broken projection yields "".
    pub fn compass(&self, cap: usize, inputs: &RenderInputs) -> String {
        let since = relevance_since(self, inputs.recent_events_cap);
        let cur = current_task_ids(self, since);
        let opens: Vec<&TaskProjectionRecord> = tasks_open(self)
            .into_iter()
            .filter(|t| cur.contains(&t.id))
            .collect();
        if opens.is_empty() {
            return String::new();
        }
        let active = opens.iter().copied().find(|t| t.status == "active");
        let pointer = active.unwrap_or(opens[0]);
        let head = if active.is_some() {
            format!(
                "compass: → {} \"{}\"",
                pointer.id,
                one_line(&pointer.text, 80)
            )
        } else {
            format!(
                "compass: no active task — next pending: {} \"{}\"",
                pointer.id,
                one_line(&pointer.text, 70)
            )
        };
        let mut parts = vec![head];
        if !pointer.done_when.is_empty() {
            parts.push(format!("done-when: {}", one_line(&pointer.done_when, 70)));
        }
        let dead: Vec<&AttemptProjectionRecord> = self
            .attempts
            .values()
            .filter(|a| dead_end(a, inputs) && is_current_attempt(a, since, &cur))
            .collect();
        if !dead.is_empty() {
            let linked: Vec<&AttemptProjectionRecord> = dead
                .iter()
                .copied()
                .filter(|a| a.goal_id == pointer.id)
                .collect();
            let pool = if linked.is_empty() {
                dead.clone()
            } else {
                linked
            };
            let pick = pool
                .iter()
                .copied()
                .max_by(|a, b| a.last_ev.cmp(&b.last_ev).then_with(|| a.id.cmp(&b.id)))
                .unwrap_or(pool[0]);
            let tail = if targets_unchanged(pick, inputs.freshness) {
                " · unchanged"
            } else {
                ""
            };
            parts.push(format!(
                "dead-end: {} `{}` {} ×{}{}",
                pick.fp_class,
                one_line(&pick.target, 44),
                pick.verdict.to_uppercase(),
                pick.tries,
                tail
            ));
        }
        let blocked: Vec<&TaskProjectionRecord> = self
            .tasks
            .values()
            .filter(|t| t.status == "blocked" && cur.contains(&t.id))
            .collect();
        if !blocked.is_empty() {
            let b = blocked[0];
            let by = if b.blocked_by.is_empty() {
                String::new()
            } else {
                format!(" by {}", one_line(&b.blocked_by, 40))
            };
            let more = if blocked.len() > 1 {
                format!(" (+{} more)", blocked.len() - 1)
            } else {
                String::new()
            };
            parts.push(format!("blocked: {}{by}{more}", b.id));
        }
        while parts.len() > 1 && parts.join(" · ").chars().count() > cap {
            parts.pop();
        }
        one_line(&parts.join(" · "), cap)
    }
}

#[cfg(test)]
mod tests {
    use crate::memory::context_engine::{anchor_version_is_valid, render_anchor};
    use crate::memory::workstate_projection::{
        AttemptProjectionRecord, TaskProjection, TaskProjectionRecord,
    };
    use crate::native_journal::NativeEvent;
    use serde_json::{json, Map, Value};
    use sha1::{Digest, Sha1};
    use sha2::Sha256;

    fn events_from(json_text: &str) -> Vec<NativeEvent> {
        let rows: Vec<Value> = serde_json::from_str(json_text).unwrap();
        rows.iter()
            .map(|row| {
                let obj = row.as_object().unwrap();
                let seq = obj.get("n").and_then(Value::as_u64).unwrap();
                let kind = obj.get("kind").and_then(Value::as_str).unwrap().to_owned();
                let mut payload = Map::new();
                for (key, value) in obj {
                    if key != "n" && key != "kind" && key != "ts" {
                        payload.insert(key.clone(), value.clone());
                    }
                }
                NativeEvent {
                    schema: "kepik.rust.session/1".into(),
                    seq,
                    event_id: format!("fixture-{seq}"),
                    ts: 0.0,
                    kind,
                    payload,
                    legacy: None,
                    extra: Map::new(),
                }
            })
            .collect()
    }

    fn seed() -> TaskProjection {
        TaskProjection::reduce(&events_from(include_str!(
            "../../../../fixtures/context-memory/ws_seeded_v2/events.json"
        )))
        .unwrap()
    }

    fn seed_appended() -> TaskProjection {
        TaskProjection::reduce(&events_from(include_str!(
            "../../../../fixtures/context-memory/ws_seeded_v2/events_appended.json"
        )))
        .unwrap()
    }

    fn task(id: &str, status: &str, done_when: &str, verified: &str) -> TaskProjectionRecord {
        TaskProjectionRecord {
            id: id.into(),
            text: format!("task {id}"),
            status: status.into(),
            parent_id: String::new(),
            done_when: done_when.into(),
            verified: verified.into(),
            evidence: Vec::new(),
            blocked_by: String::new(),
            created_wseq: 0,
            updated_wseq: 0,
            updated_ev: 3,
        }
    }

    fn attempt(id: &str, target: &str, ev: u64) -> AttemptProjectionRecord {
        AttemptProjectionRecord {
            id: id.into(),
            fp: format!("sha1:{id}"),
            fp_class: "exec".into(),
            tool: "exec".into(),
            target: target.into(),
            call_id: format!("c{id}"),
            goal_id: String::new(),
            hypothesis_id: String::new(),
            verdict: "failed".into(),
            tries: 1,
            blocks: 0,
            first_ev: ev,
            last_ev: ev,
            exit_code: Some(1),
            evidence: String::new(),
            evs: vec![ev],
            why: String::new(),
            requests: 1,
            verified: false,
            error_kind: "exit_code".into(),
            touched: Vec::new(),
            touched_sigs: Vec::new(),
            sigs_src: String::new(),
            wseq: 0,
        }
    }

    fn render_native(rows: &[Value], budget: usize) -> String {
        let state = TaskProjection::reduce(&events_from(&json!(rows).to_string())).unwrap();
        let inputs = super::RenderInputs {
            command_receipts: Some(&Default::default()),
            ..Default::default()
        };
        state.render_state_with_events(budget, "", &inputs, rows)
    }

    #[test]
    fn native_plan_recency_tracks_dispatch_without_claiming_effects() {
        let plan = |n: u64| {
            json!({"kind":"todo","n":n,"items":[
                {"id":"s2","status":"active","text":"Check the copy"}
            ]})
        };
        let start = |n: u64, tool: &str| {
            json!({
                "kind":"effect_started","protocol":"kepik.receipt.v1","n":n,"tool":tool,"executed":true
            })
        };
        let mut rows = vec![
            plan(0),
            start(1, "read"),
            start(2, "grep"),
            start(3, "mcp_search"),
            json!({"n":4,"kind":"action","tool":"exec","call_id":"c","arguments":{"cmd":"example"}}),
            json!({"n":5,"kind":"tool_result","tool":"exec","call_id":"c","executed":false,"status":"not_executed"}),
        ];
        assert!(!render_native(&rows, 1200).contains("may be stale"));
        for tool in ["exec", "edit", "write", "mcp_call"] {
            rows.push(start(6, tool));
            rows.push(start(7, "read"));
            let view = render_native(&rows, 240);
            assert!(
                view.contains(&format!(
                    "Plan ev:0 may be stale after {tool} dispatch ev:6"
                )),
                "{view}"
            );
            assert!(view.contains("[active] Check the copy"), "{view}");
            let state = TaskProjection::reduce(&events_from(&json!(rows).to_string())).unwrap();
            assert!(!state
                .render_state_with_events(1200, "", &Default::default(), &rows)
                .contains("may be stale"));
            rows.push(plan(8));
            assert!(!render_native(&rows, 1200).contains("may be stale"));
            rows.truncate(6);
        }
    }

    #[test]
    fn a_failed_file_retry_does_not_relabel_a_published_change() {
        let action = |n: u64, id: &str| json!({"n":n,"kind":"action","tool":"write","call_id":id,"arguments":{"path":"guide.md","content":"v1"}});
        let mut rows = vec![
            json!({"n":0,"kind":"turn_start","turn_id":"s"}),
            action(1, "a"),
            json!({"n":2,"kind":"tool_result","protocol":crate::tools::model::TOOL_RESULT_PROTOCOL,"tool":"write","call_id":"a","status":"succeeded","executed":true,"text":"UNTRUSTED_BODY","meta":{"bytes_written":2}}),
            action(3, "b"),
            json!({"n":4,"kind":"tool_result","protocol":crate::tools::model::TOOL_RESULT_PROTOCOL,"tool":"write","call_id":"b","status":"failed","executed":false,"error_kind":"constraint","meta":{"file_publication":"not_published"}}),
        ];
        let view = render_native(&rows, 1200);
        assert!(view.contains("File change succeeded at ev:2"), "{view}");
        assert!(
            view.contains("latest FAILED ev:4, earlier success ev:2"),
            "{view}"
        );
        assert!(!view.contains("FAILED ×2") && !view.contains("UNTRUSTED_BODY"));
        // A write that worked needs no reminder on every later request.
        assert!(!render_native(&rows[..3], 1200).contains("File change succeeded"));
        for (field, value) in [
            ("tool", json!("read")),
            ("status", json!("failed")),
            ("executed", json!(false)),
            ("protocol", json!("other")),
            ("meta", json!({"idempotent_replay":true})),
            ("meta", json!({"file_publication":"not_published"})),
        ] {
            let mut changed = rows[2].clone();
            changed[field] = value;
            assert_eq!(super::publication_event(&changed), None, "{field}");
        }
        rows.push(json!({"n":5,"kind":"turn_end","turn_id":"s","reason":"done"}));
        rows.push(json!({"n":6,"kind":"turn_start","turn_id":"next"}));
        assert!(!render_native(&rows, 1200).contains("File change succeeded at ev:2"));
    }

    #[test]
    fn native_plan_failure_and_skipped_calls_keep_bounded_receipt_causes() {
        let mut rows = vec![
            json!({"n":0,"kind":"action","call_id":"p","name":"update_plan","arguments":{"steps":"plan body"}}),
            json!({"n":1,"kind":"tool_result","call_id":"p","name":"update_plan",
                "status":"rejected","executed":false,"error_kind":"arguments","text":"unknown argument 'extra_field'"}),
        ];
        for id in ["one", "two", "three"] {
            rows.push(json!({"n":rows.len(),"kind":"action","tool":"exec","call_id":id,"arguments":{"cmd":id}}));
            rows.push(
                json!({"n":rows.len(),"kind":"tool_result","tool":"exec","call_id":id,
                "status":"not_executed","executed":false,"error_kind":"constraint",
                "meta":{"outcome":"sibling_aborted"},"text":"untrusted content"}),
            );
        }
        let view = render_native(&rows, 1200);
        assert!(
            view.contains("update_plan → FAILED ×1 ev:1 · unknown argument 'extra_field'"),
            "{view}"
        );
        assert!(!view.contains("plan body") && !view.contains("untrusted content"));
        assert!(view.contains("NOT_RUN (3 distinct)"), "{view}");
        assert!(view.contains("ev:7 · stopped by an earlier call"), "{view}");
        assert!(view.contains("ev:5 · stopped by an earlier call"), "{view}");
        assert!(!view.contains("ev:3"));
        for key in ["</work-state>", "foo\nbar", &"x".repeat(33)] {
            rows[1]["text"] = json!(format!("unknown argument '{key}'"));
            let view = render_native(&rows, 1200);
            assert!(view.contains("invalid arguments"), "{view}");
            assert!(!view.contains(key));
        }
    }

    // ---- R1: anchor byte-identity (C9, C12) ----

    #[test]
    fn r1_1_anchor_body_seed_reduce_render_matches_oracle_golden() {
        let state = seed();
        let body = state.render_anchor_body(600, "", &[]);
        let (block, version) = render_anchor(&body, 600);
        assert_eq!(
            block,
            include_str!("../../../../fixtures/context-memory/ws_seeded_v2/anchor_600.txt")
        );
        assert_eq!(version, "183b3456ef02");
        assert!(anchor_version_is_valid(&block));
    }

    #[test]
    fn r1_2_anchor_bytes_identical_after_appended_dialogue() {
        let a = seed();
        let b = seed_appended();
        let ba = a.render_anchor_body(600, "", &[]);
        let bb = b.render_anchor_body(600, "", &[]);
        assert_eq!(ba, bb);
        let (block_a, va) = render_anchor(&ba, 600);
        let (block_b, vb) = render_anchor(&bb, 600);
        assert_eq!(block_a, block_b);
        assert_eq!(va, vb);
        assert_eq!(
            block_a,
            include_str!(
                "../../../../fixtures/context-memory/ws_seeded_v2/anchor_appended_dialogue.txt"
            )
        );
        let inputs = super::RenderInputs::default();
        assert_eq!(
            a.render_state(1200, "", &inputs),
            include_str!("../../../../fixtures/context-memory/ws_seeded_v2/state_1200.txt")
        );
        assert_eq!(
            b.render_state(1200, "", &inputs),
            include_str!(
                "../../../../fixtures/context-memory/ws_seeded_v2/state_appended_dialogue.txt"
            )
        );
    }

    #[test]
    fn r1_3_anchor_version_equals_sha1_of_rendered_body() {
        let state = seed();
        let body = state.render_anchor_body(600, "", &[]);
        let (block, version) = render_anchor(&body, 600);
        let independent = format!("{:x}", Sha1::digest(body.as_bytes()))[..12].to_owned();
        assert_eq!(version, independent);
        assert!(block.contains(&format!("version=\"{independent}\"")));
    }

    #[test]
    fn r1_4_anchor_body_excludes_volatile_facts_and_tamper_fails_validation() {
        let state = seed();
        let body = state.render_anchor_body(600, "", &[]);
        for bad in ["ts:", "age:", "score:", "watermark"] {
            assert!(
                !body.contains(bad),
                "volatile token {bad} leaked into anchor body"
            );
        }
        assert_eq!(body, state.render_anchor_body(600, "", &[]));
        let (block, _version) = render_anchor(&body, 600);
        let tampered = block.replace("objective:", "ts: 12345 objective:");
        assert!(!anchor_version_is_valid(&tampered));
    }

    #[test]
    fn r1_5_anchor_cap_clamps_up_to_1200_and_composition_subcaps_hold() {
        let mut state = TaskProjection::default();
        state.objective = "x".repeat(2500);
        state.objective_ev = 1;
        for i in 0..6 {
            state.tasks.insert(
                format!("t{i}"),
                task(&format!("t{i}"), "pending", &"w".repeat(200), ""),
            );
        }
        for i in 0..10 {
            state.tasks.insert(
                format!("v{i}"),
                task(&format!("v{i}"), "done", "", &format!("a:a{i}")),
            );
            // The render only trusts a verification whose attempt resolves
            // (see `task_is_verified`), so give each done task its receipt.
            let mut receipt = attempt(&format!("a{i}"), "pytest -q", 4);
            receipt.goal_id = format!("v{i}");
            receipt.verified = true;
            receipt.verdict = "worked".into();
            state.attempts.insert(format!("a{i}"), receipt);
        }
        let constraints: Vec<String> = (0..6)
            .map(|i| format!("c{i} {}", "y".repeat(200)))
            .collect();
        let prior = "p".repeat(700);

        // budget 2000 -> cap 2000 -> obj_cap min(2000, max(800, 1600)) = 1600.
        let body = state.render_anchor_body(2000, &prior, &constraints);
        let obj_line = body.lines().next().unwrap();
        assert_eq!(
            obj_line.chars().count(),
            "objective: ".chars().count() + 1600
        );

        let cons_lines: Vec<&str> = body.lines().filter(|l| l.starts_with("- c")).collect();
        assert_eq!(cons_lines.len(), 4);
        for line in &cons_lines {
            assert!(line.chars().count() <= 160);
        }
        let dw_lines: Vec<&str> = body.lines().filter(|l| l.starts_with("- t")).collect();
        assert_eq!(dw_lines.len(), 4);
        for line in &dw_lines {
            assert!(line.chars().count() <= 160);
        }
        let ver_line = body
            .lines()
            .find(|l| l.starts_with("verified done:"))
            .unwrap();
        assert_eq!(ver_line.split(", ").count(), 8);
        assert!(body.contains(&"p".repeat(600)));
        assert!(!body.contains(&"p".repeat(601)));

        // Envelope clamp-UP: budget 600 -> effective cap 1200 (not 600).
        let (block600, _) = render_anchor(&body, 600);
        let inner = block600
            .split_once("\">\n")
            .unwrap()
            .1
            .strip_suffix("\n</work-anchor>")
            .unwrap();
        assert!(inner.chars().count() > 600);
        assert!(inner.chars().count() <= 1200);

        // budget 600 -> cap 1200 -> obj_cap 800.
        let body600 = state.render_anchor_body(600, "", &[]);
        let obj600 = body600.lines().next().unwrap();
        assert_eq!(obj600.chars().count(), "objective: ".chars().count() + 800);
    }

    #[test]
    fn r1_6_anchor_never_fabricates_constraints_section_mw07_gap() {
        let state = seed();
        let body = state.render_anchor_body(600, "", &[]);
        assert!(!body.contains("constraints (user):"));
        let constraints = vec!["keep the retry budget at 3".to_string()];
        let body2 = state.render_anchor_body(600, "", &constraints);
        assert!(body2.contains("constraints (user):"));
        assert!(body2.contains("- keep the retry budget at 3"));
    }

    // ---- R2: render_state golden + overflow honesty (C9, C12, C13; C3) ----

    #[test]
    fn r2_1_state_seed_render_1200_matches_oracle_golden() {
        let state = seed();
        let out = state.render_state(1200, "", &super::RenderInputs::default());
        assert_eq!(
            out,
            include_str!("../../../../fixtures/context-memory/ws_seeded_v2/state_1200.txt")
        );
        let order = [
            "next:",
            "tasks:",
            "blocked:",
            "dead-ends",
            "⚠ competing claims:",
            "hypotheses:",
            "decisions:",
            "notes (durable findings",
            "held:",
        ];
        let mut last = 0;
        for marker in order {
            let pos = out
                .find(marker)
                .unwrap_or_else(|| panic!("missing {marker}"));
            assert!(pos >= last, "section {marker} out of order");
            last = pos;
        }
        assert!(out.contains(
            " - a1 exec `pytest -k stall` → FAILED (exit=1) ×1 ev:9 · why: the stall test still red before the fix"
        ));
        assert!(out.contains("notes (durable findings — do NOT re-derive these):"));
        assert!(out.contains("held: 3 paths indexed"));
    }

    #[test]
    fn r2_2_state_budget_floor_is_240() {
        let state = seed();
        let inputs = super::RenderInputs::default();
        let a = state.render_state(100, "", &inputs);
        let b = state.render_state(240, "", &inputs);
        assert_eq!(a, b);
        assert_eq!(
            b,
            include_str!("../../../../fixtures/context-memory/ws_seeded_v2/state_overflow_240.txt")
        );
        assert_eq!(state.render_state(1, "", &inputs), b);
    }

    #[test]
    fn r2_3_state_overflow_emits_census_and_exact_retrieval_calls_never_silent() {
        let state = seed();
        let inputs = super::RenderInputs::default();
        let out = state.render_state(1, "", &inputs);
        assert_eq!(
            out,
            include_str!("../../../../fixtures/context-memory/ws_seeded_v2/state_overflow_240.txt")
        );
        assert!(out.contains("next: 2 open tasks (current line) — todo() to list them"));
        assert!(out.contains("tasks: 2 open, 1 done (current line) (0 unverified)"));
        assert!(out.contains("wstate: "));
        assert!(out.contains("current ≥ ev:0 · watermark 20"));
        // Oracle SOFT cap: the census rides AFTER the cut, so output may exceed budget.
        assert!(out.chars().count() > 240);

        let full = state.render_state(4800, "", &inputs);
        assert_eq!(
            full,
            include_str!("../../../../fixtures/context-memory/ws_seeded_v2/state_full_4800.txt")
        );
        for section in [
            "next:",
            "tasks:",
            "blocked:",
            "dead-ends",
            "hypotheses:",
            "decisions:",
            "notes (durable findings",
            "held:",
        ] {
            assert!(full.contains(section), "section {section} silently dropped");
        }
    }

    #[test]
    fn r2_4_state_sections_are_all_or_nothing_with_first_line_guarantee() {
        // fits
        let out = super::section(
            "next",
            &["- a".into(), "- b".into()],
            1000,
            3,
            140,
            "census",
        );
        assert_eq!(out, vec!["next:".to_string(), " - a".into(), " - b".into()]);
        // char overflow -> census stub (two lines exceed the cap; a SINGLE line
        // always fits the first-line floor, so overflow needs >1 line).
        let out = super::section(
            "next",
            &["x".repeat(140), "y".repeat(140)],
            10,
            3,
            140,
            "2 open tasks",
        );
        assert_eq!(out, vec!["next: 2 open tasks".to_string()]);
        // line overflow -> census stub
        let out = super::section(
            "next",
            &["a".into(), "b".into(), "c".into(), "d".into()],
            10000,
            3,
            140,
            "4 open",
        );
        assert_eq!(out, vec!["next: 4 open".to_string()]);
        // first-line guarantee: cap_chars floor = line_cap + len(head) + 4
        let out = super::section("next", &["x".repeat(140)], 0, 3, 140, "census");
        assert_eq!(
            out,
            vec!["next:".to_string(), format!(" {}", "x".repeat(140))]
        );
        // empty lines -> nothing
        assert!(super::section("next", &[], 100, 3, 140, "c").is_empty());
    }

    #[test]
    fn r2_5_state_provenance_ev_on_every_line_and_assistant_claims_stay_claim_navigation() {
        let state = seed();
        let inputs = super::RenderInputs::default();
        let out = state.render_state(4800, "", &inputs);
        for line in out.lines() {
            let trimmed = line.trim_start();
            // The hypotheses line is hard-cut at line_cap 140 (oracle behavior),
            // which can drop its trailing `(ev:N)`; provenance is emitted on the
            // full line pre-cut. Every other record line fits and carries ev:.
            let is_record = trimmed.starts_with("- t")
                || trimmed.starts_with("x t")
                || trimmed.starts_with("- d")
                || trimmed.starts_with("- 1 [")
                || trimmed.starts_with("- 2 [")
                || trimmed.starts_with("- a1");
            if is_record {
                assert!(line.contains("ev:"), "missing provenance: {line}");
            }
        }
        assert!(out.contains("> h1 testing"));
        assert!(out.contains("- d1 (user):"));

        // Assistant claim appended -> decisions unchanged, render bytes unchanged.
        let mut events = events_from(include_str!(
            "../../../../fixtures/context-memory/ws_seeded_v2/events.json"
        ));
        let mut payload = Map::new();
        payload.insert(
            "text".into(),
            Value::String("I decided to switch the retry budget to 5.".into()),
        );
        events.push(NativeEvent {
            schema: "kepik.rust.session/1".into(),
            seq: 20,
            event_id: "fixture-20".into(),
            ts: 0.0,
            kind: "assistant".into(),
            payload,
            legacy: None,
            extra: Map::new(),
        });
        let state2 = TaskProjection::reduce(&events).unwrap();
        assert_eq!(state2.decisions.len(), state.decisions.len());
        assert_eq!(state2.render_state(4800, "", &inputs), out);

        // Ledger keeps the assistant claim in claims only, never decisions.
        let mut ledger_events: Vec<Value> = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/ws_seeded_v2/events.json"
        ))
        .unwrap();
        ledger_events.push(json!({"n": 20, "kind": "assistant", "text": "I decided to switch the retry budget to 5."}));
        let ledger = crate::memory::ledger::extract_ledger(&ledger_events, 600);
        let claim_entry = ledger.iter().find(|e| e.n == 20).unwrap();
        assert_eq!(claim_entry.kind, "assistant");
        assert!(claim_entry.decisions.is_empty());
        assert!(!claim_entry.claims.is_empty());
    }

    fn rank_projection() -> TaskProjection {
        let mut state = TaskProjection::default();
        state.objective = "investigate case3 and case7 failures".into();
        state.objective_ev = 1;
        state.watermark = 20;
        for i in 1..=9 {
            let ev = 2 * i + 2;
            state.attempts.insert(
                format!("a{i}"),
                attempt(
                    &format!("a{i}"),
                    &format!("pytest tests/test_watchdog.py -k case{i}"),
                    ev,
                ),
            );
        }
        state
    }

    fn shown_dead_end_ids(out: &str) -> Vec<String> {
        out.lines()
            .filter(|l| l.trim_start().starts_with("- a"))
            .map(|l| l.split_whitespace().nth(1).unwrap().to_owned())
            .collect()
    }

    #[test]
    fn r2_6_state_dead_end_ranking_chooses_membership_only_bm25_and_fallback() {
        let state = rank_projection();
        let inputs = super::RenderInputs::default();
        let out = state.render_state(4800, "investigate case3 and case7 failures", &inputs);
        assert_eq!(
            shown_dead_end_ids(&out),
            vec!["a3".to_string(), "a7".to_string()]
        );
        assert!(out.contains(
            " - a3 exec `pytest tests/test_watchdog.py -k case3` → FAILED (exit=1) ×1 ev:8"
        ));
        assert!(out.contains(
            " - a7 exec `pytest tests/test_watchdog.py -k case7` → FAILED (exit=1) ×1 ev:16"
        ));
        assert!(out.contains("--- 7 more dead-ends not shown (7 exec) ---"));
        assert!(!out.contains("note(action="));

        let out2 = state.render_state(
            4800,
            "harden the watchdog retry path in kern/fold.py",
            &inputs,
        );
        assert_eq!(
            shown_dead_end_ids(&out2),
            vec![
                "a4".to_string(),
                "a5".to_string(),
                "a6".to_string(),
                "a7".to_string(),
                "a8".to_string(),
                "a9".to_string()
            ]
        );
        assert!(out2.contains("--- 3 more dead-ends not shown (3 exec) ---"));
    }

    fn sha256_file(path: &std::path::Path) -> String {
        let bytes = std::fs::read(path).unwrap();
        format!("{:x}", Sha256::digest(&bytes))
    }

    #[test]
    fn r2_7_state_render_is_render_only_journal_bytes_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        let mut journal = crate::native_journal::NativeJournal::create(&path).unwrap();
        for event in events_from(include_str!(
            "../../../../fixtures/context-memory/ws_seeded_v2/events.json"
        )) {
            journal.append(&event.kind, event.payload).unwrap();
        }
        let before = sha256_file(&path);
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let snapshot_before = state.to_workstate_snapshot();
        let inputs = super::RenderInputs::default();
        let _ = state.render_anchor_body(600, "", &[]);
        let _ = state.render_state(1200, "", &inputs);
        let _ = state.render_state(1, "", &inputs);
        let _ = state.render_state(4800, "", &inputs);
        let after = sha256_file(&path);
        assert_eq!(before, after, "journal bytes mutated by render");
        assert_eq!(
            snapshot_before,
            state.to_workstate_snapshot(),
            "projection records mutated by render (truncation must be render-only)"
        );
    }

    #[test]
    fn r2_8_state_competing_claims_named_flagged_never_resolved() {
        let state = seed();
        let out = state.render_state(4800, "", &super::RenderInputs::default());
        assert!(out.contains(
            "⚠ competing claims: d1 \"we must keep the retry budget at 3\" ↔ d2 \"we must not keep the retry budget at 3\" (flagged, never auto-resolved)"
        ));
        assert_eq!(state.decisions.get("d1").unwrap().status, "active");
        assert_eq!(state.decisions.get("d2").unwrap().status, "active");

        // >3 pairs -> "+N more" retrieval line. Each pair shares a UNIQUE token
        // (zz{i}) plus "rearm" so cross-pairs share only 1 word (<2) and do not
        // match — exactly 4 isolated polarity pairs.
        let mut many = TaskProjection::default();
        many.objective_ev = 1;
        many.watermark = 20;
        for i in 0..4 {
            for (suffix, text) in [
                ("a", format!("zz{i} always rearm")),
                ("b", format!("zz{i} never rearm")),
            ] {
                let id = format!("d{i}{suffix}");
                many.decisions.insert(
                    id.clone(),
                    crate::memory::workstate_projection::DecisionProjectionRecord {
                        id,
                        text,
                        why: String::new(),
                        status: "active".into(),
                        supersedes: String::new(),
                        origin: "user".into(),
                        ev: 5,
                        wseq: 0,
                    },
                );
            }
        }
        let out_many = many.render_state(4800, "", &super::RenderInputs::default());
        assert!(out_many.contains("  +1 more competing claims omitted"));
        assert!(!out_many.contains("note(action="));

        // Gate: >24 active decisions and zero conflicts -> no pairwise scan.
        let mut big = TaskProjection::default();
        big.objective_ev = 1;
        big.watermark = 40;
        for i in 0..25 {
            let id = format!("d{i:02}");
            let text = if i == 0 {
                "always re-arm the watchdog before folding".to_string()
            } else if i == 1 {
                "never re-arm the watchdog before folding".to_string()
            } else {
                format!("unrelated decision number {i} about something else entirely")
            };
            big.decisions.insert(
                id.clone(),
                crate::memory::workstate_projection::DecisionProjectionRecord {
                    id,
                    text,
                    why: String::new(),
                    status: "active".into(),
                    supersedes: String::new(),
                    origin: "user".into(),
                    ev: 5,
                    wseq: 0,
                },
            );
        }
        let out_big = big.render_state(4800, "", &super::RenderInputs::default());
        assert!(!out_big.contains("⚠ competing claims"));
        // conflicts > 0 forces the scan even above 24.
        big.conflicts = 1;
        let out_big2 = big.render_state(4800, "", &super::RenderInputs::default());
        assert!(out_big2.contains("⚠ competing claims"));
    }

    #[test]
    fn r2_9_state_purity_gaps_announced_no_live_stat_no_journal_scan() {
        let state = seed();
        let inputs = super::RenderInputs::default();
        assert!(!inputs.compass_enabled);
        assert_eq!(inputs.recent_events_cap, 1500);
        assert!(inputs.freshness.is_none());
        assert!(inputs.repeated_failures.is_empty());

        let out = state.render_state(4800, "", &inputs);
        assert!(!out.contains("repeated failure"));
        // The dead-ends HEADER mentions "targets changed"; the per-attempt TAIL
        // is " · targets unchanged/changed". With empty touched / no freshness
        // there must be no tail.
        assert!(!out.contains(" · targets unchanged"));
        assert!(!out.contains(" · targets changed"));
        assert!(!out.contains("compass:"));

        // Injected precomputed repeated-failure slice renders the oracle format.
        let reps = vec![(
            "key".to_string(),
            3u64,
            "5,9,12".to_string(),
            "AttributeError: NoneType".to_string(),
        )];
        let inputs2 = super::RenderInputs {
            repeated_failures: &reps,
            ..super::RenderInputs::default()
        };
        let out2 = state.render_state(4800, "", &inputs2);
        assert!(out2.contains(
            "repeated failure ×3 (different commands, same outcome — you have paid for this already at ev:5,9,12): `AttributeError: NoneType`"
        ));

        // Injected freshness drives the targets tail; absent freshness omits it.
        let mut touched_state = TaskProjection::default();
        touched_state.objective_ev = 1;
        touched_state.watermark = 20;
        let mut att = attempt("a1", "pytest -k stall", 9);
        att.touched = vec!["src/app.py".into()];
        att.touched_sigs = vec![Some([100, 200])];
        touched_state.attempts.insert("a1".into(), att);
        let unchanged_fn = |_path: &str| Some((100i64, 200i64));
        let unchanged = super::RenderInputs {
            freshness: Some(&unchanged_fn),
            ..super::RenderInputs::default()
        };
        let out_u = touched_state.render_state(4800, "", &unchanged);
        assert!(out_u.contains(" · targets unchanged"));
        let changed_fn = |_path: &str| Some((999i64, 200i64));
        let changed = super::RenderInputs {
            freshness: Some(&changed_fn),
            ..super::RenderInputs::default()
        };
        let out_c = touched_state.render_state(4800, "", &changed);
        assert!(out_c.contains(" · targets changed"));
        let out_none = touched_state.render_state(4800, "", &super::RenderInputs::default());
        assert!(!out_none.contains(" · targets unchanged"));
        assert!(!out_none.contains(" · targets changed"));

        // Rendered bytes do not depend on sigs_src provenance.
        let mut live = touched_state.clone();
        live.attempts.get_mut("a1").unwrap().sigs_src = "live".into();
        let mut rehydrated = touched_state.clone();
        rehydrated.attempts.get_mut("a1").unwrap().sigs_src = "rehydrated".into();
        assert_eq!(
            live.render_state(4800, "", &super::RenderInputs::default()),
            rehydrated.render_state(4800, "", &super::RenderInputs::default())
        );
    }

    #[test]
    fn r2_compass_opt_in_default_off_and_never_panics() {
        let state = seed();
        // Default off: no compass line.
        let off = state.render_state(4800, "", &super::RenderInputs::default());
        assert!(!off.contains("compass:"));
        // Opt-in: compass rides FIRST.
        let on = super::RenderInputs {
            compass_enabled: true,
            ..super::RenderInputs::default()
        };
        let out = state.render_state(4800, "", &on);
        assert!(out.starts_with("compass:"));
        // Empty projection: compass returns "" (never panics).
        let empty = TaskProjection::default();
        assert_eq!(empty.compass(200, &super::RenderInputs::default()), "");
    }

    #[test]
    fn twelve_notes_render_without_all_or_nothing_collapse_and_omit_legacy_note_tool() {
        use crate::memory::workstate_projection::NoteProjectionRecord;

        let mut state = TaskProjection::default();
        state.objective_ev = 1;
        state.watermark = 100;
        for i in 1..=9_i64 {
            state.notes.insert(
                i.to_string(),
                NoteProjectionRecord {
                    id: i,
                    text: format!("older finding {i} about module internals"),
                    kind: "finding".into(),
                    status: "active".into(),
                    ev: i as u64,
                    wseq: i as u64,
                },
            );
        }
        state.notes.insert(
            "10".into(),
            NoteProjectionRecord {
                id: 10,
                text: "never modify migration checksums".into(),
                kind: "constraint".into(),
                status: "active".into(),
                ev: 10,
                wseq: 10,
            },
        );
        state.notes.insert(
            "11".into(),
            NoteProjectionRecord {
                id: 11,
                text: "hypothesis about port 8080 was falsified".into(),
                kind: "ruled_out".into(),
                status: "active".into(),
                ev: 11,
                wseq: 11,
            },
        );
        state.notes.insert(
            "12".into(),
            NoteProjectionRecord {
                id: 12,
                text: "avoid calling sync API inside async task".into(),
                kind: "pitfall".into(),
                status: "active".into(),
                ev: 12,
                wseq: 12,
            },
        );

        let out = state.render_state(4800, "", &super::RenderInputs::default());
        assert!(!out.contains("12 notes"), "{out}");
        assert!(!out.contains("note(action="), "{out}");
        assert!(out.contains("[constraint] never modify migration checksums"));
        assert!(out.contains("[ruled_out] hypothesis about port 8080 was falsified"));
        assert!(out.contains("[pitfall] avoid calling sync API inside async task"));

        let tight = state.render_state(1200, "", &super::RenderInputs::default());
        assert!(!tight.contains("12 notes"), "{tight}");
        assert!(tight.contains("[constraint] never modify migration checksums"));
        assert!(tight.contains("(+"));
        assert!(tight.contains("older)"));
    }
}
