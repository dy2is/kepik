//! M8d-d1-scout — subagent supervisor RED/GREEN suite (pure module).
//!
//! Fifteen LIVE d1 tests (each killed by an inverse mutation where the brief
//! names one) plus four COMPILE-TIME-PINNED `#[ignore]` stubs for the d2 /
//! post-M8a named REDs (the tests_deepthink.rs convention: the name and shape
//! are frozen now so a later slice cannot silently rename them; the run
//! summary shows them as `ignored`, never silently skipped).
//!
//! Oracle: the frozen Python `kern/engine/subagents.py` (never edited). Every
//! expected literal here was read out of that oracle at this base; the
//! citation next to each test names the oracle lines.
//!
//! Quarantine: this file reads nothing and writes nothing; the fold is a pure
//! `&[Value]`/scalar reducer. Default-OFF; no live wiring; no `subagent`
//! descriptor is advertised while `builtin_descriptors(false)` holds.

use std::cell::Cell;

use serde_json::{json, Value};

use crate::memory::slate_legacy::{scan_subagents, slate_subagents, SubagentCaps};
use crate::subagents::permit::{PermitDisposition, PermitKind, PermitPools};
use crate::subagents::report::{
    capped_report_fallback, distilled_report, evaluate_report, fmt_grouped, parse_report,
    reformat_prompt, reformat_steps_cap, report_retry_enabled, ANSWER_INLINE_CAP,
};
use crate::subagents::retry::{
    is_infra_error, max_infra_retries, maybe_autoretry_infra, retry_backoff_s, INFRA_ERROR_MARKERS,
};
use crate::subagents::salvage::{
    looks_like_error, salvage_error_result, salvage_text, SALVAGE_HEADER,
};
use crate::subagents::watchdog::{
    budget_deadline_error, budget_tokens_error, guarded_watchdog, is_kill_diagnosis,
    parse_stall_window, race_resolution, run_kill_path, stall_error, timeout_report_body,
    GuardExit, ProgressEvent, RaceResolution, WatchdogDecision, WatchdogFault, WatchdogRuntime,
    WatchdogState, DEFAULT_STALL_WINDOW_S, MAX_STALL_WINDOW_S, MIN_STALL_WINDOW_S,
    STALL_WINDOW_ENV,
};
use crate::subagents::{
    delegation_guard_refusal, depth_refusal, derive_objective, empty_handoff_refusal, finish_row,
    finish_row_with_status, resolve_deliverable, resolve_spawn, spawn_row, steps_cap,
    zombie_guard_complete, FinishJournaled, FinishLedger, SpawnResolution, SubagentEntry,
    SubagentFinishRow, SubagentRetryRow, SubagentSpawnRow, SubagentsRegistry, Trace, TraceStep,
    DEFAULT_DELIVERABLE, DELEGATE_SPAWN_LIMIT, ZOMBIE_CANCEL_ERROR,
};

/// Build journal rows for one fixture (the envelope keys the fold reads:
/// `kind`, `handle`, `n`, plus the contract fields).
fn rows(value: Value) -> Vec<Value> {
    value.as_array().expect("fixture is an array").clone()
}

/// Minimal registry entry for terminal-path tests.
fn entry(handle: &str) -> SubagentEntry {
    SubagentEntry {
        handle: handle.to_owned(),
        task: "t".to_owned(),
        model: "m".to_owned(),
        started: 0.0,
        max_steps: 50,
        completed: false,
        result: None,
        error: None,
        report_path: None,
        infra_retry: 0,
        retried_as: None,
        mode: "rw".to_owned(),
        objective: "t".to_owned(),
        deliverable: None,
        done_when: None,
        report: None,
    }
}

fn finish_rows(journal: &[Value], handle: &str) -> usize {
    journal
        .iter()
        .filter(|row| {
            row.get("kind").and_then(Value::as_str) == Some("subagent_finish")
                && row.get("handle").and_then(Value::as_str) == Some(handle)
        })
        .count()
}

// ===========================================================================
// d1 LIVE tests.
// ===========================================================================

/// `_tool_spawn` contract: objective derived from the task when absent, the
/// task backfilled from the objective when absent, deliverable default, mode
/// defaulting to `rw` and lowercased, and `steps_cap = max(5, min(max_steps
/// or 50, 120))` (`subagents.py:543-582`).
#[test]
fn spawn_contract_derives_objective_and_defaults() {
    // v1 shape: task only → objective derives from the task.
    let v1 = resolve_spawn(
        "sub_1",
        "audit the repo",
        "",
        "",
        "RW",
        0,
        0,
        None,
        None,
        None,
    );
    assert_eq!(
        v1,
        SpawnResolution::Spawned {
            handle: "sub_1".to_owned(),
            mode: "rw".to_owned(),
            objective: "audit the repo".to_owned(),
            task: "audit the repo".to_owned(),
            deliverable: DEFAULT_DELIVERABLE.to_owned(),
            steps_cap: 80,
            timeout_s: None,
            max_tokens: None,
        }
    );
    // v2 shape: objective only → the task backfills from the objective
    // (journal/report keep ONE truth).
    let v2 = resolve_spawn(
        "sub_2",
        "",
        "  audit logs  ",
        "",
        "ro",
        0,
        0,
        None,
        None,
        None,
    );
    assert_eq!(
        v2,
        SpawnResolution::Spawned {
            handle: "sub_2".to_owned(),
            mode: "ro".to_owned(),
            objective: "audit logs".to_owned(),
            task: "audit logs".to_owned(),
            deliverable: DEFAULT_DELIVERABLE.to_owned(),
            steps_cap: 80,
            timeout_s: None,
            max_tokens: None,
        }
    );
    // An explicit deliverable is preserved (stripped).
    let explicit = resolve_spawn(
        "sub_3",
        "t",
        "",
        "  a findings doc ",
        "",
        0,
        0,
        None,
        None,
        None,
    );
    assert_eq!(
        explicit,
        SpawnResolution::Spawned {
            handle: "sub_3".to_owned(),
            mode: "rw".to_owned(),
            objective: "t".to_owned(),
            task: "t".to_owned(),
            deliverable: "a findings doc".to_owned(),
            steps_cap: 80,
            timeout_s: None,
            max_tokens: None,
        }
    );
    // Both empty → the verbatim empty-handoff refusal (MAST FM-1.1).
    assert_eq!(
        resolve_spawn("sub_4", "  ", "", "", "", 0, 0, None, None, None),
        SpawnResolution::Refused(empty_handoff_refusal().to_owned())
    );
    // steps_cap clamps both ways; an explicit 0 falls back to the default (80).
    assert_eq!(steps_cap(None), 80);
    assert_eq!(steps_cap(Some(0)), 80);
    assert_eq!(steps_cap(Some(1)), 5);
    assert_eq!(steps_cap(Some(64)), 64);
    assert_eq!(steps_cap(Some(999)), 300);
    // Unknown mode is refused verbatim (subagents.py:566-568).
    assert_eq!(
        resolve_spawn("sub_5", "t", "", "", "zoom", 0, 0, None, None, None),
        SpawnResolution::Refused(
            "error: unknown mode 'zoom' — spawn accepts mode='ro' (readonly \
             child, separate reader pool) or mode='rw'."
                .to_owned()
        )
    );
    // Derivation helpers stay in lockstep.
    assert_eq!(derive_objective("t", "  "), "t");
    assert_eq!(derive_objective("t", "o"), "o");
    assert_eq!(resolve_deliverable(""), DEFAULT_DELIVERABLE);
}

