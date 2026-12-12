//! M8b-b1 — DeepThink `DtRun` fold RED/GREEN suite (pure module).
//!
//! Five LIVE fold tests owned by b1 (they drive the real `DtRun::fold` port and
//! are killed by an inverse mutation each). Thirteen further named RED targets
//! from `F6-M8.md` §7 land here as COMPILE-TIME-PINNED stubs: they compile
//! (their name and shape are frozen now, so a later slice cannot silently
//! rename them) and carry `#[ignore = "bN: …"]` naming the owning slice, so
//! they are visible in the run summary (never silently skipped) until that
//! slice lands.
//!
//! Oracle: the frozen Python `DtRun` (`kern/engine/deepthink.py` :100/:247/:268).
//! Every live test's expected state was captured from that oracle through
//! `.venv/bin/python -I` (disposable `KEPIK_HOME`, see
//! `m8-build/m8b1/oracle/fold_oracle.py`) — not hand-derived.
//!
//! Quarantine: this file reads nothing and writes nothing; the fold is a pure
//! `&[Value]` reducer. Default-OFF; no live wiring.

use crate::engine::deepthink::run::DtRun;
use serde_json::{json, Value};

/// Build the journal rows for one fixture (`n` and `ts` are the only envelope
/// keys the oracle's `fold` reads besides `kind`/`run`).
fn rows(value: Value) -> Vec<Value> {
    value.as_array().expect("fixture is an array").clone()
}

// ===========================================================================
// b1 LIVE tests — the DtRun fold.
// ===========================================================================

/// `fold(full) == fold(cold)` reconstructs the open run and every phase the
/// journal entered, from rows alone (I1: no RAM-only truth).
///
/// Oracle: class `DtRun.fold` (`deepthink.py:247`) over a cold journal. The
/// run opens on `frame`, moves through `probe` to `verify`, and stays OPEN;
/// `opened_ts`/`opened_ev` freeze at the FIRST `dt_phase` row, while `last_ev`
/// tracks the highest `n` seen.
#[test]
fn fold_reconstructs_open_run_and_phases_from_cold_journal() {
    let events = rows(json!([
        {"n": 4, "ts": 100.5, "kind": "dt_phase", "run": "dtA",
         "phase": "frame", "task": "Why does code drift?", "mode": "probe",
         "budget": "s", "k": 3, "quota_note": "capacity",
         "by_time": 2, "by_rounds": 1, "probes_allowed": 3,
         "seconds_allowed": 180,
         "capacity": {"seconds_left": 600, "steps_left": 10,
                      "requests_left": 5, "by_time": 2, "by_rounds": 1,
                      "k_min": 1, "k_max": 3, "floor_applies": false,
                      "cap_applies": true},
         "registry": "<KEPIK_HOME>/dtA/dt_registry.json"},
        {"n": 5, "ts": 100.8, "kind": "dt_candidate", "run": "dtA", "cid": "h1",
         "claim": "drift comes from refactors", "predicts": "merge churn",
         "constraint": "observable", "status": "open"},
        {"n": 6, "ts": 101.0, "kind": "dt_probe", "run": "dtA", "cid": "h1",
         "hypothesis": "h1", "verdict": "PASS", "declared": "PASS",
         "metrics": {"ms": 120.5}, "sensitive": true, "checked": "OK",
         "accepted": true, "ev": 6, "ms": 120, "origin": "probe"},
        {"n": 7, "ts": 101.5, "kind": "dt_phase", "run": "dtA", "phase": "probe", "k": 3},
        {"n": 8, "ts": 102.0, "kind": "dt_phase", "run": "dtA", "phase": "verify", "k": 3}
    ]));

    let runs = DtRun::fold(&events);
    assert_eq!(runs.len(), 1, "one run id -> one folded run");
    let run = &runs[0];

    assert_eq!(run.run, "dtA");
    assert_eq!(run.phase, "verify", "the last phase wins");
    assert_eq!(
        run.phases,
        vec!["frame", "probe", "verify"],
        "every phase entered is reconstructed in order"
    );
    assert!(!run.closed, "no dt_score -> the run stays open");

    // Frame facts (`_absorb` dt_phase branch).
    assert_eq!(run.task, "Why does code drift?");
    assert_eq!(run.mode, "probe");
    assert_eq!(run.budget, "s");
    assert_eq!(run.k, 3);
    assert_eq!(run.quota_note, "capacity");
    assert_eq!(run.probes_allowed, 3);
    assert_eq!(run.seconds_allowed, 180);
    assert_eq!(run.registry, "<KEPIK_HOME>/dtA/dt_registry.json");
    // `opened_ts`/`opened_ev` freeze at the FIRST dt_phase; `last_ev` tracks
    // the highest `n`.
    assert_eq!(run.opened_ts, 100.5);
    assert_eq!(run.opened_ev, 4);
    assert_eq!(run.last_ev, 8);

    // Capacity is copied whole, presence-negatives preserved (`false` kept).
    assert_eq!(run.capacity.get("seconds_left"), Some(&json!(600)));
    assert_eq!(run.capacity.get("floor_applies"), Some(&json!(false)));
    assert_eq!(run.capacity.get("cap_applies"), Some(&json!(true)));

    // The candidate and its probe survived the fold.
    assert_eq!(run.candidates.len(), 1);
    assert_eq!(
        run.candidates["h1"]["claim"],
        json!("drift comes from refactors")
    );
    assert_eq!(run.probes_used(), 1);
    assert_eq!(run.probes_left(), 2);
    assert_eq!(run.candidates_unprobed(), 0);
    assert!(run.accepted_cids().contains("h1"));
    // The envelope is stripped from the stored probe payload.
    let probe = run.probes[0].as_object().unwrap();
    assert!(!probe.contains_key("kind"));
    assert!(!probe.contains_key("n"));
    assert!(!probe.contains_key("ts"));
    assert!(!probe.contains_key("run"));
    assert_eq!(probe.get("verdict"), Some(&json!("PASS")));
}

