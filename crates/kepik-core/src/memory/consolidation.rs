//! S6 — pure R2 consolidation candidate derivation (`workstate.py:3236-3363`).
//!
//! R2 is Python's deterministic consolidation pass: verified commands,
//! receipt-embedded decision facts, procedural recipes (failure → success
//! pairs) and one session digest. This module derives the CANDIDATES and the
//! count policy only.
//!
//! PURE: no environment, no clock, no filesystem, no journal, no SQLite, no
//! `StagedProjectMemory`. The staged write, the throttle state file, the
//! settings/env resolution, the store queries and the session id are F6-owned
//! and enter as arguments (`InsightInputs`, `ConsolidationInputs`,
//! `ClusterRow`, the active `(topic, key)` set).
//!
//! Two policy points that are easy to get wrong:
//!
//! * the 6-slot budget is SHARED between verified commands and receipt facts
//!   (`promotion_candidates` returns `verified[:limit] ++ facts_all`; the
//!   driver stops at six counted writes), while recipes (4) and the digest
//!   (1) have their own budgets;
//! * a remember-once skip is NOT counted (R2) — the fold gate DOES count its
//!   skips (OBS-4). `apply_r2_promotions` is the R2 driver seam; the fold
//!   driver stays `promotion::apply_fold_promotions`.
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use super::ledger::extract_ledger;
use super::pager;
use super::promotion::{
    apply_consolidation_promotions, sha1_hex, source_consolidation, source_receipt,
    PromotionOutcome, PromotionReport,
};

/// Python `max_events=400` (`workstate.py:3293`): the R2 window is the LAST
/// 400 events. Every entry point slices the caller's FULL event list itself.
pub const MAX_EVENTS: usize = 400;
/// Python `max_promotions=6` (`workstate.py:3239`): the budget SHARED by the
/// verified commands and the receipt facts.
pub const MAX_PROMOTIONS: usize = 6;
/// Python `max_recipes=4` (`workstate.py:3240`): an INDEPENDENT budget.
pub const MAX_RECIPES: usize = 4;
/// Python `max_insights=1` (`workstate.py:3241`): at most one session digest.
pub const MAX_INSIGHTS: usize = 1;
/// Python `window=10` (`workstate.py:2949`): the failure → success event
/// distance of a procedural recipe (INCLUSIVE).
pub const RECIPE_WINDOW_EVENTS: usize = 10;
/// Python `KEPIK_CONSOLIDATE_MIN_NEW` default (`workstate.py:3287`).
pub const DEFAULT_MIN_NEW: usize = 25;

pub const TOPIC_VERIFIED: &str = "verified";
pub const TOPIC_FACTS: &str = "facts";
pub const TOPIC_RECIPES: &str = "recipes";
pub const TOPIC_INSIGHTS: &str = "insights";

pub const KIND_PROCEDURAL: &str = "procedural";
pub const KIND_SEMANTIC: &str = "semantic";
pub const KIND_EPISODIC: &str = "episodic";

/// One promotable R2 atom. `source` and `kind` are the D08 vocabulary
/// constants — there is no caller-supplied source (C2/G2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct R2Candidate {
    /// `_one_line(...)` of the category's text template (character-capped).
    pub text: String,
    pub topic: &'static str,
    /// The content-derived key (`rc:`/`rl:`/`recipe:`/`insight:`).
    pub key: String,
    pub source: &'static str,
    pub kind: &'static str,
}

/// A successful verification run: the command, the first receipt line and the
/// event number (`workstate.py:3020-3050`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedCommand {
    pub command: String,
    pub first_line: String,
    pub n: u64,
}

/// A procedural recipe distilled from a failure → success receipt pair
/// (`workstate.py:2949-3010`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    pub trigger: String,
    pub command: String,
    pub validation: String,
    pub error_recovery: String,
    /// The event number of the FAILED receipt.
    pub ev: u64,
}

/// The store-derived inputs of the session digest (`workstate.py:3337-3353`).
/// The counts and the `ev:` refs come from the store's ACTIVE rows; the caller
/// reads them (F6) and injects them here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsightInputs {
    pub sid: String,
    pub n_verified: usize,
    pub n_facts: usize,
    pub n_dead: usize,
    /// The distinct `ev:` numbers, DESCENDING (the caller takes the top 3).
    pub refs: Vec<u64>,
}

/// One stored row offered to the duplicate clusterer
/// (`workstate.py:3053-3112`). Only UNKEYED rows are clustered.
#[derive(Debug, Clone, PartialEq)]
pub struct ClusterRow {
    pub id: String,
    pub topic: String,
    /// Empty means unkeyed (the clusterer's only input).
    pub key: String,
    pub text: String,
    pub source: String,
    pub pinned: bool,
    pub created: f64,
}

/// The non-destructive cluster decision: the loser becomes `superseded` and
/// points at the survivor. NOTHING is deleted (I7); the caller performs the
/// write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterPlan {
    pub loser_id: String,
    pub survivor_id: String,
    pub topic: String,
}

/// The injected boundary inputs of `consolidate_memory`'s skip ladder
/// (`workstate.py:3266-3292`): the environment/settings, the throttle state
/// file and the memory root are resolved by the caller, never read here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidationInputs {
    /// `KEPIK_CONSOLIDATE` resolved by the caller.
    pub enabled: bool,
    /// `force=True` bypasses the throttle.
    pub force: bool,
    /// The session has events.
    pub has_events: bool,
    /// The memory root resolved.
    pub has_root: bool,
    /// The highest event number in the session.
    pub last_n: u64,
    /// The `event_n` of the last pass (throttle state file).
    pub state_event_n: u64,
    /// `KEPIK_CONSOLIDATE_MIN_NEW` (at least 1).
    pub min_new: usize,
}

/// Python `_one_line` (`workstate.py:73-79`): collapse every whitespace run
/// (Python's set, U+001C..U+001F included) to one space, strip the ends, then
/// cap at CHARACTERS — over the cap the text is cut to `cap - 1` characters and
/// a single U+2026 HORIZONTAL ELLIPSIS is appended.
pub fn py_one_line(text: &str, cap: usize) -> String {
    let collapsed = pager::py_split_normalize(text);
    if collapsed.chars().count() <= cap {
        return collapsed;
    }
    let mut out: String = collapsed.chars().take(cap.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

/// Python `workstate._norm_text` (`workstate.py:95-96`): `lower()` FIRST, then
/// every character that is neither a Python `\w` (Unicode alphanumerics plus
/// `_`) nor a Python `\s` becomes a space, then the whitespace runs collapse.
///
/// This is NOT `memory._norm_text` (casefold + punctuation REMOVED) and not
/// the ASCII-only filters of the project reader/writer: the R2 keys are
/// Unicode-exact.
pub fn py_workstate_norm(text: &str) -> String {
    let lowered = text.to_lowercase();
    let mut mapped = String::with_capacity(lowered.len());
    for ch in lowered.chars() {
        if non_word_non_space(ch) {
            mapped.push(' ');
        } else {
            mapped.push(ch);
        }
    }
    pager::py_split_normalize(&mapped)
}

/// Python `_sha1(text, n)` (`workstate.py:73-75`): SHA-256's little sibling —
/// SHA-1 over the UTF-8 bytes, hex, first `n` characters.
pub fn py_sha1(text: &str, n: usize) -> String {
    sha1_hex(text, n)
}

/// Python's `[^\w\s]` test (`workstate.py:95`).
fn non_word_non_space(ch: char) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(&format!(
            "[^{}{}]",
            pager::PY_WORD_CLASS,
            pager::PY_SPACE_CLASS
        ))
        .expect("python non-word class")
    });
    re.is_match(&ch.to_string())
}