/// `depth >= 2` refuses with the verbatim depth line; a depth-1 parent still
/// spawns (`subagents.py:588-589`).
#[test]
fn depth_two_children_are_refused() {
    assert_eq!(
        resolve_spawn("sub_9", "t", "", "", "", 2, 0, None, None, None),
        SpawnResolution::Refused(depth_refusal().to_owned())
    );
    // depth 2 refuses even with a roomy delegation counter.
    assert_eq!(
        resolve_spawn("sub_9", "t", "", "", "", 2, 0, None, Some(30.0), Some(9)),
        SpawnResolution::Refused(depth_refusal().to_owned())
    );
    // depth 1 with room spawns fine.
    assert!(matches!(
        resolve_spawn("sub_9", "t", "", "", "", 1, 0, None, None, None),
        SpawnResolution::Spawned { .. }
    ));
}

/// The delegation guard refuses a depth>=1 parent with 4+ live children; a
/// root parent (depth 0) is never guarded (`subagents.py:591-599`).
#[test]
fn delegation_guard_refuses_beyond_four_live_children() {
    assert_eq!(DELEGATE_SPAWN_LIMIT, 4);
    assert_eq!(
        resolve_spawn("sub_9", "t", "", "", "", 1, 4, None, None, None),
        SpawnResolution::Refused(delegation_guard_refusal(4))
    );
    assert_eq!(
        resolve_spawn("sub_9", "t", "", "", "", 1, 7, None, None, None),
        SpawnResolution::Refused(delegation_guard_refusal(7))
    );
    assert!(matches!(
        resolve_spawn("sub_9", "t", "", "", "", 1, 3, None, None, None),
        SpawnResolution::Spawned { .. }
    ));
    // The guard is depth>=1 ONLY: a root parent with many children is fine.
    assert!(matches!(
        resolve_spawn("sub_9", "t", "", "", "", 0, 99, None, None, None),
        SpawnResolution::Spawned { .. }
    ));
}

/// Queue time is not the child's fault (h127 C1 + the h194 stall fix): while
/// queued for a permit the watchdog never stalls, and the wall-clock deadline
/// is stamped at ACQUISITION, so a long queue wait can never eat the budget
/// (`subagents.py:653-700`).
#[test]
fn queue_time_does_not_count_towards_stall_or_wall_budget() {
    let mut pools = PermitPools::new();
    // Fill the writer pool at t=0.
    for n in 1..=3 {
        assert!(matches!(
            pools.acquire(&format!("w{n}"), PermitKind::Writer, 0.0, Some(100.0)),
            PermitDisposition::Granted(_)
        ));
    }
    // The 4th writer queues (no stall/budget machinery runs for it).
    assert_eq!(
        pools.acquire("w4", PermitKind::Writer, 0.0, Some(100.0)),
        PermitDisposition::Queued { queued_at: 0.0 }
    );
    assert!(pools.queued("w4"));

    // Watchdog while queued: wired as granted_at=None, the child may wait
    // FAR past the stall window and the wall timeout with zero decisions.
    let mut queued_watch = WatchdogState::with_window(0.0, 240.0);
    let queued_runtime = WatchdogRuntime {
        granted_at: None,
        deadline_s: None,
        max_tokens: None,
    };
    assert_eq!(
        queued_watch.poll(ProgressEvent::IdleTick { at: 10_000.0 }, &queued_runtime, 0),
        WatchdogDecision::Polling
    );
    assert_eq!(
        queued_watch.poll(
            ProgressEvent::IdleTick { at: 100_000.0 },
            &queued_runtime,
            0
        ),
        WatchdogDecision::Polling
    );

    // Release at t=1000: w4 is granted NOW, and its deadline is stamped at
    // ACQUISITION (1000 + 100), not at spawn (0 + 100).
    let released = pools.release("w1", 1_000.0).expect("w1 held a lease");
    assert_eq!(released.handle, "w1");
    assert!(pools.is_held("w4"));
    let lease = pools.lease("w4").expect("w4 granted on release");
    assert_eq!(lease.granted_at, 1_000.0);
    assert_eq!(lease.deadline_s, Some(1_100.0));

    // Poll just under the stamped deadline: still polling (would already be a
    // BudgetDeadline at t=100 if queue time counted).
    let mut watch = WatchdogState::with_window(1_000.0, 240.0);
    let runtime = WatchdogRuntime {
        granted_at: Some(1_000.0),
        deadline_s: lease.deadline_s,
        max_tokens: None,
    };
    assert_eq!(
        watch.poll(ProgressEvent::IdleTick { at: 1_099.0 }, &runtime, 0),
        WatchdogDecision::Polling
    );
    assert_eq!(
        watch.poll(ProgressEvent::IdleTick { at: 1_100.0 }, &runtime, 0),
        WatchdogDecision::BudgetDeadline { timeout_s: 100.0 }
    );
}

/// A stall needs the FULL window of no observable progress: idle ticks at
/// window-1 and window decide differently, and any progress event (streamed
/// text/thinking/tool label — the reqs-delta is modelled as `Progress`)
/// resets the clock (`subagents.py:719-731`).
#[test]
fn stall_requires_no_observable_progress_for_the_window() {
    let runtime = WatchdogRuntime {
        granted_at: Some(0.0),
        deadline_s: None,
        max_tokens: None,
    };
    let mut watch = WatchdogState::with_window(0.0, 240.0);
    assert_eq!(
        watch.poll(ProgressEvent::IdleTick { at: 239.0 }, &runtime, 0),
        WatchdogDecision::Polling
    );
    assert_eq!(
        watch.poll(ProgressEvent::IdleTick { at: 240.0 }, &runtime, 0),
        WatchdogDecision::Stall { idle_for_s: 240.0 }
    );
    // Progress at t=100 resets: the stall then lands at 340, not 240.
    let mut watch = WatchdogState::with_window(0.0, 240.0);
    assert_eq!(
        watch.poll(ProgressEvent::Progress { at: 100.0 }, &runtime, 0),
        WatchdogDecision::Polling
    );
    assert_eq!(
        watch.poll(ProgressEvent::IdleTick { at: 240.0 }, &runtime, 0),
        WatchdogDecision::Polling
    );
    assert_eq!(
        watch.poll(ProgressEvent::IdleTick { at: 340.0 }, &runtime, 0),
        WatchdogDecision::Stall { idle_for_s: 240.0 }
    );
    // The journaled error line is the oracle's verbatim rendering.
    assert_eq!(stall_error(240.0), "stalled 240s with no progress");
    assert_eq!(stall_error(241.7), "stalled 241s with no progress");
    // Budget kill lines are verbatim too (they are never infra errors).
    assert_eq!(
        budget_deadline_error(120.0),
        "budget timeout: exceeded the timeout_s=120s wall-clock budget while running"
    );
    assert_eq!(
        budget_tokens_error(900, 500),
        "budget tokens: 900 used > max_tokens=500"
    );
}