/// A new `open` closes the previous run WITH its (truncated) sheet, so starting
/// a new question never drops the facts the old one produced; the new run is a
/// separate fold entry, opened at the next row.
///
/// Oracle: `_dt_open` (`deepthink.py:556-568`) emits a `dt_phase phase=close`
/// then a `dt_score` for the old run before opening the new one. The fold sees
/// two runs, the first CLOSED with `truncated=1` and a sheet, the second OPEN.
#[test]
fn new_open_closes_previous_run_with_truncated_sheet() {
    let events = rows(json!([
        {"n": 0, "ts": 10.0, "kind": "dt_phase", "run": "dtA", "phase": "frame",
         "task": "Question one", "mode": "probe", "budget": "s", "k": 2,
         "quota_note": "capacity", "by_time": 2, "by_rounds": 1,
         "probes_allowed": 2, "seconds_allowed": 180,
         "capacity": {"seconds_left": 500, "steps_left": 8, "requests_left": 4}},
        {"n": 1, "ts": 10.5, "kind": "dt_candidate", "run": "dtA", "cid": "h1",
         "claim": "keeper fact", "status": "open"},
        {"n": 2, "ts": 12.0, "kind": "dt_phase", "run": "dtA", "phase": "close",
         "k": 2, "quota_note": "capacity", "task": "Question one",
         "mode": "probe", "budget": "s", "probes_allowed": 2,
         "seconds_allowed": 180, "truncated": 1},
        {"n": 3, "ts": 12.2, "kind": "dt_score", "run": "dtA",
         "mode": "probe", "phases": ["frame", "close"], "candidates": 1,
         "candidates_unprobed": 1, "killed_by_probe": 0, "survivors": 0,
         "probes": [],
         "lemmas": {"banked": 0, "negative": 0, "contested": 0, "declarative": 0},
         "evidence": {}, "novelty": {}, "constraints": [], "candidate_texts": [],
         "budget": {"seconds": 2.0, "probes": 0, "capacity_k": 2,
                    "turn_budget_stops": 0, "truncated": 1},
         "phases_truncated": 1, "elapsed_s": 2.0, "domain": "code", "effort": "",
         "escalated": false,
         "critiques": {"total": 0, "orphan": 0, "unaddressed": 0, "addressed": 0},
         "revisions": 0, "converged": false, "drift_risk": false,
         "hypotheses": 0, "hypotheses_unfalsifiable": 0,
         "verdict": "truncated by a new open"},
        {"n": 4, "ts": 14.0, "kind": "dt_phase", "run": "dtB", "phase": "frame",
         "task": "Question two", "mode": "probe", "budget": "s", "k": 2,
         "quota_note": "capacity", "by_time": 2, "by_rounds": 1,
         "probes_allowed": 2, "seconds_allowed": 180,
         "capacity": {"seconds_left": 400, "steps_left": 6, "requests_left": 3}}
    ]));

    let runs = DtRun::fold(&events);
    assert_eq!(
        runs.len(),
        2,
        "two run ids -> two folded runs, first-seen order"
    );

    let old = &runs[0];
    assert_eq!(old.run, "dtA");
    assert!(old.closed, "the dt_score latches the old run closed");
    assert_eq!(old.phase, "close");
    assert_eq!(old.phases, vec!["frame", "close"]);
    assert_eq!(old.truncated, 1, "the close row marks the sheet truncated");
    // The old run KEPT its candidate fact — nothing was dropped.
    assert_eq!(old.candidates.len(), 1);
    assert_eq!(old.candidates["h1"]["claim"], json!("keeper fact"));
    assert_eq!(old.candidates_unprobed(), 1);
    // The close sheet is the dt_score payload (envelope stripped).
    assert_eq!(old.sheet["verdict"], json!("truncated by a new open"));
    assert_eq!(old.sheet["phases_truncated"], json!(1));
    assert_eq!(old.sheet["budget"]["truncated"], json!(1));
    assert!(!old.sheet.contains_key("kind"));
    assert!(!old.sheet.contains_key("run"));

    let new = &runs[1];
    assert_eq!(new.run, "dtB");
    assert!(!new.closed, "the new run is open");
    assert_eq!(new.phase, "frame");
    assert_eq!(new.task, "Question two");
    assert_eq!(new.opened_ev, 4, "the new run opens at its own first row");
    assert_eq!(new.opened_ts, 14.0);
    assert!(new.sheet.is_empty(), "an open run has no sheet yet");
}