/// Python `_VERIFY_CMD_RE` (`workstate.py:2919-2923`, case-insensitive). Python's
/// `\s` (U+001C..U+001F included) and `\w` (Unicode alphanumerics plus `_`)
/// are spelled explicitly — Rust's `\s`/`\w` are NOT the Python sets.
fn verify_cmd_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let space = pager::PY_SPACE_CLASS;
        let word = pager::PY_WORD_CLASS;
        // C2: CPython `re.I` folds U+0130/U+0131 onto i/I; Rust's simple case
        // folding has no entry for either, so `i` is spelled as the class.
        Regex::new(&format!(
            r"(?i)(?:^|[{space}])(pytest|py\.test|python[{space}]+-m[{space}]+pytest|un{i}ttest|tox|ruff|mypy|npm[{space}]+(?:test|run[{space}]+bu{i}ld)|cargo[{space}]+(?:test|bu{i}ld)|go[{space}]+test|make[{space}]+(?:check|test)|(?:\./)?[{word}./-]*(?:check|bu{i}ld)(?:[{space}]|$))",
            i = pager::PY_I_CLASS
        ))
        .expect("verify command regex")
    })
}

/// Python `_VERIFY_PASS_RE` (`workstate.py:2923`, case-insensitive):
/// `\b\d+\s+passed\b` or `\bbuild succeeded\b`. The Python word boundary is
/// spelled as a consuming class (the regex crate has no look-around).
fn verify_pass_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let space = pager::PY_SPACE_CLASS;
        Regex::new(&format!(
            r"(?i)(?:{start})(\d+[{space}]+passed)(?:{end})|(?:{start})(bu{i}ld succeeded)(?:{end})",
            start = pager::py_word_start(),
            end = pager::py_word_end(),
            i = pager::PY_I_CLASS,
        ))
        .expect("verify pass regex")
    })
}

/// Python `events[-max_events:]` (`workstate.py:3293`): the R2 window is the
/// LAST `MAX_EVENTS` events. The caller passes the FULL event list.
fn event_window(events: &[Value]) -> &[Value] {
    let start = events.len().saturating_sub(MAX_EVENTS);
    &events[start..]
}

/// Python `str(ev.get(key) or "")` for the string-valued event fields.
fn python_field(event: &Value, key: &str) -> String {
    value_to_python_str(event.get(key).unwrap_or(&Value::Null))
}

/// Python `str(value)`.
fn value_to_python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => {
            if *flag {
                "True".to_owned()
            } else {
                "False".to_owned()
            }
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Python truthiness for the JSON values that reach it (`None`/empty
/// string/empty object/zero are falsy).
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|value| value != 0.0).unwrap_or(true),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
    }
}

/// Python `str(ev.get("call_id") or ev.get("id") or "")`: the call id, falling
/// back to the event id.
fn call_key(event: &Value) -> String {
    let call_id = python_field(event, "call_id");
    if call_id.is_empty() {
        python_field(event, "id")
    } else {
        call_id
    }
}

/// Python `str(ev.get("call_id") or "")`: the receipt's call id (NO `id`
/// fallback — the receipt pairs with the call, not with the event).
fn receipt_call_key(event: &Value) -> String {
    python_field(event, "call_id")
}

/// Python `args = ev.get("arguments") or ev.get("args") or {}` and
/// `cmd = str(args.get("cmd") or args.get("command") or "").strip()`.
fn action_command(event: &Value) -> Option<String> {
    let args = event
        .get("arguments")
        .filter(|value| truthy(Some(value)))
        .or_else(|| event.get("args").filter(|value| truthy(Some(value))));
    let args = args?;
    let map = args.as_object()?;
    let raw = map
        .get("cmd")
        .filter(|value| truthy(Some(value)))
        .or_else(|| map.get("command").filter(|value| truthy(Some(value))));
    let command = pager::py_strip(&value_to_python_str(raw.unwrap_or(&Value::Null)));
    if command.is_empty() {
        None
    } else {
        Some(command)
    }
}

/// Python `int(ev.get("n") or 0)`.
fn event_n(event: &Value) -> u64 {
    event.get("n").and_then(Value::as_u64).unwrap_or(0)
}

/// Python `ev.get("exit_code") in (0, "0")`: a numeric zero (including `0.0`
/// and `False`, which Python compares equal to `0`) or the string `"0"`.
fn exit_is_zero(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
        Some(Value::String(text)) => text == "0",
        Some(Value::Bool(flag)) => !*flag,
        Some(_) => false,
    }
}

/// Python `exit_code is not None and exit_code not in (0, "0")`.
fn exit_is_failure(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(_) => !exit_is_zero(value),
    }
}

/// Python `(text.splitlines() or [""])[0].strip()`: the first line of the
/// receipt, stripped.
fn first_line(text: &str) -> String {
    let lines = pager::py_splitlines(text);
    match lines.first() {
        Some(line) => pager::py_strip(line),
        None => String::new(),
    }
}

/// Python `_verified_commands` (`workstate.py:3020-3050`): the (command, first
/// receipt line, event n) triples of the SUCCESSFUL verification runs.
///
/// The success set is EXACTLY `status == "ok"` or `exit_code in (0, "0")` —
/// the wider `ok|succeeded|success|passed` set belongs to the recipe pairing
/// only.
///
/// # Why this does NOT use the completion-evidence guards
///
/// `memory::evidence::{is_direct_test_command, exit_status_is_authoritative,
/// collected_a_test}` guard a different contract: "may this receipt let the
/// turn claim it is DONE". This function answers "did this command succeed, so
/// it is worth remembering as a procedure" (`KIND_PROCEDURAL`). `cargo build`
/// printing `BUILD SUCCEEDED` is a legitimate procedure to remember and is not
/// a test run at all. Applying the test guards here would delete real
/// procedural memory, so they are deliberately absent — and the completion
/// paths must never read this list as verification evidence.
pub fn verified_commands(events: &[Value]) -> Vec<VerifiedCommand> {
    let mut calls: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    for event in event_window(events) {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "action" | "tool_call" => {
                if let Some(command) = action_command(event) {
                    calls.insert(call_key(event), command);
                }
            }
            "tool_result" => {
                let command = match calls.get(&receipt_call_key(event)) {
                    Some(command) => command.clone(),
                    None => continue,
                };
                let status = python_field(event, "status").to_lowercase();
                let ok = status == "ok" || exit_is_zero(event.get("exit_code"));
                if !ok {
                    continue;
                }
                let text = python_field(event, "text");
                if !verify_cmd_re().is_match(&command) && !verify_pass_re().is_match(&text) {
                    continue; // not a verification run -> no atom (AP6)
                }
                out.push(VerifiedCommand {
                    command,
                    first_line: first_line(&text).chars().take(120).collect(),
                    n: event_n(event),
                });
            }
            _ => {}
        }
    }
    out
}