/// A crash inside the babysitter can never become a kill order: the guarded
/// fold swallows the fault, traces it, and keeps polling; only a genuine
/// stall/breaker/budget diagnosis (or the child finishing) ends the guard,
/// and a diagnosis-less watchdog exit re-waits the BODY alone
/// (`subagents.py:910-953`).
#[test]
fn watchdog_crash_is_not_a_kill_order() {
    let fault = |cause: &str| WatchdogFault {
        cause: cause.to_owned(),
    };
    // A faulting poll is swallowed and the guard continues to a LATER genuine
    // decision.
    let mut swallowed = Vec::new();
    let exit = guarded_watchdog(
        vec![
            Err(fault("babysitter blew up")),
            Ok(WatchdogDecision::Polling),
            Err(fault("babysitter blew up again")),
            Ok(WatchdogDecision::Stall { idle_for_s: 240.0 }),
        ],
        || false,
        &mut swallowed,
    );
    assert_eq!(
        exit,
        GuardExit::Decision(WatchdogDecision::Stall { idle_for_s: 240.0 })
    );
    assert_eq!(swallowed.len(), 2);
    assert_eq!(swallowed[0].cause, "babysitter blew up");

    // A guard that only ever faults and then ends exits UNSTALLED — not a
    // kill.
    let mut swallowed = Vec::new();
    let exit = guarded_watchdog(
        vec![Err(fault("boom")), Err(fault("boom"))],
        || false,
        &mut swallowed,
    );
    assert_eq!(exit, GuardExit::StoppedUnstalled);
    assert_eq!(swallowed.len(), 2);

    // The child finishing first ends the guard cleanly, faults or not.
    let mut swallowed = Vec::new();
    let exit = guarded_watchdog(
        vec![Err(fault("boom")), Ok(WatchdogDecision::Polling)],
        || true,
        &mut swallowed,
    );
    assert_eq!(exit, GuardExit::ChildDone);

    // The race: a diagnosis-less watchdog exit (a crash) RE-WAITS the body;
    // only a `stalled`/`breaker`/`budget` diagnosis is a kill order.
    assert!(is_kill_diagnosis(Some("stalled 240s with no progress")));
    assert!(is_kill_diagnosis(Some("budget timeout: exceeded")));
    assert!(!is_kill_diagnosis(Some("babysitter blew up")));
    assert!(!is_kill_diagnosis(None));
    assert_eq!(race_resolution(false, None), RaceResolution::RewaitBody);
    assert_eq!(
        race_resolution(false, Some("babysitter blew up")),
        RaceResolution::RewaitBody
    );
    assert_eq!(
        race_resolution(false, Some("stalled 240s with no progress")),
        RaceResolution::Kill
    );
    assert_eq!(
        race_resolution(
            false,
            Some("budget timeout: exceeded the timeout_s=5s wall-clock budget while running")
        ),
        RaceResolution::Kill
    );
    assert_eq!(race_resolution(true, None), RaceResolution::BodyFinished);
}

/// The watchdog kill path salvages FIRST (the finish row must carry the real
/// report pointer), releases the permit (the lease protects the salvage),
/// then journals exactly ONE finish row — the ledger refuses any duplicate
/// from the dying body's own handler (`subagents.py:665-720`, h194-m).
#[test]
fn watchdog_kill_salvages_then_journals_exactly_one_finish() {
    let mut journal: Vec<Value> = Vec::new();
    let mut ledger = FinishLedger::new();
    let mut trace = Trace::default();
    // One shared permit cell: the probe answers "is the lease still held?"
    // and the release flips it — so the ORDER of the two calls is observable.
    let lease_held = Cell::new(true);
    let outcome = run_kill_path(
        &mut journal,
        &mut ledger,
        &mut trace,
        "sub_1",
        "audit the repo",
        &stall_error(240.0),
        5,
        50,
        "### `scratch/findings.md`\n\npartial findings\n",
        || lease_held.get(),
        || lease_held.set(false),
    );
    // Salvage renders the report body BEFORE the finish row exists.
    assert!(outcome.body.contains("SALVAGED AFTER TIMEOUT"));
    assert!(outcome.body.contains("partial findings"));
    assert_eq!(outcome.report_path.as_deref(), Some("sub_1_report.md"));
    // The permit was still held DURING salvage; the release came after.
    assert!(outcome.permit_held_during_salvage);
    assert!(!lease_held.get());
    // Salvage -> release -> finish, exactly once.
    assert_eq!(
        trace.0,
        vec![TraceStep::Salvage, TraceStep::Release, TraceStep::Finish]
    );
    assert_eq!(outcome.finish_journaled, FinishJournaled::Emitted);
    assert_eq!(finish_rows(&journal, "sub_1"), 1);
    let finish = &journal[0];
    assert_eq!(finish["kind"], "subagent_finish");
    assert_eq!(finish["handle"], "sub_1");
    assert_eq!(finish["error"], "stalled 240s with no progress");
    assert_eq!(finish["report_path"], "sub_1_report.md");

    // The timeout report body falls back to the oracle's placeholder text
    // when no artefacts were produced.
    let empty = timeout_report_body("sub_2", "t", &stall_error(240.0), 0, 50, "");
    assert!(empty.contains(
        "(no artefacts produced before the watchdog fired — the child was still in its read loop at timeout)"
    ));
    assert!(empty.starts_with("# Subagent Report (sub_2) — SALVAGED AFTER TIMEOUT\n"));
    assert!(empty.contains("Error: stalled 240s with no progress at step 0/50"));
}