/// `dt_score` closes the run and sets its sheet; the LAST `dt_score` wins, and
/// a later candidate row cannot reopen or unfreeze it.
///
/// Oracle: the `dt_score` branch (`deepthink.py:369-372`) sets `closed` and
/// `sheet` from the row payload; a following `dt_candidate` still folds into
/// the run's candidates but never clears `closed`.
#[test]
fn dt_score_closes_the_run_and_sets_the_sheet() {
    let events = rows(json!([
        {"n": 0, "ts": 20.0, "kind": "dt_phase", "run": "dtC", "phase": "frame",
         "task": "Latch", "mode": "probe", "budget": "s", "k": 1,
         "quota_note": "capacity", "by_time": 1, "by_rounds": 1,
         "probes_allowed": 1, "seconds_allowed": 60,
         "capacity": {"seconds_left": 60, "steps_left": 2, "requests_left": 1}},
        {"n": 1, "ts": 20.5, "kind": "dt_candidate", "run": "dtC", "cid": "h1",
         "claim": "cl", "status": "open"},
        {"n": 2, "ts": 21.0, "kind": "dt_score", "run": "dtC",
         "mode": "probe", "phases": ["frame"], "candidates": 1,
         "candidates_unprobed": 1, "killed_by_probe": 0, "survivors": 0,
         "probes": [],
         "lemmas": {"banked": 0, "negative": 0, "contested": 0, "declarative": 0},
         "evidence": {}, "novelty": {}, "constraints": [], "candidate_texts": [],
         "budget": {"seconds": 1.0, "probes": 0, "capacity_k": 1,
                    "turn_budget_stops": 0, "truncated": 0},
         "phases_truncated": 0, "elapsed_s": 1.0, "verdict": "first sheet"},
        {"n": 3, "ts": 21.5, "kind": "dt_score", "run": "dtC",
         "mode": "probe", "phases": ["frame"], "candidates": 1,
         "candidates_unprobed": 1, "killed_by_probe": 0, "survivors": 0,
         "probes": [],
         "lemmas": {"banked": 0, "negative": 0, "contested": 0, "declarative": 0},
         "evidence": {}, "novelty": {}, "constraints": [], "candidate_texts": [],
         "budget": {"seconds": 1.5, "probes": 0, "capacity_k": 1,
                    "turn_budget_stops": 0, "truncated": 0},
         "phases_truncated": 0, "elapsed_s": 1.5, "verdict": "last wins"},
        {"n": 4, "ts": 22.0, "kind": "dt_candidate", "run": "dtC", "cid": "h2",
         "claim": "post-close fact", "status": "open"}
    ]));

    let runs = DtRun::fold(&events);
    assert_eq!(runs.len(), 1);
    let run = &runs[0];

    assert!(run.closed, "dt_score closes the run");
    assert_eq!(
        run.sheet["verdict"],
        json!("last wins"),
        "the last dt_score owns the sheet (idempotent re-close keeps the latest)"
    );
    assert_eq!(run.sheet["elapsed_s"], json!(1.5));
    // The row after the score still folds into candidates, but cannot reopen.
    assert_eq!(run.candidates.len(), 2);
    assert_eq!(run.candidates["h2"]["claim"], json!("post-close fact"));
    assert_eq!(run.candidates_unprobed(), 2);
    assert!(run.closed, "a post-close row does not clear the latch");
    assert_eq!(run.last_ev, 4);
}