/// Python `_procedural_recipes` (`workstate.py:2949-3010`): the
/// (failed receipt → next successful receipt) pairs inside the window.
///
/// The failure set is `status in error|failed|failure` or a non-zero exit
/// code; the success set is `status in ok|succeeded|success|passed` or exit 0.
/// A success consumes the LAST failure when `success_n - failure_n <= window`
/// (INCLUSIVE) and clears the whole failure list.
pub fn procedural_recipes(events: &[Value], window: usize, limit: usize) -> Vec<Recipe> {
    let mut calls: HashMap<String, String> = HashMap::new();
    let mut failed: Vec<(u64, String, String)> = Vec::new();
    let mut out: Vec<Recipe> = Vec::new();
    for event in event_window(events) {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "action" || kind == "tool_call" {
            if let Some(command) = action_command(event) {
                calls.insert(call_key(event), command);
            }
            continue;
        }
        if kind != "tool_result" {
            continue;
        }
        let command = match calls.get(&receipt_call_key(event)) {
            Some(command) => command.clone(),
            None => continue,
        };
        let text = python_field(event, "text");
        let first = first_line(&text);
        let status = python_field(event, "status").to_lowercase();
        let exit_code = event.get("exit_code");
        let ok = matches!(status.as_str(), "ok" | "succeeded" | "success" | "passed")
            || exit_is_zero(exit_code);
        let err =
            matches!(status.as_str(), "error" | "failed" | "failure") || exit_is_failure(exit_code);
        if err {
            failed.push((event_n(event), command, first.chars().take(120).collect()));
        } else if ok && !failed.is_empty() {
            let (n_fail, bad_command, error_line) = failed.last().cloned().unwrap_or_default();
            if event_n(event) as i64 - n_fail as i64 <= window as i64 {
                let trigger = if error_line.is_empty() {
                    format!("command failed: {bad_command}")
                } else {
                    error_line
                };
                let validation = first.chars().take(120).collect::<String>();
                out.push(Recipe {
                    trigger: trigger.chars().take(120).collect(),
                    command: command.chars().take(200).collect(),
                    validation: if validation.is_empty() {
                        "exit 0".to_owned()
                    } else {
                        validation
                    },
                    error_recovery: bad_command.chars().take(200).collect(),
                    ev: n_fail,
                });
            }
            failed.clear(); // consumed by this success
        }
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// The verified-command candidate (`workstate.py:3299-3303`).
fn verified_candidate(command: &VerifiedCommand) -> R2Candidate {
    let first = if command.first_line.is_empty() {
        "ok"
    } else {
        command.first_line.as_str()
    };
    R2Candidate {
        text: py_one_line(
            &format!(
                "verified: `{}` -> {} (ev:{})",
                command.command, first, command.n
            ),
            220,
        ),
        topic: TOPIC_VERIFIED,
        key: format!("rc:{}", py_sha1(&py_workstate_norm(&command.command), 12)),
        source: source_receipt(),
        kind: KIND_PROCEDURAL,
    }
}

/// The receipt-fact candidate (`workstate.py:3305-3319`).
fn fact_candidate(sentence: &str, n: u64) -> R2Candidate {
    R2Candidate {
        text: py_one_line(&format!("{sentence} (ev:{n})"), 220),
        topic: TOPIC_FACTS,
        key: format!("rl:{}", py_sha1(&py_workstate_norm(sentence), 12)),
        source: source_receipt(),
        kind: KIND_SEMANTIC,
    }
}

/// The procedural-recipe candidate (`workstate.py:3325-3329`).
fn recipe_candidate(recipe: &Recipe) -> R2Candidate {
    R2Candidate {
        text: py_one_line(
            &format!(
                "recipe: when {}; instead of `{}`, run `{}`; validation: {}",
                recipe.trigger, recipe.error_recovery, recipe.command, recipe.validation
            ),
            400,
        ),
        topic: TOPIC_RECIPES,
        // The key hashes the trigger and the command CONCATENATED — no
        // separator (`workstate.py:3327`).
        key: format!(
            "recipe:{}",
            py_sha1(
                &py_workstate_norm(&format!("{}{}", recipe.trigger, recipe.command)),
                12
            )
        ),
        source: source_receipt(),
        kind: KIND_PROCEDURAL,
    }
}

/// Python `_verified_commands(window)[:max_promotions]` (`workstate.py:3299`).
pub fn verified_candidates(events: &[Value], limit: usize) -> Vec<R2Candidate> {
    verified_commands(events)
        .iter()
        .take(limit)
        .map(verified_candidate)
        .collect()
}

/// Python's receipt-fact loop (`workstate.py:3305-3319`): ONLY the
/// `tool_result` ledger entries, NEVER the assistant claims (F4). The facts
/// are NOT pre-truncated — the shared budget is applied by the driver.
pub fn fact_candidates(events: &[Value]) -> Vec<R2Candidate> {
    let mut out = Vec::new();
    for entry in extract_ledger(event_window(events), 600) {
        if entry.kind != "tool_result" {
            continue; // F4: receipts only, never assistant claims
        }
        for sentence in entry.decisions {
            out.push(fact_candidate(&sentence, entry.n));
        }
    }
    out
}

/// Python's recipe loop (`workstate.py:3325-3329`):
/// `_procedural_recipes(window)[:max_recipes]`. The internal recipe budget
/// (4) and the caller's truncation are both applied.
pub fn recipe_candidates(events: &[Value], limit: usize) -> Vec<R2Candidate> {
    procedural_recipes(events, RECIPE_WINDOW_EVENTS, MAX_RECIPES)
        .iter()
        .take(limit)
        .map(recipe_candidate)
        .collect()
}

/// The shared-budget promotion stream (`workstate.py:3299-3319`):
/// `verified[:max_promotions]` FOLLOWED BY every receipt fact. The driver
/// stops at `max_promotions` counted writes, so the two categories share one
/// budget — they never get one budget each.
pub fn promotion_candidates(events: &[Value], max_promotions: usize) -> Vec<R2Candidate> {
    let mut out = verified_candidates(events, max_promotions);
    out.extend(fact_candidates(events));
    out
}

/// Python's session digest (`workstate.py:3337-3353`): 0-1 atom, keyed by the
/// session id (NOT by its content), carrying the `ev:` refs of the store's
/// active rows. The counts and the refs are store-derived and injected.
pub fn insight_candidate(inputs: &InsightInputs) -> Option<R2Candidate> {
    if inputs.n_verified + inputs.n_facts + inputs.n_dead == 0 {
        return None;
    }
    if inputs.sid.is_empty() {
        return None;
    }
    let refs = if inputs.refs.is_empty() {
        String::new()
    } else {
        let rendered = inputs
            .refs
            .iter()
            .map(|number| format!("ev:{number}"))
            .collect::<Vec<_>>()
            .join(" ");
        format!("; refs {rendered}")
    };
    Some(R2Candidate {
        text: py_one_line(
            &format!(
                "session {} digest: {} verified command(s), {} receipt fact(s), \
                 {} dead-end(s) consolidated{}",
                inputs.sid, inputs.n_verified, inputs.n_facts, inputs.n_dead, refs
            ),
            300,
        ),
        topic: TOPIC_INSIGHTS,
        key: format!("insight:{}:0", inputs.sid),
        source: source_consolidation(),
        kind: KIND_EPISODIC,
    })
}

/// Python `_cluster_duplicate_notes` (`workstate.py:3053-3112`) as a PURE
/// plan: the near-duplicate UNKEYED active notes of one topic, the survivor
/// (the higher-authority copy) and the losers that become `superseded`.
///
/// Nothing is deleted (I7): the caller performs the status update and extends
/// the survivor's `supersedes` list.
pub fn duplicate_cluster_plan(
    rows: &[ClusterRow],
    threshold: f64,
    max_clusters: usize,
    per_topic: usize,
) -> Vec<ClusterPlan> {
    let mut by_topic: BTreeMap<String, Vec<&ClusterRow>> = BTreeMap::new();
    for row in rows {
        if !row.key.is_empty() {
            continue; // only UNKEYED rows are clustered
        }
        by_topic.entry(row.topic.clone()).or_default().push(row);
    }
    let mut losers: Vec<ClusterPlan> = Vec::new();
    let mut loser_ids: HashSet<String> = HashSet::new();
    for (topic, group) in by_topic {
        let mut group: Vec<&ClusterRow> = group.into_iter().take(per_topic).collect();
        group.sort_by(|left, right| left.id.cmp(&right.id));
        let count = group.len();
        for index in 0..count {
            let first = group[index];
            if loser_ids.contains(&first.id) {
                continue;
            }
            for second in group.iter().skip(index + 1) {
                let second: &ClusterRow = second;
                if loser_ids.contains(&second.id) {
                    continue;
                }
                let left: HashSet<String> =
                    super::recall::tokenize(&first.text).into_iter().collect();
                let right: HashSet<String> =
                    super::recall::tokenize(&second.text).into_iter().collect();
                if left.is_empty() || right.is_empty() {
                    continue;
                }
                let intersection = left.intersection(&right).count();
                let union = left.union(&right).count();
                if intersection == 0 || (intersection as f64) / (union as f64) < threshold {
                    continue;
                }
                let (survivor, loser) = if cluster_rank(first) >= cluster_rank(second) {
                    (first, second)
                } else {
                    (second, first)
                };
                losers.push(ClusterPlan {
                    loser_id: loser.id.clone(),
                    survivor_id: survivor.id.clone(),
                    topic: topic.clone(),
                });
                loser_ids.insert(loser.id.clone());
                if losers.len() >= max_clusters {
                    break;
                }
            }
            if losers.len() >= max_clusters {
                break;
            }
        }
        if losers.len() >= max_clusters {
            break;
        }
    }
    losers
}

/// The survivor authority order (`workstate.py:3093-3096`): pinned, then the
/// source rank, then the creation time.
fn cluster_rank(row: &ClusterRow) -> (u8, u8, f64) {
    (
        u8::from(row.pinned),
        super::project_writer::source_rank(&row.source),
        row.created,
    )
}

/// The R2 driver seam (`workstate.py:3266-3340`): the remember-once gate in
/// front of the caller's writer.
///
/// `_remember_once` (`workstate.py:2939-2946`) skips when an ACTIVE row
/// already holds the `(topic, key)` — and the skip is NOT counted: it never
/// advances the shared budget (the FOLD gate counts its skips, OBS-4). The
/// gate short-circuits BEFORE the write, so a rerun over an unchanged store is
/// a strict no-op.
pub fn apply_r2_promotions<F>(
    candidates: &[R2Candidate],
    limit: usize,
    active_keys: &HashSet<(String, String)>,
    mut write: F,
) -> PromotionReport
where
    F: FnMut(&R2Candidate) -> PromotionOutcome,
{
    let mut report = PromotionReport::default();
    let mut pending: Vec<&R2Candidate> = Vec::new();
    for candidate in candidates {
        if active_keys.contains(&(candidate.topic.to_owned(), candidate.key.clone())) {
            report.attempted += 1;
            report.duplicates += 1;
            continue; // skipped before the write, and NOT counted
        }
        pending.push(candidate);
    }
    let written = apply_consolidation_promotions(&pending, limit, |candidate| write(candidate));
    report.attempted += written.attempted;
    report.written += written.written;
    report.counted += written.counted;
    report.duplicates += written.duplicates;
    report.refused += written.refused;
    report.errors += written.errors;
    report
}

/// The boundary ladder of `consolidate_memory` (`workstate.py:3266-3292`):
/// `"disabled"`, `"empty"`, `"no-root"` and `"throttled"`. Every boundary
/// report has all counters at zero.
pub fn boundary_skip(inputs: &ConsolidationInputs) -> Option<&'static str> {
    if !inputs.enabled {
        return Some("disabled");
    }
    if !inputs.has_events {
        return Some("empty");
    }
    if !inputs.has_root {
        return Some("no-root");
    }
    if !inputs.force && inputs.last_n.saturating_sub(inputs.state_event_n) < inputs.min_new as u64 {
        return Some("throttled");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::project_reader::ProjectMemoryReader;
    use crate::memory::project_writer::{RememberNote, StagedProjectMemory};
    use crate::memory::promotion::PromotionOutcome;
    use rusqlite::Connection;
    use serde_json::{json, Value};
    use std::fs;
    use tempfile::tempdir;

    const R2: &str =
        include_str!("../../../../fixtures/context-memory/r2_consolidation_v1/cases.json");

    fn fixture() -> Value {
        serde_json::from_str(R2).unwrap()
    }

    /// The oracle's receipt session (`oracle/probe_fold_gate.py`,
    /// `_session_with_receipts`): a user request, an objective, an ASSISTANT
    /// claim, a successful pytest run, a successful `ls` and a receipt-only
    /// fact with no preceding call.
    fn receipt_events() -> Vec<Value> {
        vec![
            json!({"n": 1, "kind": "user", "text": "make the recall tests green"}),
            json!({"n": 2, "kind": "objective", "text": "make the recall tests green"}),
            json!({"n": 3, "kind": "assistant", "text": "I decided the root cause is the tokenizer. We will use a regex."}),
            json!({"n": 4, "kind": "action", "call_id": "c1", "name": "exec", "arguments": {"cmd": "pytest tests/test_recall.py -q"}}),
            json!({"n": 5, "kind": "tool_result", "call_id": "c1", "name": "exec", "status": "ok", "exit_code": 0, "text": "42 passed in 1.3s"}),
            json!({"n": 6, "kind": "action", "call_id": "c2", "name": "exec", "arguments": {"cmd": "ls -la /tmp"}}),
            json!({"n": 7, "kind": "tool_result", "call_id": "c2", "name": "exec", "status": "ok", "exit_code": 0, "text": "total 48"}),
            json!({"n": 8, "kind": "tool_result", "call_id": "c3", "name": "exec", "status": "ok", "exit_code": 0, "text": "the fix is the null guard in pager.py, therefore tests pass"}),
            // A USER decision: the ledger promotes it (the user origin is
            // promotion-eligible), but R2 promotes RECEIPTS only (F4/C3) — it
            // must never become a `facts` atom.
            json!({"n": 9, "kind": "user", "text": "always keep the retry budget at 3"}),
        ]
    }

    /// The oracle's recipe session: a failing command, then the command that
    /// fixed it.
    fn recipe_events() -> Vec<Value> {
        vec![
            json!({"n": 1, "kind": "user", "text": "install the missing module"}),
            json!({"n": 2, "kind": "action", "call_id": "f1", "name": "exec", "arguments": {"cmd": "python -c 'import missing_mod'"}}),
            json!({"n": 3, "kind": "tool_result", "call_id": "f1", "name": "exec", "status": "error", "exit_code": 1, "text": "ModuleNotFoundError: No module named 'missing_mod'"}),
            json!({"n": 4, "kind": "action", "call_id": "f2", "name": "exec", "arguments": {"cmd": "pip install missing_mod"}}),
            json!({"n": 5, "kind": "tool_result", "call_id": "f2", "name": "exec", "status": "ok", "exit_code": 0, "text": "Successfully installed missing_mod-1.0"}),
        ]
    }

    /// The oracle's cap session: eight successful pytest runs.
    fn cap_events() -> Vec<Value> {
        let mut events = vec![json!({"n": 1, "kind": "user", "text": "run the module tests"})];
        for index in 0..8u64 {
            events.push(json!({
                "n": 2 + index * 2, "kind": "action", "call_id": format!("c{index}"),
                "name": "exec",
                "arguments": {"cmd": format!("pytest tests/test_mod{index}.py -q")}
            }));
            events.push(json!({
                "n": 3 + index * 2, "kind": "tool_result", "call_id": format!("c{index}"),
                "name": "exec", "status": "ok", "exit_code": 0,
                "text": format!("{} passed in 0.{index}s", index + 1)
            }));
        }
        events
    }

    fn rows_of(fixture: &Value, section: &str) -> Vec<Value> {
        let mut rows = fixture[section]["rows"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        rows.sort_by_key(|row| row["key"].as_str().unwrap_or("").to_owned());
        rows
    }

    const STAGE_DDL: &str = "CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT NOT NULL,key TEXT,text TEXT NOT NULL,source TEXT NOT NULL,created REAL NOT NULL,status TEXT NOT NULL DEFAULT 'active',supersedes TEXT,pinned INTEGER NOT NULL DEFAULT 0,importance INTEGER NOT NULL DEFAULT 1,access_count INTEGER NOT NULL DEFAULT 0,last_access REAL,kind TEXT NOT NULL DEFAULT 'semantic',valid_from REAL,superseded_at REAL,future TEXT DEFAULT 'keep'); CREATE TABLE links(src TEXT NOT NULL,dst TEXT NOT NULL,score REAL NOT NULL,created REAL NOT NULL,PRIMARY KEY(src,dst)); CREATE TABLE extra(value TEXT); INSERT INTO extra VALUES('retain');";

    fn staged_fixture() -> (tempfile::TempDir, std::path::PathBuf, StagedProjectMemory) {
        let root = tempdir().unwrap();
        let source = root.path().join("source.sqlite3");
        Connection::open(&source)
            .unwrap()
            .execute_batch(STAGE_DDL)
            .unwrap();
        let staged = StagedProjectMemory::stage(&source, &root.path().join("staged")).unwrap();
        (root, source, staged)
    }

    /// R2 test 16 — the receipt-backed atoms only.
    #[test]
    fn r2_promotes_receipt_backed_facts_only() {
        let fixture = fixture();
        let expected = rows_of(&fixture, "receipt_facts");
        let candidates = promotion_candidates(&receipt_events(), MAX_PROMOTIONS);
        assert_eq!(
            candidates.len(),
            2,
            "one verified command and one receipt fact: {candidates:?}"
        );

        let verified = &candidates[0];
        assert_eq!(verified.topic, "verified");
        assert_eq!(verified.source, "receipt");
        assert_eq!(verified.kind, "procedural");
        assert_eq!(
            verified.text,
            "verified: `pytest tests/test_recall.py -q` -> 42 passed in 1.3s (ev:5)"
        );
        assert_eq!(verified.key, "rc:53d64571c1cc");

        let fact = &candidates[1];
        assert_eq!(fact.topic, "facts");
        assert_eq!(fact.source, "receipt");
        assert_eq!(fact.kind, "semantic");
        assert_eq!(
            fact.text,
            "the fix is the null guard in pager.py, therefore tests pass (ev:8)"
        );
        assert_eq!(fact.key, "rl:0241fc01a148");

        // The fixture's own expectations (the values the oracle stored).
        let fixture_rows = fixture["receipt_facts"]["rows"].as_array().unwrap();
        for candidate in &candidates {
            let stored = fixture_rows
                .iter()
                .find(|row| row["key"] == json!(candidate.key))
                .unwrap_or_else(|| panic!("fixture row for key {}", candidate.key));
            assert_eq!(stored["text"], json!(candidate.text));
            assert_eq!(stored["topic"], json!(candidate.topic));
            assert_eq!(stored["source"], json!(candidate.source));
            assert_eq!(stored["kind"], json!(candidate.kind));
        }
        assert_eq!(expected.len(), 3, "the oracle stored three rows");

        // F4: the assistant claim and the `ls` command are never promoted.
        assert!(!candidates
            .iter()
            .any(|candidate| candidate.text.contains("root cause is the tokenizer")));
        assert!(!candidates
            .iter()
            .any(|candidate| candidate.text.contains("ls -la")));
        // F4/C3: only RECEIPTS are promoted — the user's own decision is a
        // ledger decision, but R2 does not promote it.
        assert!(!candidates
            .iter()
            .any(|candidate| candidate.text.contains("retry budget")));
        assert_eq!(
            fixture["receipt_facts"]["assistant_claim_in_rows"],
            json!(false)
        );
        assert_eq!(fixture["receipt_facts"]["ls_command_in_rows"], json!(false));
    }

    /// R2 test 17 — a recipe needs a failure and then a success.
    #[test]
    fn r2_recipe_requires_failure_then_success() {
        let fixture = fixture();
        let candidates = recipe_candidates(&recipe_events(), MAX_RECIPES);
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        let recipe = &candidates[0];
        assert_eq!(recipe.topic, "recipes");
        assert_eq!(recipe.source, "receipt");
        assert_eq!(recipe.kind, "procedural");
        assert_eq!(
            recipe.text,
            "recipe: when ModuleNotFoundError: No module named 'missing_mod'; \
             instead of `python -c 'import missing_mod'`, run `pip install missing_mod`; \
             validation: Successfully installed missing_mod-1.0"
        );
        assert_eq!(recipe.key, "recipe:f419c14e0e95");
        let stored = fixture["recipes"]["rows"].as_array().unwrap()[0].clone();
        assert_eq!(stored["text"], json!(recipe.text));
        assert_eq!(stored["key"], json!(recipe.key));
        assert_eq!(stored["topic"], json!(recipe.topic));
        assert_eq!(stored["source"], json!(recipe.source));
        assert_eq!(stored["kind"], json!(recipe.kind));

        // A single success with NO prior failure yields nothing (M14).
        let single_success = vec![
            json!({"n": 1, "kind": "action", "call_id": "s1", "arguments": {"cmd": "pip install missing_mod"}}),
            json!({"n": 2, "kind": "tool_result", "call_id": "s1", "status": "ok", "exit_code": 0, "text": "Successfully installed missing_mod-1.0"}),
        ];
        assert!(recipe_candidates(&single_success, MAX_RECIPES).is_empty());

        // Assistant prose yields nothing.
        let prose = vec![
            json!({"n": 1, "kind": "assistant", "text": "I will run pip install missing_mod because the module is missing"}),
        ];
        assert!(recipe_candidates(&prose, MAX_RECIPES).is_empty());

        // The key concatenates the trigger and the command WITHOUT a
        // separator: a trigger that ends on a word character pins the digest.
        let word_trigger = vec![
            json!({"n": 1, "kind": "action", "call_id": "f1", "arguments": {"cmd": "python -c 'import missing_mod'"}}),
            json!({"n": 2, "kind": "tool_result", "call_id": "f1", "status": "error", "exit_code": 1, "text": "ModuleNotFoundError: missing_mod is not installed"}),
            json!({"n": 3, "kind": "action", "call_id": "f2", "arguments": {"cmd": "pip install missing_mod"}}),
            json!({"n": 4, "kind": "tool_result", "call_id": "f2", "status": "ok", "exit_code": 0, "text": "Successfully installed missing_mod-1.0"}),
        ];
        let separated = recipe_candidates(&word_trigger, MAX_RECIPES);
        assert_eq!(separated.len(), 1);
        assert_eq!(separated[0].key, "recipe:87b5f480ba9d");
        assert_ne!(
            separated[0].key, "recipe:d9abc8922454",
            "a separator between the trigger and the command changes the digest"
        );
    }

    // C2 (cross-slice review): workstate's `_VERIFY_CMD_RE` and
    // `_VERIFY_PASS_RE` fold U+0130/U+0131 onto i/I under CPython `re.I`;
    // Rust's simple case folding has no entry for either, so the port spells
    // the Turkish-i class out. A dotless-i "cargo buıld" IS a verification
    // command and "BUİLD SUCCEEDED" IS its pass receipt (oracle executed).
    #[test]
    fn verified_commands_use_cp_python_case_folding() {
        let events = vec![
            json!({"n": 1, "kind": "action", "call_id": "c1", "arguments": {"cmd": "cargo bu\u{131}ld"}}),
            json!({"n": 2, "kind": "tool_result", "call_id": "c1", "status": "ok", "exit_code": 0, "text": "BU\u{130}LD SUCCEEDED"}),
        ];
        // Each pattern is pinned DIRECTLY as well: `verified_commands`
        // accepts a pair when EITHER the command filter or the pass text
        // matches, so the composition test alone cannot kill a single-pattern
        // regression.
        assert!(
            verify_cmd_re().is_match("cargo bu\u{131}ld"),
            "_VERIFY_CMD_RE must match the Turkish-i build command"
        );
        assert!(
            verify_cmd_re().is_match("un\u{131}ttest"),
            "_VERIFY_CMD_RE must match the Turkish-i unittest command"
        );
        assert!(
            verify_pass_re().is_match("BU\u{130}LD SUCCEEDED"),
            "_VERIFY_PASS_RE must match the Turkish-i pass line"
        );
        let commands = verified_commands(&events);
        assert_eq!(commands.len(), 1, "{commands:?}");
        assert_eq!(commands[0].command, "cargo bu\u{131}ld");
        assert_eq!(commands[0].first_line, "BU\u{130}LD SUCCEEDED");
        assert_eq!(commands[0].n, 2);
    }

    /// R2 test 18 — the verified commands and the facts share ONE budget.
    #[test]
    fn r2_caps_share_the_six_slot_budget() {
        let fixture = fixture();
        let events = cap_events();
        assert_eq!(verified_commands(&events).len(), 8);
        assert_eq!(verified_candidates(&events, MAX_PROMOTIONS).len(), 6);

        // The fixture's six stored keys pin the digest derivation. The fixture
        // lists them in the STORE's reconcile order (descending event number);
        // the candidates are in EVENT order (the first run comes first).
        let mut stored: Vec<String> = fixture["max_promotions_cap"]["verified_rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["key"].as_str().unwrap().to_owned())
            .collect();
        stored.sort();
        let derived: Vec<String> = verified_candidates(&events, MAX_PROMOTIONS)
            .iter()
            .map(|candidate| candidate.key.clone())
            .collect();
        assert_eq!(derived[0], "rc:3eb8e69e6cf8", "the first run comes first");
        let mut sorted_derived = derived.clone();
        sorted_derived.sort();
        assert_eq!(sorted_derived, stored);
        // The 7th and 8th commands are never attempted.
        assert_eq!(
            verified_candidates(&events, MAX_PROMOTIONS)
                .iter()
                .filter(|candidate| candidate.key == "rc:bb70d1d8a509"
                    || candidate.key == "rc:87433604314c")
                .count(),
            0
        );

        // The driver stops at six counted writes.
        let report = apply_r2_promotions(
            &verified_candidates(&events, MAX_PROMOTIONS),
            MAX_PROMOTIONS,
            &HashSet::new(),
            |_| PromotionOutcome::Written,
        );
        assert_eq!(report.written, 6);
        assert_eq!(report.counted, 6);
        assert_eq!(report.attempted, 6);

        // A verified candidate that ERRORS lets a fact fill the slot: the
        // budget counts WRITES, and the stream is verified-then-facts.
        let mut stream = verified_candidates(&events, MAX_PROMOTIONS);
        stream.extend(fact_candidates(&receipt_events()));
        assert_eq!(
            stream[6].topic, "facts",
            "the facts follow the verified commands"
        );
        let mut first = true;
        let report = apply_r2_promotions(&stream, MAX_PROMOTIONS, &HashSet::new(), |_| {
            if first {
                first = false;
                PromotionOutcome::Error
            } else {
                PromotionOutcome::Written
            }
        });
        assert_eq!(report.errors, 1);
        assert_eq!(report.written, 6);
        assert_eq!(report.counted, 6);
        assert_eq!(report.attempted, 7);
    }

    /// R2 test 19 — the remember-once skip is a strict no-op.
    #[test]
    fn r2_remember_once_is_a_strict_noop() {
        let events = receipt_events();
        let candidates = promotion_candidates(&events, MAX_PROMOTIONS);
        assert_eq!(candidates.len(), 2, "the candidates are derived first");

        let (_root, source, staged) = staged_fixture();
        let before = fs::read(&source).unwrap();
        let now = 1_700_000_000.0;
        for candidate in &candidates {
            let written = staged
                .remember(
                    &RememberNote {
                        text: candidate.text.clone(),
                        topic: candidate.topic.to_owned(),
                        sid: "s1".into(),
                        key: candidate.key.clone(),
                        source: candidate.source.to_owned(),
                        kind: candidate.kind.to_owned(),
                    },
                    now,
                )
                .unwrap();
            assert!(written.message.contains("remembered note:"));
            assert!(!written.activation_performed);
        }
        let reader = ProjectMemoryReader::open(&staged.database_path()).unwrap();
        let stored_before = reader.all_notes().unwrap();
        assert_eq!(stored_before.len(), 2);

        // The ACTIVE `(topic, key)` set the F6 seam injects.
        let active: HashSet<(String, String)> = candidates
            .iter()
            .map(|candidate| (candidate.topic.to_owned(), candidate.key.clone()))
            .collect();

        // The writer MUST NOT be reached: the gate short-circuits first.
        let mut writes = 0usize;
        let report = apply_r2_promotions(&candidates, MAX_PROMOTIONS, &active, |_| {
            writes += 1;
            PromotionOutcome::Written
        });
        assert_eq!(
            writes, 0,
            "the remember-once gate short-circuits before the write"
        );
        assert_eq!(report.duplicates, candidates.len());
        assert_eq!(report.written, 0);
        assert_eq!(report.counted, 0);
        assert_eq!(report.attempted, candidates.len());

        // The staged rows are untouched: same count, same valid_from.
        let stored_after = reader.all_notes().unwrap();
        assert_eq!(stored_after.len(), stored_before.len());
        for (before_row, after_row) in stored_before.iter().zip(stored_after.iter()) {
            assert_eq!(before_row["id"], after_row["id"]);
            assert_eq!(before_row["valid_from"], after_row["valid_from"]);
            assert_eq!(before_row["text"], after_row["text"]);
        }
        assert_eq!(
            fs::read(&source).unwrap(),
            before,
            "staged-only: the source database is byte-identical"
        );

        // The second pass over the same events is a strict no-op too.
        let second = apply_r2_promotions(&candidates, MAX_PROMOTIONS, &active, |_| {
            writes += 1;
            PromotionOutcome::Written
        });
        assert_eq!(writes, 0);
        assert_eq!(second.written, 0);
        assert_eq!(second.counted, 0);
        assert_eq!(second.duplicates, candidates.len());
        assert_eq!(
            ProjectMemoryReader::open(&staged.database_path())
                .unwrap()
                .all_notes()
                .unwrap()
                .len(),
            2
        );
    }

    /// R2 test 20 — the workstate normalization is NOT the memory one.
    #[test]
    fn r2_workstate_norm_differs_from_memory_norm() {
        let fixture = fixture();
        let sentence = "the fix is the null guard in pager.py, therefore tests pass";
        assert_eq!(
            py_workstate_norm(sentence),
            "the fix is the null guard in pager py therefore tests pass"
        );
        assert_eq!(
            format!("rl:{}", py_sha1(&py_workstate_norm(sentence), 12)),
            "rl:0241fc01a148"
        );
        // The fixture pins the same key.
        let stored = fixture["receipt_facts"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["key"] == json!("rl:0241fc01a148"))
            .unwrap()
            .clone();
        assert_eq!(stored["text"], json!(format!("{sentence} (ev:8)")));

        // `memory._norm_text` (casefold + punctuation REMOVED) would give the
        // concatenated word: that digest is NOT the R2 key.
        let memory_form = "the fix is the null guard in pagerpy therefore tests pass";
        assert_ne!(memory_form, py_workstate_norm(sentence));
        assert_ne!(
            format!("rl:{}", py_sha1(memory_form, 12)),
            "rl:0241fc01a148"
        );
    }

    /// Non-vacuity: the character cap is a CHARACTER cap with U+2026.
    #[test]
    fn r2_one_line_truncates_with_ellipsis_at_the_char_cap() {
        let long = "x".repeat(500);
        for cap in [220usize, 300, 400] {
            let capped = py_one_line(&long, cap);
            assert_eq!(capped.chars().count(), cap);
            assert!(capped.ends_with('\u{2026}'));
            assert_eq!(
                capped.chars().take(cap - 1).collect::<String>(),
                "x".repeat(cap - 1)
            );
        }
        // The collapse happens BEFORE the cap, and the whitespace set is
        // Python's (U+001C..U+001F included).
        assert_eq!(py_one_line("a\u{1c}b", 220), "a b");
        // Multi-byte characters count as ONE character.
        let wide = "é".repeat(300);
        let capped = py_one_line(&wide, 220);
        assert_eq!(capped.chars().count(), 220);
        assert!(capped.ends_with('\u{2026}'));
    }

    /// Non-vacuity: the verified success set is `status == "ok"` or exit 0 —
    /// NOT the wider recipe set.
    #[test]
    fn r2_verified_pairing_accepts_exit_zero_and_excludes_the_wider_ok_set() {
        // Exit code 0 alone (no status) is a success.
        let exit_zero = vec![
            json!({"n": 1, "kind": "action", "call_id": "c1", "arguments": {"cmd": "pytest -q"}}),
            json!({"n": 2, "kind": "tool_result", "call_id": "c1", "exit_code": 0, "text": "3 passed"}),
        ];
        assert_eq!(verified_commands(&exit_zero).len(), 1);
        assert_eq!(verified_commands(&exit_zero)[0].first_line, "3 passed");

        // "succeeded" belongs to the RECIPE success set only.
        let succeeded = vec![
            json!({"n": 1, "kind": "action", "call_id": "c1", "arguments": {"cmd": "pytest -q"}}),
            json!({"n": 2, "kind": "tool_result", "call_id": "c1", "status": "succeeded", "text": "3 passed"}),
        ];
        assert!(verified_commands(&succeeded).is_empty());
        assert_eq!(
            procedural_recipes(&succeeded, RECIPE_WINDOW_EVENTS, MAX_RECIPES).len(),
            0
        );

        // The receipt must pair with the CALL: an unpaired receipt yields
        // nothing, even when it carries a decision sentence.
        let unpaired = vec![
            json!({"n": 1, "kind": "tool_result", "call_id": "c9", "status": "ok", "exit_code": 0, "text": "42 passed in 1.3s"}),
        ];
        assert!(verified_commands(&unpaired).is_empty());

        // A non-verification command is never promoted (AP6).
        let listing = vec![
            json!({"n": 1, "kind": "action", "call_id": "c1", "arguments": {"cmd": "ls -la /tmp"}}),
            json!({"n": 2, "kind": "tool_result", "call_id": "c1", "status": "ok", "exit_code": 0, "text": "total 48"}),
        ];
        assert!(verified_commands(&listing).is_empty());
    }

    /// Non-vacuity: the recipe window is INCLUSIVE and consumes the LAST
    /// failure.
    #[test]
    fn r2_recipe_window_is_inclusive_and_consumes_the_last_failure() {
        let pair = |fail_receipt_n: u64, success_receipt_n: u64| -> Vec<Value> {
            vec![
                json!({"n": fail_receipt_n - 1, "kind": "action", "call_id": "f1", "arguments": {"cmd": "broken command"}}),
                json!({"n": fail_receipt_n, "kind": "tool_result", "call_id": "f1", "status": "error", "exit_code": 1, "text": "boom"}),
                json!({"n": success_receipt_n - 1, "kind": "action", "call_id": "f2", "arguments": {"cmd": "fixed command"}}),
                json!({"n": success_receipt_n, "kind": "tool_result", "call_id": "f2", "status": "ok", "exit_code": 0, "text": "all good"}),
            ]
        };
        // receipt distance 10 -> inside the INCLUSIVE window.
        let inside = procedural_recipes(&pair(2, 12), RECIPE_WINDOW_EVENTS, MAX_RECIPES);
        assert_eq!(inside.len(), 1);
        assert_eq!(inside[0].ev, 2);
        assert_eq!(inside[0].trigger, "boom");
        assert_eq!(inside[0].error_recovery, "broken command");
        assert_eq!(inside[0].command, "fixed command");
        assert_eq!(inside[0].validation, "all good");

        // receipt distance 11 -> outside the window: no recipe.
        let outside = procedural_recipes(&pair(2, 13), RECIPE_WINDOW_EVENTS, MAX_RECIPES);
        assert!(outside.is_empty());

        // The LAST failure is consumed, and the failure list is cleared.
        let two_failures = vec![
            json!({"n": 1, "kind": "action", "call_id": "f1", "arguments": {"cmd": "first bad command"}}),
            json!({"n": 2, "kind": "tool_result", "call_id": "f1", "status": "error", "exit_code": 1, "text": "first failure"}),
            json!({"n": 3, "kind": "action", "call_id": "f2", "arguments": {"cmd": "second bad command"}}),
            json!({"n": 4, "kind": "tool_result", "call_id": "f2", "status": "error", "exit_code": 1, "text": "second failure"}),
            json!({"n": 5, "kind": "action", "call_id": "f3", "arguments": {"cmd": "good command"}}),
            json!({"n": 6, "kind": "tool_result", "call_id": "f3", "status": "ok", "exit_code": 0, "text": "done"}),
        ];
        let recipes = procedural_recipes(&two_failures, RECIPE_WINDOW_EVENTS, MAX_RECIPES);
        assert_eq!(recipes.len(), 1);
        assert_eq!(recipes[0].trigger, "second failure");
        assert_eq!(recipes[0].error_recovery, "second bad command");
        assert_eq!(recipes[0].ev, 4);
    }

    /// Non-vacuity: the digest carries the store's descending `ev:` refs and
    /// is keyed by the session id, not by its content.
    #[test]
    fn r2_insight_digest_refs_are_descending_and_keyed_by_sid() {
        let inputs = InsightInputs {
            sid: "s1".into(),
            n_verified: 1,
            n_facts: 1,
            n_dead: 0,
            refs: vec![8, 5],
        };
        let digest = insight_candidate(&inputs).expect("the digest exists");
        assert_eq!(digest.topic, "insights");
        assert_eq!(digest.source, "consolidation");
        assert_eq!(digest.kind, "episodic");
        assert_eq!(digest.key, "insight:s1:0");
        assert_eq!(
            digest.text,
            "session s1 digest: 1 verified command(s), 1 receipt fact(s), \
             0 dead-end(s) consolidated; refs ev:8 ev:5"
        );

        // No digest without store signal or without a session id.
        let empty = InsightInputs {
            sid: "s1".into(),
            n_verified: 0,
            n_facts: 0,
            n_dead: 0,
            refs: vec![],
        };
        assert!(insight_candidate(&empty).is_none());
        let anonymous = InsightInputs {
            sid: String::new(),
            n_verified: 1,
            n_facts: 0,
            n_dead: 0,
            refs: vec![],
        };
        assert!(insight_candidate(&anonymous).is_none());
    }

    /// Non-vacuity: the boundary ladder reports the fixture's skip values.
    #[test]
    fn r2_boundary_skip_reports_disabled_and_throttled() {
        let fixture = fixture();
        let base = ConsolidationInputs {
            enabled: true,
            force: false,
            has_events: true,
            has_root: true,
            last_n: 100,
            state_event_n: 0,
            min_new: DEFAULT_MIN_NEW,
        };
        assert_eq!(boundary_skip(&base), None);
        assert_eq!(fixture["throttle"]["report"]["skipped"], json!("throttled"));
        assert_eq!(fixture["disabled"]["report"]["skipped"], json!("disabled"));

        let disabled = ConsolidationInputs {
            enabled: false,
            ..base.clone()
        };
        assert_eq!(boundary_skip(&disabled), Some("disabled"));

        let throttled = ConsolidationInputs {
            last_n: 10,
            state_event_n: 0,
            ..base.clone()
        };
        assert_eq!(boundary_skip(&throttled), Some("throttled"));

        // `force` bypasses the throttle.
        let forced = ConsolidationInputs {
            force: true,
            ..throttled.clone()
        };
        assert_eq!(boundary_skip(&forced), None);

        let empty = ConsolidationInputs {
            has_events: false,
            ..base.clone()
        };
        assert_eq!(boundary_skip(&empty), Some("empty"));

        let no_root = ConsolidationInputs {
            has_root: false,
            ..base
        };
        assert_eq!(boundary_skip(&no_root), Some("no-root"));

        // Every boundary report has all counters at zero.
        for path in ["throttle", "disabled"] {
            let report = &fixture[path]["report"];
            assert_eq!(report["promoted"], json!(0));
            assert_eq!(report["recipes"], json!(0));
            assert_eq!(report["clustered"], json!(0));
            assert_eq!(report["insights"], json!(0));
        }
    }

    /// Non-vacuity: the duplicate clusterer marks the LOWER-authority copy.
    #[test]
    fn r2_duplicate_cluster_plan_marks_the_lower_authority_copy() {
        let rows = vec![
            ClusterRow {
                id: "1".into(),
                topic: "notes".into(),
                key: String::new(),
                text: "always keep the retry budget small".into(),
                source: "user".into(),
                pinned: false,
                created: 10.0,
            },
            ClusterRow {
                id: "2".into(),
                topic: "notes".into(),
                key: String::new(),
                text: "always keep the retry budget small".into(),
                source: "receipt".into(),
                pinned: false,
                created: 10.0,
            },
            ClusterRow {
                id: "3".into(),
                topic: "notes".into(),
                key: "keyed".into(),
                text: "always keep the retry budget small".into(),
                source: "receipt".into(),
                pinned: true,
                created: 20.0,
            },
        ];
        let plan = duplicate_cluster_plan(&rows, 0.85, 20, 150);
        assert_eq!(plan.len(), 1, "{plan:?}");
        // The receipt (rank 4) outranks the user note (rank 3).
        assert_eq!(plan[0].survivor_id, "2");
        assert_eq!(plan[0].loser_id, "1");
        assert_eq!(plan[0].topic, "notes");
    }

    /// INTENTIONAL difference from Python, pinned: `duplicate_cluster_plan`
    /// also breaks the TOPIC loop, so the plan is exactly `max_clusters` rows.
    /// Python's `_cluster_duplicate_notes` (`workstate.py:3053-3112`) breaks
    /// only the pair loops, so every further topic can append one more loser
    /// past the cap (audit oracle: 3 topics/max 1 -> 3; 22 topics/max 20 ->
    /// 22; `verify/cluster-cap-divergence.log`). Rust keeps the stricter bound
    /// because the cap exists to bound the consolidation plan.
    #[test]
    fn r2_duplicate_cluster_plan_caps_multi_topic_at_max_clusters() {
        fn topic_rows(topic: &str, copies: usize) -> Vec<ClusterRow> {
            (0..copies)
                .map(|index| ClusterRow {
                    id: format!("{topic}-{index}"),
                    topic: topic.into(),
                    key: String::new(),
                    text: "always keep the retry budget small".into(),
                    source: "user".into(),
                    pinned: false,
                    created: 10.0 + index as f64,
                })
                .collect()
        }

        // 3 topics x 4 identical unkeyed notes, max_clusters = 1: Python's
        // unbounded-per-topic loop returns 3; Rust returns exactly 1.
        let mut rows: Vec<ClusterRow> = Vec::new();
        for topic in ["t00", "t01", "t02"] {
            rows.extend(topic_rows(topic, 4));
        }
        let plan = duplicate_cluster_plan(&rows, 0.85, 1, 150);
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert_eq!(plan[0].topic, "t00");
        // Newest copy wins (pinned and source are equal).
        assert_eq!(plan[0].survivor_id, "t00-1");
        assert_eq!(plan[0].loser_id, "t00-0");

        // 22 topics x one duplicate pair, max_clusters = 20: Python returns
        // 22; Rust returns exactly 20 (the lexicographically first 20 topics).
        let mut rows: Vec<ClusterRow> = Vec::new();
        for index in 0..22 {
            rows.extend(topic_rows(&format!("t{index:02}"), 2));
        }
        let plan = duplicate_cluster_plan(&rows, 0.85, 20, 150);
        assert_eq!(plan.len(), 20, "{plan:?}");
        let topics: std::collections::BTreeSet<&str> =
            plan.iter().map(|entry| entry.topic.as_str()).collect();
        assert_eq!(topics.len(), 20);
        assert!(topics.contains("t00") && topics.contains("t19"));
        assert!(!topics.contains("t20") && !topics.contains("t21"));
        for entry in &plan {
            assert_eq!(entry.loser_id, format!("{}-0", entry.topic));
            assert_eq!(entry.survivor_id, format!("{}-1", entry.topic));
        }
    }
}