/// A queued cancel drops the queued request (no permit is leaked) and the
/// zombie guard completes the entry with the fixed error — WITHOUT emitting a
/// finish row (`subagents.py:1008-1035`).
#[test]
fn queued_cancel_leaves_no_zombie_and_releases_the_permit() {
    let mut pools = PermitPools::new();
    for n in 1..=3 {
        pools.acquire(&format!("w{n}"), PermitKind::Writer, 0.0, Some(100.0));
    }
    assert_eq!(
        pools.acquire("w4", PermitKind::Writer, 0.0, Some(100.0)),
        PermitDisposition::Queued { queued_at: 0.0 }
    );
    assert!(pools.queued("w4"));
    assert!(!pools.is_held("w4"));

    // Cancel while queued: the request is dropped, nothing is held.
    assert!(pools.cancel_queued("w4"));
    assert!(!pools.queued("w4"));
    assert!(!pools.is_held("w4"));
    assert_eq!(pools.queued_len(), 0);
    // A second cancel is a no-op (nothing left to drop).
    assert!(!pools.cancel_queued("w4"));

    // The zombie guard marks the entry terminal with the fixed error and
    // journals NOTHING (a child that never started has no finish to report).
    let journal: Vec<Value> = Vec::new();
    let mut sub_4 = entry("sub_4");
    zombie_guard_complete(&mut sub_4);
    assert!(sub_4.completed);
    assert_eq!(sub_4.error.as_deref(), Some(ZOMBIE_CANCEL_ERROR));
    assert_eq!(finish_rows(&journal, "sub_4"), 0);
    // The guard never overwrites a diagnosis already set (the stall/budget
    // case).
    let mut stalled = entry("sub_5");
    stalled.error = Some(stall_error(240.0));
    zombie_guard_complete(&mut stalled);
    assert_eq!(
        stalled.error.as_deref(),
        Some("stalled 240s with no progress")
    );

    // A permanent cancel of a RUNNING child is a different path: it releases
    // the held lease (the caller had it) and does not touch the queue.
    let mut pools = PermitPools::new();
    pools.acquire("w9", PermitKind::Writer, 0.0, Some(100.0));
    assert!(pools.is_held("w9"));
    let lease = pools.release("w9", 50.0).expect("w9 held");
    assert_eq!(lease.handle, "w9");
    assert_eq!(pools.held_count(), 0);
    assert!(!pools.queued("w9"));
}

/// A budget kill is a contract event, never an infra failure: its error line
/// cannot match `_is_infra_error` and it is never auto-retried
/// (`subagents.py:90-99`, `:700-717`).
#[test]
fn budget_kill_is_not_infra_retried() {
    let deadline = budget_deadline_error(120.0);
    let tokens = budget_tokens_error(900, 500);
    assert!(!is_infra_error(&deadline));
    assert!(!is_infra_error(&tokens));
    // The stall line is equally non-retryable.
    assert!(!is_infra_error(&stall_error(240.0)));
    // …even though the same text with a real marker WOULD be: the exclusion
    // is the budget/stall diagnosis itself.
    assert!(is_infra_error("rate_limit exceeded"));
    // And the retry fold refuses them explicitly.
    assert_eq!(maybe_autoretry_infra(&deadline, false, 0, 1, "sub_2"), None);
    assert_eq!(maybe_autoretry_infra(&tokens, false, 0, 1, "sub_2"), None);
    assert_eq!(
        maybe_autoretry_infra(&stall_error(240.0), false, 0, 1, "sub_2"),
        None
    );
}

/// `_is_infra_error`: only the head-400-char markers retry; `context_length`
/// and `[content` are ALWAYS excluded (re-running overflows identically);
/// watchdog/stall/breaker/cancel/interrupt diagnoses never retry; the retry
/// budget is clamp(0..2) and the backoff is `min(2*attempt, 8)`
/// (`subagents.py:83-107`).
#[test]
fn infra_markers_only_do_retry_context_length_never() {
    assert_eq!(INFRA_ERROR_MARKERS.len(), 11);
    for marker in INFRA_ERROR_MARKERS {
        assert!(is_infra_error(&format!("boom {marker} boom")), "{marker}");
    }
    // context_length is deliberately excluded, even when a marker rides
    // along.
    assert!(!is_infra_error("context_length exceeded"));
    assert!(!is_infra_error("[content truncated] rate_limit"));
    assert!(!is_infra_error("context_length http status=500"));
    // Refused heads.
    assert!(!is_infra_error("watchdog killed the child"));
    assert!(!is_infra_error("stalled 240s with no progress"));
    assert!(!is_infra_error("breaker tripped"));
    assert!(!is_infra_error("cancelled before completion"));
    assert!(!is_infra_error(
        "interrupted by runtime restart; inspect child journal before retry"
    ));
    assert!(!is_infra_error(""));
    // Only the head-400-char window is read.
    let long_tail = format!("{} rate_limit", "x".repeat(500));
    assert!(!is_infra_error(&long_tail));
    let inside = format!("{} rate_limit", "x".repeat(380));
    assert!(is_infra_error(&inside));
    // Case-insensitive.
    assert!(is_infra_error("HTTP STATUS=429 from the gateway"));

    // Budget clamp: default 1, hard ceiling 2, floor 0.
    assert_eq!(max_infra_retries(None), 1);
    assert_eq!(max_infra_retries(Some("0")), 0);
    assert_eq!(max_infra_retries(Some("2")), 2);
    assert_eq!(max_infra_retries(Some("9")), 2);
    assert_eq!(max_infra_retries(Some("-4")), 0);
    assert_eq!(max_infra_retries(Some("nonsense")), 1);
    // Backoff: min(2*attempt, 8).
    assert_eq!(retry_backoff_s(1), 2.0);
    assert_eq!(retry_backoff_s(2), 4.0);
    assert_eq!(retry_backoff_s(4), 8.0);
    assert_eq!(retry_backoff_s(9), 8.0);

    // The retry fold: a real infra error retries ONCE with the lineage note.
    let outcome = maybe_autoretry_infra("rate_limit exceeded", false, 0, 1, "sub_2")
        .expect("infra error retries");
    assert_eq!(outcome.attempt, 1);
    assert_eq!(outcome.backoff_s, 2.0);
    assert_eq!(outcome.new_handle, "sub_2");
    assert!(outcome
        .note
        .contains("<retry-context>Attempt 1 of this task"));
    assert!(outcome.note.contains("rate_limit exceeded"));
    assert_eq!(outcome.reason, "rate_limit exceeded");
    // Already retried / budget spent / non-infra → no retry.
    assert_eq!(
        maybe_autoretry_infra("rate_limit exceeded", true, 0, 1, "sub_3"),
        None
    );
    assert_eq!(
        maybe_autoretry_infra("rate_limit exceeded", false, 1, 1, "sub_3"),
        None
    );
    assert_eq!(
        maybe_autoretry_infra("context_length exceeded", false, 0, 2, "sub_3"),
        None
    );
    // reason is err[:160] (the marker sits inside the head-400 window).
    let long = format!("{} rate_limit", "y".repeat(300));
    let outcome = maybe_autoretry_infra(&long, false, 0, 1, "sub_4").expect("retries");
    assert_eq!(outcome.reason.chars().count(), 160);
    assert!(outcome.reason.chars().all(|ch| ch == 'y' || ch == ' '));
    // A marker BEYOND the head-400 window is invisible.
    let beyond = format!("{} rate_limit", "y".repeat(500));
    assert!(!is_infra_error(&beyond));
    assert_eq!(maybe_autoretry_infra(&beyond, false, 0, 2, "sub_5"), None);
}