/// The `dt_lemma` counters the SHEET reads are derived from the events, but an
/// explicit INTEGER field on the event WINS over the derivation — while a
/// non-integer field (string, bool-as-int, null) does NOT.
///
/// Oracle: `_absorb` dt_lemma branch (`deepthink.py:304-322`). Derivation
/// bumps `banked` for every non-recall row; `isinstance(ev[key], int)` adopts
/// an explicit integer verbatim (`True` is an int in Python, a string is not).
#[test]
fn fold_lemma_int_field_wins_over_derived_counters() {
    let events = rows(json!([
        {"n": 0, "ts": 30.0, "kind": "dt_phase", "run": "dtD", "phase": "frame",
         "task": "Lemmas", "mode": "probe", "budget": "s", "k": 1,
         "quota_note": "capacity", "by_time": 1, "by_rounds": 1,
         "probes_allowed": 1, "seconds_allowed": 60,
         "capacity": {"seconds_left": 60, "steps_left": 2, "requests_left": 1}},
        // L1: derived only (bank + negative + contested + declarative).
        {"n": 1, "ts": 30.5, "kind": "dt_lemma", "run": "dtD", "action": "bank",
         "id": "L1", "statement": "a", "scope": "repo", "polarity": "negative",
         "confidence": 0.9, "contested": true, "declarative": 1},
        // L2: explicit integer `banked=7` OVERWRITES the running counter.
        {"n": 2, "ts": 30.6, "kind": "dt_lemma", "run": "dtD", "action": "bank",
         "id": "L2", "statement": "b", "scope": "repo", "polarity": "positive",
         "confidence": 0.8, "banked": 7},
        // L3: a STRING `banked` is not an int -> the derivation stands.
        {"n": 3, "ts": 30.7, "kind": "dt_lemma", "run": "dtD", "action": "bank",
         "id": "L3", "statement": "c", "scope": "repo", "polarity": "positive",
         "confidence": 0.8, "banked": "99"},
        // L4: a BOOL `banked` IS an int (True == 1) -> adopted.
        {"n": 4, "ts": 30.8, "kind": "dt_lemma", "run": "dtD", "action": "bank",
         "id": "L4", "statement": "d", "scope": "repo", "polarity": "positive",
         "confidence": 0.8, "banked": true},
        // A historical recall row is skipped by the derivation but its id is kept.
        {"n": 5, "ts": 30.9, "kind": "dt_lemma", "run": "dtD", "action": "recall",
         "id": "L0", "statement": "historical"}
    ]));

    let runs = DtRun::fold(&events);
    assert_eq!(runs.len(), 1);
    let run = &runs[0];

    // Derivation: banked advances across L1..L4 (recall is skipped), and the
    // explicit ints override at L2 (7 -> 7) and L4 (True -> 1, bools are
    // Python ints). The final value matches the oracle: 1.
    assert_eq!(
        run.lemma_counts["banked"],
        json!(1),
        "banked: 1 (L1 derived) -> 7 (L2 int) -> 8 (L3 derived) -> 1 (L4 True)"
    );
    assert_eq!(run.lemma_counts["negative"], json!(1));
    assert_eq!(run.lemma_counts["contested"], json!(1));
    assert_eq!(run.lemma_counts["declarative"], json!(1));
    // The string "99" must NOT be coerced (Python isinstance(str, int) is false).
    assert_ne!(run.lemma_counts["banked"], json!("99"));
    // Recall rows contribute an id but no derivation; ids keep event order.
    assert_eq!(run.lemma_ids, vec!["L1", "L2", "L3", "L4", "L0"]);
    assert_eq!(run.last_ev, 5);
}

/// A capacity-fused critique (`status="no_round"`) can never be answered by a
/// revision, so it stays COUNTED as unaddressed — never silent. An orphan
/// (rejected) critique is excluded; a revision naming a valid critique is a
/// round.
///
/// Oracle: `critique_unaddressed()` / `revision_rounds()` (`deepthink.py:208`,
/// `:234`) and the fusion emit `_dt_critique` (`:933`).
#[test]
fn unaddressed_capacity_fused_critique_stays_counted_in_the_sheet() {
    let events = rows(json!([
        {"n": 0, "ts": 40.0, "kind": "dt_phase", "run": "dtE", "phase": "frame",
         "task": "Explain the tokamak anomaly", "mode": "quick", "budget": "s",
         "k": 2, "quota_note": "capacity", "by_time": 2, "by_rounds": 1,
         "probes_allowed": 2, "seconds_allowed": 180,
         "capacity": {"seconds_left": 300, "steps_left": 5, "requests_left": 5}},
        {"n": 1, "ts": 40.2, "kind": "dt_route", "run": "dtE", "domain": "science",
         "declared": "auto", "reason": "text domain", "effort": "quick",
         "rounds": 1, "rounds_note": "quick run: one pass"},
        // c1: capacity-fused BEFORE the billed call -> counted unaddressed.
        {"n": 2, "ts": 40.4, "kind": "dt_critique", "run": "dtE", "id": "c1",
         "dimension": "evidence", "status": "no_round", "orphan": false,
         "round": 0, "reasons": ["round budget 0/1 (quick run: one pass)"]},
        // c2: a valid critique that a revision answers.
        {"n": 3, "ts": 40.6, "kind": "dt_critique", "run": "dtE", "id": "c2",
         "dimension": "clarity", "status": "specific", "orphan": false,
         "round": 1, "problem": "ambiguous term", "verdict": "vague"},
        // c3: an orphan (rejected) -> excluded from unaddressed.
        {"n": 4, "ts": 40.8, "kind": "dt_critique", "run": "dtE", "id": "c3",
         "dimension": "quotes", "status": "orphan", "orphan": true},
        {"n": 5, "ts": 41.0, "kind": "dt_revise", "run": "dtE", "round": 1,
         "baseline": false, "addresses": ["c2", "c1"], "artifact": "revised draft",
         "delta": 12.0, "overlap": 0.8, "converged": false}
    ]));

    let runs = DtRun::fold(&events);
    assert_eq!(runs.len(), 1);
    let run = &runs[0];

    // The fused critique stays counted even though the revision NAMED it: it
    // can never be answered, so it is "unaddressed" by rule.
    assert_eq!(run.critique_unaddressed(), vec!["c1"]);
    assert_eq!(
        run.rounds_used(),
        1,
        "c2's round=1 is one round; c1's round=0 is none"
    );
    assert_eq!(
        run.valid_critiques().len(),
        1,
        "only c2 is valid (c1 fused, c3 orphan)"
    );
    assert_eq!(
        run.revision_rounds(),
        1,
        "the revision answered the valid c2"
    );
    assert_eq!(
        run.addressed_critiques(),
        vec!["c2", "c1"],
        "addresses list order is preserved"
    );
    assert_eq!(run.criteria, Vec::<String>::new());
    // The route fixed the text domain and the quick effort.
    assert_eq!(run.domain, "science");
    assert_eq!(run.effort, "quick");
    assert!(!run.escalated);
    // The revision set the artifact and did not converge.
    assert_eq!(run.artifact, "revised draft");
    assert!(!run.converged);
    assert!(!run.drift_risk());
    assert_eq!(run.last_ev, 5);
}

// ===========================================================================
// Compile-time-pinned stubs — b2/b3/b4/b5 RED targets.
//
// These compile now (name + shape frozen) and are #[ignore]d with their owning
// slice named, so they appear in the run summary as "ignored" (never silently
// skipped). Each turns green when its slice lands:
//   b2 algo_*   b3 manual.rs   b4 slate adapter   b5 probe exec (design tile).
// ===========================================================================