/// `report_without_answer`: an honest reply without `## Answer` gets exactly
/// ONE reformat turn at `min(4, steps_cap)`; if that still fails the wait
/// surface falls back to the capped raw report (`subagents.py:1085-1120`,
/// `:1356-1375`).
#[test]
fn report_without_answer_gets_one_reformat_turn_then_capped_fallback() {
    assert!(report_retry_enabled(None));
    assert!(report_retry_enabled(Some("1")));
    assert!(!report_retry_enabled(Some("0")));
    assert!(!report_retry_enabled(Some("false")));
    assert_eq!(reformat_steps_cap(50), 4);
    assert_eq!(reformat_steps_cap(3), 3);
    assert!(reformat_prompt().contains("did not use the required report format"));

    // Honest reply without ## Answer → one turn, then the second reply is
    // accepted.
    let calls = Cell::new(0);
    let seen_steps = Cell::new(0i64);
    let seen_prompt = std::cell::RefCell::new(String::new());
    let good = "## Answer\nfixed up\n\n## Confidence\nhigh — verified";
    let outcome = evaluate_report(
        "sub_1",
        "I did the work but my writeup is freeform.",
        50,
        None,
        "sub_1_report.md",
        &mut |prompt, steps| {
            calls.set(calls.get() + 1);
            seen_steps.set(steps as i64);
            *seen_prompt.borrow_mut() = prompt.to_owned();
            good.to_owned()
        },
    );
    assert_eq!(calls.get(), 1);
    assert_eq!(seen_steps.get(), 4);
    assert_eq!(seen_prompt.borrow().as_str(), reformat_prompt());
    assert!(outcome.reformatted);
    assert!(outcome.contract_ok);
    assert_eq!(outcome.reply, good);
    assert!(outcome.parent_view.contains("## Answer"));
    assert!(outcome.parent_view.contains("distilled"));

    // Still no answer after the single turn → capped raw fallback, no
    // distillation, no second turn.
    let calls = Cell::new(0);
    let outcome = evaluate_report(
        "sub_2",
        "still freeform",
        50,
        None,
        "",
        &mut |_prompt, _steps| {
            calls.set(calls.get() + 1);
            "also freeform".to_owned()
        },
    );
    assert_eq!(calls.get(), 1);
    assert!(!outcome.reformatted);
    assert!(!outcome.contract_ok);
    assert!(outcome.parent_view.contains("no structured sections"));
    assert!(outcome.parent_view.contains("still freeform"));

    // The operator kill-switch: zero reformat turns.
    let calls = Cell::new(0);
    let outcome = evaluate_report(
        "sub_3",
        "freeform",
        50,
        Some("0"),
        "",
        &mut |_prompt, _steps| {
            calls.set(calls.get() + 1);
            good.to_owned()
        },
    );
    assert_eq!(calls.get(), 0);
    assert!(!outcome.contract_ok);

    // An error-looking reply NEVER burns the reformat turn (P6: salvage is
    // the sibling path).
    let calls = Cell::new(0);
    let outcome = evaluate_report(
        "sub_4",
        "http status=502 bad gateway",
        50,
        None,
        "",
        &mut |_prompt, _steps| {
            calls.set(calls.get() + 1);
            good.to_owned()
        },
    );
    assert_eq!(calls.get(), 0);
    assert!(!outcome.contract_ok);

    // The capped raw fallback: >20k inlines head + tail with the elision
    // marker; ≤20k is untouched; the pointer suffix appears when known.
    let big = "A".repeat(15_000) + &"B".repeat(15_000);
    let capped = capped_report_fallback("sub_5", &big, "sub_5_report.md");
    assert!(capped.contains("[report truncated: 30,000 chars total; 10,000 middle chars elided]"));
    assert!(capped.contains("(Full report: sub_5_report.md)"));
    assert!(
        capped.starts_with("subagent sub_5 completed report (no structured sections — raw reply):")
    );
    let small = capped_report_fallback("sub_6", "short", "");
    assert!(small.contains("short"));
    assert!(!small.contains("truncated"));
    assert_eq!(fmt_grouped(7_000), "7,000");
    assert_eq!(fmt_grouped(1_234_567), "1,234,567");
    assert_eq!(fmt_grouped(999), "999");
}

/// `_distilled_report`: only Answer (capped at 6000, with the truncation
/// marker), Confidence and Open questions inline; Evidence stays behind the
/// full-report pointer; artifacts ride as one-line 400-capped pointers
/// (`subagents.py:328-358`).
#[test]
fn distilled_report_caps_answer_and_keeps_evidence_behind_pointer() {
    let long_answer = "A".repeat(ANSWER_INLINE_CAP + 1_000);
    let report = format!(
        "## Answer\n{long_answer}\n\n## Evidence\nfile:1 citation SECRET-EVIDENCE\n\n\
         ## Artifacts\nalpha.md\nbeta.md\n\n## Confidence\nhigh — verified against the fixtures\n\n\
         ## Open questions\nnone\n"
    );
    let parsed = parse_report(&report).expect("has an Answer section");
    let distilled = distilled_report("sub_1", &parsed, "scratch/sub_1_report.md");
    assert!(distilled.contains(
        "subagent sub_1 completed report (distilled — full report: scratch/sub_1_report.md):"
    ));
    assert!(distilled.contains("## Answer"));
    assert!(distilled.contains("…[answer truncated: 7,000 chars total — full text in the report]"));
    assert!(!distilled.contains("SECRET-EVIDENCE"));
    assert!(distilled.contains("## Confidence\nhigh — verified against the fixtures"));
    assert!(distilled.contains("## Open questions\nnone"));
    assert!(distilled.contains("Artifacts (pointers): alpha.md beta.md"));
    assert!(distilled.contains(
        "(Evidence and full section bodies live in the report file — read it if you need the citations.)"
    ));
    // A short answer is untouched and the Answer cap does not fire.
    let short = parse_report("## Answer\nshort\n").expect("Answer");
    let distilled = distilled_report("sub_2", &short, "");
    assert!(distilled.contains("## Answer\nshort"));
    assert!(!distilled.contains("[answer truncated"));
    assert!(distilled.contains("full report: on disk"));
    // A missing Answer section is a contract failure.
    assert_eq!(parse_report("freeform prose"), None);
    assert_eq!(parse_report(""), None);
    assert_eq!(parse_report("## Confidence\nhigh"), None);
    // Whitespace-flexible headings and first-occurrence-wins (Python
    // `setdefault`: the duplicate `## answer` is TOLERATED, not merged).
    let flex = parse_report("##  ANSWER  : same line\nbody\n\n## answer\nsecond")
        .expect("flexible heading");
    assert_eq!(flex.len(), 1);
    assert_eq!(flex[0].0, "answer");
    assert_eq!(flex[0].1, "same line\nbody");
}