/// b2 (`algo_quota`): `open` clamps `seconds_allowed` to the remaining turn
/// budget but never below 1 (`deepthink.py:633-635`).
#[test]
#[ignore = "b2 (deepthink/algo_quota.rs): open-clamp lives with the quota port, not the fold"]
fn open_clamps_seconds_to_remaining_turn_budget_never_below_one() {}

/// b2 (`algo_probe`): an insensitive probe is not accepted and the receipt says why.
#[test]
#[ignore = "b2 (deepthink/algo_probe.rs): sensitivity/recheck verdict port"]
fn insensitive_probe_is_not_accepted_and_says_so() {}

/// b2 (`algo_probe`): a nonzero-exit / slow probe skips its control run.
#[test]
#[ignore = "b2 (deepthink/algo_probe.rs): control-skip rule port"]
fn control_skips_on_nonzero_exit_and_slow_probe() {}

/// b2 (`algo_probe`): a NO_REPORT probe links the ledger attempt with a `why`.
#[test]
#[ignore = "b2 (deepthink/algo_probe.rs): no-report linkage port"]
fn no_report_probe_links_attempt_with_why() {}

/// b2 (`algo_probe`): a DISPUTED metric can never be accepted.
#[test]
#[ignore = "b2 (deepthink/algo_probe.rs): disputed-metric acceptance port"]
fn disputed_metric_cannot_be_accepted() {}

/// b2 (`algo_lemma`): banking a lemma creates the decision row; a contradicting
/// lemma SUPERSEDES and never deletes the old row.
#[test]
#[ignore = "b2 (deepthink/algo_lemma.rs): lemma bank/supersede port"]
fn lemma_bank_creates_decision_row_and_contradiction_supersedes_never_deletes() {}

/// b2 (`algo_audit`): a kill without resolvable evidence marks the hypothesis
/// `unverified`, never `refuted`.
#[test]
#[ignore = "b2 (deepthink/algo_audit.rs): resolve-verdict-evidence port"]
fn kill_without_resolvable_evidence_marks_unverified_not_refuted() {}

/// b3 (`manual.rs`): a probe journals `action` then `tool_result` BEFORE any
/// `dt_probe` row (corrected order, PLAN.md §1.2 #1).
#[test]
#[ignore = "b3 (deepthink/manual.rs): manual spine action/tool_result order"]
fn probe_journals_action_and_tool_result_before_any_dt_probe_row() {}

/// b3 (`manual.rs`): the manual-mode journal is byte-compatible with the v2
/// goldens (the `manual` origin keeps the v2 event shape).
#[test]
#[ignore = "b3 (deepthink/manual.rs): manual spine byte-compatibility vs v2 goldens"]
fn manual_mode_journal_is_byte_compatible_with_v2_goldens() {}

/// b4 (`slate.rs`): the slate adapter reuses S3's renderer; an empty run
/// renders an empty block (no third renderer).
#[test]
#[ignore = "b4 (deepthink/slate.rs): adapter over slate_legacy, no third renderer"]
fn slate_adapter_reuses_s3_renderer_and_empty_run_is_empty_block() {}

/// b5 (probe exec, DESIGN TILE): a bit-identical failed probe is gated by the
/// durable attempt ledger before any approval. Needs `gate_check` (grep 0).
#[test]
#[ignore = "b5 (design tile): needs gate_check/effect_id + ToolHost exec (M5/M6)"]
fn bit_identical_failed_probe_is_gated_before_approval() {}

/// b5 (probe exec, DESIGN TILE): a denied probe journals an inconclusive
/// attempt and a `DENIED` `dt_probe` row, and runs nothing.
#[test]
#[ignore = "b5 (design tile): needs the approval broker + probe exec (M6)"]
fn denied_probe_journals_inconclusive_attempt_and_denied_dt_probe() {}

/// b5 (probe exec, DESIGN TILE): `verify` runs a live check once without a
/// control, and an adversarial downgrade applies.
#[test]
#[ignore = "b5 (design tile): needs probe exec + verdict resolution (M5/M6)"]
fn verify_check_runs_once_without_control_and_adversarial_downgrade_applies() {}