/// The error-result salvage path: a final reply that LOOKS like an error is
/// not the deliverable — the diagnosis is kept (`reply[:200]`) and the
/// scratch is salvaged into the reply, bounded at 20k/file + 40k/total
/// (`subagents.py:108-170`, `:1123-1133`).
#[test]
fn error_result_salvages_scratch_into_report_file() {
    // `_looks_like_error` shape checks.
    assert!(looks_like_error("[error]"));
    assert!(looks_like_error("error: bad gateway"));
    assert!(looks_like_error("stage=transport"));
    assert!(looks_like_error("HTTP status=502"));
    assert!(looks_like_error(""));
    assert!(looks_like_error("   "));
    assert!(!looks_like_error("## Answer\nall good"));
    assert!(!looks_like_error("errorless prose"));

    // Error result + salvage → the wrapper replaces the reply; the original
    // diagnosis survives on the entry.
    let salvaged = "### `scratch/findings.md`\n\nreal work\n";
    let outcome = salvage_error_result("http status=502 boom", salvaged).expect("error-looking");
    assert!(outcome.salvaged);
    assert_eq!(outcome.error, "http status=502 boom");
    assert!(outcome.reply.contains("⚠ subagent ended without a clean final report (last output looked like an error). Salvaged work:"));
    assert!(outcome.reply.contains("real work"));
    // Error result + NO salvage → the reply is unchanged but the diagnosis
    // is still kept.
    let outcome = salvage_error_result("error: boom", "   ").expect("error-looking");
    assert!(!outcome.salvaged);
    assert_eq!(outcome.reply, "error: boom");
    assert_eq!(outcome.error, "error: boom");
    // Empty reply is an error too (oracle: `not text` → True).
    let outcome = salvage_error_result("", "").expect("empty is an error");
    assert_eq!(outcome.error, "");
    // An honest reply is never salvaged.
    assert_eq!(salvage_error_result("## Answer\nfine", salvaged), None);

    // Bounded rendering: per-file 20k / total 40k, then path-only entries.
    let big_a = "A".repeat(25_000);
    let big_b = "B".repeat(25_000);
    let big_c = "C".repeat(100);
    let entries = vec![
        ("scratch/a.md".to_owned(), Some(big_a)),
        ("scratch/b.md".to_owned(), Some(big_b)),
        ("scratch/c.md".to_owned(), Some(big_c)),
        ("scratch/missing.md".to_owned(), None),
        ("scratch/empty.md".to_owned(), Some(String::new())),
    ];
    let (text, artifacts) = salvage_text(&entries, 20_000, 40_000);
    assert!(text.starts_with(SALVAGE_HEADER));
    assert!(text.contains("### `scratch/a.md` (truncated to 20000 chars — full text on disk)"));
    assert!(text.contains("…[truncated]"));
    assert!(text.contains("### `scratch/b.md` (truncated to 20000 chars — full text on disk)"));
    assert!(text.contains("### `scratch/c.md` (full text on disk — salvage budget spent)"));
    assert!(text.contains("### `scratch/missing.md` (unreadable)\n"));
    assert!(!text.contains("scratch/empty.md"));
    assert_eq!(
        artifacts,
        vec![
            "scratch/a.md".to_owned(),
            "scratch/b.md".to_owned(),
            "scratch/c.md".to_owned()
        ]
    );
    // No artifacts → no header (the wait path then keeps the bare reply).
    let (text, artifacts) = salvage_text(&[("scratch/x.md".to_owned(), None)], 20_000, 40_000);
    assert!(!text.starts_with(SALVAGE_HEADER));
    assert!(artifacts.is_empty());
}

/// `_replay_subagents`: the journal is the single truth — spawn rebuilds the
/// entry (with the rw defaults for old journals), finish marks it completed
/// and re-derives the parsed report, retry rows are IGNORED, and any entry
/// that is neither completed nor async is swept with the fixed interrupted
/// error (`subagents.py:359-421`).
#[test]
fn replay_rebuilds_registry_and_interrupted_children_say_so() {
    let events = rows(json!([
        {"n": 1, "kind": "subagent_spawn", "handle": "sub_1", "task": "audit",
         "session_id": "s1", "model": "child-model", "max_steps": 42,
         "started": 100.0, "mode": "ro", "objective": "audit the tree",
         "deliverable": "a report"},
        {"n": 2, "kind": "subagent_spawn", "handle": "sub_2", "task": "research"},
        {"n": 3, "kind": "subagent_finish", "handle": "sub_1",
         "result": "## Answer\nfound it\n\n## Evidence\nfile:1", "report_path": "scratch/sub_1_report.md",
         "error": null, "requests": 7, "report_ok": true},
        {"n": 4, "kind": "subagent_retry", "handle": "sub_2", "reason": "rate_limit", "attempt": 1},
        {"n": 5, "kind": "subagent_finish", "handle": "ghost", "result": "nope"}
    ]));
    let mut registry = SubagentsRegistry::new();
    registry.replay(&events, "parent-model");

    // sub_1: the full spawn contract is restored and the finish applied.
    let sub_1 = registry.get("sub_1").expect("sub_1 replayed");
    assert!(sub_1.completed);
    assert_eq!(sub_1.task, "audit");
    assert_eq!(sub_1.model, "child-model");
    assert_eq!(sub_1.max_steps, 42);
    assert_eq!(sub_1.mode, "ro");
    assert_eq!(sub_1.objective, "audit the tree");
    assert_eq!(sub_1.deliverable.as_deref(), Some("a report"));
    assert_eq!(
        sub_1.report_path.as_deref(),
        Some("scratch/sub_1_report.md")
    );
    assert_eq!(
        sub_1.result.as_deref(),
        Some("## Answer\nfound it\n\n## Evidence\nfile:1")
    );
    assert!(sub_1.report.is_some());

    // sub_2: never finished → swept with the fixed interrupted error; the
    // retry row did NOT resurrect or retry it, and old-journal defaults
    // applied (model = parent, mode = rw, max_steps = 50, objective = task).
    let sub_2 = registry.get("sub_2").expect("sub_2 replayed");
    assert!(sub_2.completed);
    assert_eq!(
        sub_2.error.as_deref(),
        Some(SubagentEntry::interrupted_error())
    );
    assert_eq!(
        sub_2.error.as_deref(),
        Some("interrupted by runtime restart; inspect child journal before retry")
    );
    assert_eq!(sub_2.model, "parent-model");
    assert_eq!(sub_2.mode, "rw");
    assert_eq!(sub_2.max_steps, 80);
    assert_eq!(sub_2.objective, "research");
    assert_eq!(sub_2.infra_retry, 0);
    // The unknown-handle finish produced no ghost entry.
    assert!(registry.get("ghost").is_none());
    assert_eq!(registry.entries.len(), 2);

    // The S4 overlay: completed entries project exactly, empty registry
    // projects to the empty state (cases.json bytes untouched).
    let overlay = registry.runtime_overlay();
    assert_eq!(overlay.len(), 2);
    assert!(overlay["sub_1"].completed);
    assert_eq!(
        overlay["sub_2"].error.as_deref(),
        Some("interrupted by runtime restart; inspect child journal before retry")
    );
    let empty = SubagentsRegistry::new();
    assert!(empty.runtime_overlay().is_empty());

    // Feeding the renderer: journal events + the overlay annotate the S4
    // records; an empty registry leaves the S4 empty state alone.
    let s4_events = rows(json!([
        {"n": 1, "kind": "subagent_spawn", "handle": "sub_1", "task": "audit"},
        {"n": 3, "kind": "subagent_finish", "handle": "sub_1", "report_path": "scratch/sub_1_report.md"}
    ]));
    let records = scan_subagents(&s4_events, Some(&overlay));
    assert_eq!(records.len(), 1);
    let (block, _) = slate_subagents(&records, 0, SubagentCaps::default());
    assert!(block.is_some());
    let (empty_block, empty_count) = slate_subagents(
        &scan_subagents(&[], Some(&empty.runtime_overlay())),
        0,
        SubagentCaps::default(),
    );
    assert!(empty_block.is_none());
    assert_eq!(empty_count, 0);
}

/// The exactly-one-finish property across every terminal path: watchdog
/// kill, budget kill, error crash, cancel, and the racing body handler all
/// funnel through the ledger, which emits ONE row per handle and refuses
/// duplicates (`subagents.py:665-675`, `:1197-1220`).
#[test]
fn subagent_finish_appears_exactly_once_under_every_terminal_path() {
    let mut journal: Vec<Value> = Vec::new();
    let mut ledger = FinishLedger::new();

    // Path 1: watchdog kill (stall) — one row.
    let mut trace = Trace::default();
    let outcome = run_kill_path(
        &mut journal,
        &mut ledger,
        &mut trace,
        "sub_1",
        "t",
        &stall_error(240.0),
        1,
        50,
        "",
        || true,
        || {},
    );
    assert_eq!(outcome.finish_journaled, FinishJournaled::Emitted);
    assert_eq!(finish_rows(&journal, "sub_1"), 1);

    // Path 2: budget kill — the same contract, one row.
    let mut trace = Trace::default();
    let outcome = run_kill_path(
        &mut journal,
        &mut ledger,
        &mut trace,
        "sub_2",
        "t",
        &budget_deadline_error(30.0),
        2,
        50,
        "",
        || true,
        || {},
    );
    assert_eq!(outcome.finish_journaled, FinishJournaled::Emitted);
    assert_eq!(finish_rows(&journal, "sub_2"), 1);
    // The budget kill's report body says timeout and carries the budget line.
    assert!(outcome
        .body
        .contains("budget timeout: exceeded the timeout_s=30s"));

    // Path 3: error crash — one row.
    assert_eq!(
        ledger.emit(
            &mut journal,
            SubagentFinishRow {
                handle: "sub_3".to_owned(),
                result: None,
                report_path: Some("sub_3_report.md".to_owned()),
                error: Some("boom".to_owned()),
                requests: Some(3),
                report_ok: None,
            },
        ),
        FinishJournaled::Emitted
    );
    assert_eq!(finish_rows(&journal, "sub_3"), 1);

    // Path 4: cancel (body handler) — one row, then the outer path racing
    // gets refused.
    let cancel_row = SubagentFinishRow {
        handle: "sub_4".to_owned(),
        result: None,
        report_path: None,
        error: Some("cancelled".to_owned()),
        requests: Some(0),
        report_ok: None,
    };
    assert_eq!(
        ledger.emit(&mut journal, cancel_row.clone()),
        FinishJournaled::Emitted
    );
    assert_eq!(
        ledger.emit(&mut journal, cancel_row),
        FinishJournaled::DuplicateRefused
    );
    assert_eq!(finish_rows(&journal, "sub_4"), 1);
    assert!(ledger.contains("sub_4"));

    // Every terminal path for the same handle keeps ONE row total.
    let mut trace = Trace::default();
    let raced = run_kill_path(
        &mut journal,
        &mut ledger,
        &mut trace,
        "sub_1",
        "t",
        &stall_error(240.0),
        1,
        50,
        "",
        || true,
        || {},
    );
    assert_eq!(raced.finish_journaled, FinishJournaled::DuplicateRefused);
    assert_eq!(finish_rows(&journal, "sub_1"), 1);
}

/// The typed serde shapes for the three `subagent_*` kinds roundtrip through
/// the native envelope: every optional field defaults when absent and the
/// snake_case keys stay pinned (the `native_journal.rs:3596-3598` kinds).
#[test]
fn subagent_rows_are_typed_and_roundtrip() {
    let spawn = SubagentSpawnRow {
        handle: "sub_1".to_owned(),
        task: "audit".to_owned(),
        session_id: "s1".to_owned(),
        model: "m".to_owned(),
        max_steps: Some(42),
        timeout_s: None,
        max_tokens: None,
        started: Some(1.5),
        mode: Some("ro".to_owned()),
        objective: Some("audit the tree".to_owned()),
        deliverable: None,
        done_when: None,
    };
    let value = spawn_row(&spawn);
    assert_eq!(value["kind"], "subagent_spawn");
    assert_eq!(value["handle"], "sub_1");
    assert_eq!(value["max_steps"], 42);
    assert_eq!(value["mode"], "ro");
    // Absent optionals are omitted from the row (never null-marshalled).
    assert!(value.get("deliverable").is_none());
    let parsed: SubagentSpawnRow =
        serde_json::from_value(value.as_object().expect("object").clone().into())
            .expect("spawn row roundtrips");
    assert_eq!(parsed, spawn);

    let finish = SubagentFinishRow {
        handle: "sub_1".to_owned(),
        result: Some("## Answer\nok".to_owned()),
        report_path: Some("sub_1_report.md".to_owned()),
        error: None,
        requests: Some(4),
        report_ok: Some(true),
    };
    let value = finish_row(finish.clone());
    assert_eq!(value["kind"], "subagent_finish");
    assert_eq!(value["result"], "## Answer\nok");
    assert_eq!(value["report_ok"], true);
    assert!(value.get("error").is_none());
    let parsed: SubagentFinishRow =
        serde_json::from_value(value.as_object().expect("object").clone().into())
            .expect("finish row roundtrips");
    assert_eq!(parsed, finish);

    let retry = SubagentRetryRow {
        handle: "sub_1".to_owned(),
        reason: Some("rate_limit".to_owned()),
        attempt: Some(1),
    };
    let value = json!({
        "kind": "subagent_retry",
        "handle": retry.handle,
        "reason": retry.reason,
        "attempt": retry.attempt,
    });
    assert_eq!(value["kind"], "subagent_retry");
    let parsed: SubagentRetryRow =
        serde_json::from_value(value.as_object().expect("object").clone().into())
            .expect("retry row roundtrips");
    assert_eq!(parsed, retry);

    // Old journals: an absent optional deserializes as None.
    let old: SubagentSpawnRow = serde_json::from_value(
        json!({"handle": "sub_9", "task": "t", "session_id": "s", "model": "m"}),
    )
    .expect("legacy spawn row");
    assert_eq!(old.max_steps, None);
    assert_eq!(old.mode, None);
    assert_eq!(old.timeout_s, None);
    assert_eq!(old.max_tokens, None);

    // The runner's own rows state the resolved caps and the terminal word, so a
    // replayed child is not read as unbounded or unfinished.
    let capped = spawn_row(&SubagentSpawnRow {
        handle: "sub_2".to_owned(),
        task: "audit".to_owned(),
        session_id: "s2".to_owned(),
        model: "m".to_owned(),
        max_steps: Some(12),
        timeout_s: Some(30.0),
        max_tokens: Some(9_000),
        started: None,
        mode: Some("ro".to_owned()),
        objective: None,
        deliverable: None,
        done_when: None,
    });
    assert_eq!(capped["timeout_s"], json!(30.0));
    assert_eq!(capped["max_tokens"], json!(9_000));
    let terminal = finish_row_with_status(
        SubagentFinishRow {
            handle: "sub_2".to_owned(),
            result: None,
            report_path: None,
            error: Some("cancelled".to_owned()),
            requests: None,
            report_ok: Some(false),
        },
        "aborted",
    );
    assert_eq!(terminal["status"], json!("aborted"));
    assert_eq!(terminal["kind"], json!("subagent_finish"));
}

// ===========================================================================
// d2 / post-M8a named REDs — COMPILE-TIME-PINNED stubs.
//
// These compile now (name + shape frozen) and carry `#[ignore = "d2: …"]`
// naming the owning slice, so they appear in the run summary as "ignored"
// (never silently skipped) until that slice lands. d2 needs the child Engine
// over an injectable provider — the HOLD at ORCHESTRATOR-DECISIONS.md:19 —
// and the inherited-review RED additionally needs M8a in tree.
//
// `ro_child_schema_drops_write_tools_and_dispatch_refuses_them_too` is no
// longer a stub: the B4(b2) child runner builds a real child engine over an
// injectable provider, so the test lives in `tests_subagent_exec.rs` where
// that harness is.
// ===========================================================================

/// d2: a readonly parent cannot spawn a read-write child — readonly begets
/// readonly (`subagents.py:570-574`).
#[test]
#[ignore = "d2: ro-parent-rw refusal needs the parent engine's readonly property"]
fn ro_parent_cannot_spawn_rw_child() {}

/// d2: `send` re-queues with the spawn-time objective re-anchor prepended and
/// honours the parent cap (4/turn) (`subagents.py:1415-1547`).
#[test]
#[ignore = "d2: send re-anchor needs the durable steering surface (H4a) wired to the supervisor"]
fn send_requeues_objective_reanchor_and_respects_parent_message_cap() {}

/// d2/M8a: on the no-calls terminal path the child turn inherits the review
/// hook and journals `review` rows (`engine.rs:1880-1931` hook site).
#[test]
#[ignore = "d2+M8a: inherited review hook needs M8a landed in tree (no engine/review.rs at this base)"]
fn child_turns_inherit_the_review_hook_and_journal_review_rows_on_the_no_calls_terminal_path() {}

// ===========================================================================
// `KEPIK_SUBAGENT_STALL_S` — live, bounded, and fail-closed.
//
// The knob was documented but never read: `WatchdogState` always used the
// default. `WatchdogState::from_env` is now the only environment-aware
// constructor, and it refuses anything that is not a finite number of seconds
// inside the published bounds.
// ===========================================================================

/// Serialises the process-wide environment for the stall-window tests.
static STALL_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Sets or clears `KEPIK_SUBAGENT_STALL_S` and restores it on drop.
struct StallEnv(Option<std::ffi::OsString>);

impl StallEnv {
    fn set(value: Option<&str>) -> Self {
        let previous = std::env::var_os(STALL_WINDOW_ENV);
        match value {
            Some(value) => std::env::set_var(STALL_WINDOW_ENV, value),
            None => std::env::remove_var(STALL_WINDOW_ENV),
        }
        Self(previous)
    }
}

impl Drop for StallEnv {
    fn drop(&mut self) {
        match self.0.take() {
            Some(previous) => std::env::set_var(STALL_WINDOW_ENV, previous),
            None => std::env::remove_var(STALL_WINDOW_ENV),
        }
    }
}

fn stall_runtime() -> WatchdogRuntime {
    WatchdogRuntime {
        granted_at: Some(0.0),
        deadline_s: None,
        max_tokens: None,
    }
}

#[test]
fn subagent_stall_env_changes_the_stall_window_and_the_stall_decision() {
    let _lock = STALL_ENV
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = StallEnv::set(Some("30"));

    let mut watch = WatchdogState::from_env(0.0).expect("30 is a valid stall window");
    assert_eq!(watch.window_s, 30.0);

    // The override is the window the decision actually uses: idle at 29 polls,
    // idle at 30 stalls. The default 240 would still be polling at both.
    assert_eq!(
        watch.poll(ProgressEvent::IdleTick { at: 29.0 }, &stall_runtime(), 0),
        WatchdogDecision::Polling
    );
    assert_eq!(
        watch.poll(ProgressEvent::IdleTick { at: 30.0 }, &stall_runtime(), 0),
        WatchdogDecision::Stall { idle_for_s: 30.0 }
    );
}

#[test]
fn subagent_stall_env_defaults_to_240_when_unset() {
    let _lock = STALL_ENV
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = StallEnv::set(None);

    assert_eq!(DEFAULT_STALL_WINDOW_S, 240.0);
    let watch = WatchdogState::from_env(0.0).expect("unset selects the default");
    assert_eq!(watch.window_s, DEFAULT_STALL_WINDOW_S);
}

#[test]
fn malformed_subagent_stall_env_is_refused_not_ignored() {
    let _lock = STALL_ENV
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    for bad in ["", "   ", "soon", "30s", "0", "-1", "nan", "inf", "86401"] {
        let _restore = StallEnv::set(Some(bad));
        let refused = WatchdogState::from_env(0.0)
            .expect_err("a malformed stall window must be refused, never defaulted");
        // The refusal names the knob, so an operator can find it.
        assert!(refused.to_string().contains(STALL_WINDOW_ENV), "{bad:?}");
        assert!(parse_stall_window(Some(bad)).is_err(), "{bad:?}");
    }

    // The bounds themselves are inclusive and an absent value is the default.
    assert_eq!(parse_stall_window(Some("1")), Ok(MIN_STALL_WINDOW_S));
    assert_eq!(parse_stall_window(Some("86400")), Ok(MAX_STALL_WINDOW_S));
    assert_eq!(parse_stall_window(None), Ok(DEFAULT_STALL_WINDOW_S));
}
