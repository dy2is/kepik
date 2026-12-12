//! M8 subagent supervisor invariants (lane m8-subagents).
//!
//! The pure supervisor under `src/engine/subagents/` is `pub(crate)` (it is not
//! wired into the public engine yet), so an ordinary integration test cannot
//! reach it. Like `lib.rs` does for the crate, this test compiles the REAL
//! source modules into the test crate through a `#[path]` seam: the tests
//! below exercise the shipped code, never a copy of it.
//!
//! Invariants pinned here (M8 gate, RUST-KERN-PERFECT-GATES §4.9):
//! - permits: capacity 3 writers / 6 readers, idempotent per handle, TOTAL
//!   release (held lease or queued request), FIFO re-grant, deadlines stamped
//!   at acquisition, counters can never drift or underflow;
//! - infra-only retry: provider/network transients retry a bounded number of
//!   times; semantic, tool-effect, approval and budget/stall failures NEVER
//!   retry; the diagnosis is stripped exactly once before it is journaled;
//! - watchdog honesty: a kill never invents a success, the report pointer is
//!   salvaged first, and exactly one finish row exists per handle;
//! - report contract honesty: an error-looking reformat reply is never
//!   canonized as the deliverable;
//! - restart ownership: journal replay rebuilds the registry (old-journal
//!   `ts` fallback included), re-derives reports, sweeps interrupted children
//!   and is deterministic when re-folded.

// Shim so the included `engine/subagents/mod.rs` (which names
// `crate::memory::slate_legacy::SubagentRuntimeEntry`) resolves inside THIS
// test crate; the type itself is the real public kepik-core one.
mod memory {
    pub mod slate_legacy {
        pub use kepik_core::memory::slate_legacy::SubagentRuntimeEntry;
    }
}

#[path = "../src/engine/subagents/mod.rs"]
mod subagents;

use serde_json::{json, Value};

use subagents::permit::{
    PermitDisposition, PermitKind, PermitPools, READER_PERMITS, WRITER_PERMITS,
};
use subagents::report::{evaluate_report, reformat_prompt};
use subagents::retry::{is_infra_error, maybe_autoretry_infra, INFRA_ERROR_MARKERS};
use subagents::salvage::{looks_like_error, salvage_error_result, salvage_text, SALVAGE_HEADER};
use subagents::watchdog::{budget_deadline_error, run_kill_path, stall_error};
use subagents::{FinishJournaled, FinishLedger, SubagentsRegistry, Trace, TraceStep};

fn finish_rows(journal: &[Value], handle: &str) -> usize {
    journal
        .iter()
        .filter(|row| row["kind"] == "subagent_finish" && row["handle"] == handle)
        .count()
}

// ---------------------------------------------------------------------------
// Permits: exhaustion, idempotence, total release.
// ---------------------------------------------------------------------------

/// The two pools have the oracle capacities, a duplicate acquire never
/// double-counts (a double grant would leak a permit for the child's whole
/// lifetime), and a handle is never both held and queued.
#[test]
fn permit_acquire_is_idempotent_and_cannot_leak_capacity() {
    assert_eq!(WRITER_PERMITS, 3);
    assert_eq!(READER_PERMITS, 6);

    let mut pools = PermitPools::new();
    for n in 1..=WRITER_PERMITS {
        assert!(matches!(
            pools.acquire(&format!("w{n}"), PermitKind::Writer, 0.0, Some(100.0)),
            PermitDisposition::Granted(_)
        ));
    }
    assert_eq!(pools.writers_held(), WRITER_PERMITS);
    assert_eq!(pools.held_count(), WRITER_PERMITS);

    // Re-acquiring a HELD handle returns the ORIGINAL lease — the grant time
    // and the stamped deadline are untouched and no counter moves.
    match pools.acquire("w1", PermitKind::Writer, 50.0, Some(100.0)) {
        PermitDisposition::Granted(lease) => {
            assert_eq!(lease.handle, "w1");
            assert_eq!(lease.granted_at, 0.0);
            assert_eq!(lease.deadline_s, Some(100.0));
        }
        other => panic!("a held handle re-acquires its own lease, got {other:?}"),
    }
    assert_eq!(pools.writers_held(), WRITER_PERMITS);
    assert_eq!(pools.held_count(), WRITER_PERMITS);

    // A queued handle re-queued at a later instant keeps its ORIGINAL queue
    // position and time: one entry, FIFO order preserved.
    assert_eq!(
        pools.acquire("w4", PermitKind::Writer, 10.0, Some(100.0)),
        PermitDisposition::Queued { queued_at: 10.0 }
    );
    assert_eq!(
        pools.acquire("w4", PermitKind::Writer, 20.0, Some(100.0)),
        PermitDisposition::Queued { queued_at: 10.0 }
    );
    assert_eq!(pools.queued_len(), 1);
    assert!(!pools.is_held("w4"));

    // Readers are a separate pool: filling it never touches the writers.
    for n in 1..=READER_PERMITS {
        assert!(matches!(
            pools.acquire(&format!("r{n}"), PermitKind::Reader, 0.0, None),
            PermitDisposition::Granted(_)
        ));
    }
    assert!(matches!(
        pools.acquire("r1", PermitKind::Reader, 0.0, None),
        PermitDisposition::Granted(_)
    ));
    assert_eq!(pools.readers_held(), READER_PERMITS);
    assert_eq!(pools.writers_held(), WRITER_PERMITS);
    // The accounting invariant: every held permit is counted exactly once.
    assert_eq!(
        pools.writers_held() + pools.readers_held(),
        pools.held_count()
    );
}

/// `release` is the universal terminal path: it drops a still-queued request
/// (a cancelled-while-queued child must never be granted a slot it will not
/// use), releases a held lease, grants freed slots FIFO at `now`, and is
/// idempotent — a second release is a no-op, never an underflow.
#[test]
fn permit_release_is_total_idempotent_and_fifo() {
    // Queued-only handle: nothing to return, but the request is gone and a
    // later release never resurrects it.
    let mut pools = PermitPools::new();
    for n in 1..=WRITER_PERMITS {
        pools.acquire(&format!("w{n}"), PermitKind::Writer, 0.0, Some(30.0));
    }
    pools.acquire("w4", PermitKind::Writer, 1.0, Some(30.0));
    assert!(pools.queued("w4"));
    assert_eq!(pools.release("w4", 2.0), None);
    assert!(!pools.queued("w4"));
    assert_eq!(pools.queued_len(), 0);
    pools.release("w1", 3.0);
    assert!(!pools.is_held("w4"), "a terminal child never gets a permit");

    // FIFO re-grant with the deadline stamped at ACQUISITION time.
    let mut pools = PermitPools::new();
    for n in 1..=WRITER_PERMITS {
        pools.acquire(&format!("w{n}"), PermitKind::Writer, 0.0, Some(30.0));
    }
    pools.acquire("w4", PermitKind::Writer, 10.0, Some(30.0));
    pools.acquire("w5", PermitKind::Writer, 11.0, Some(30.0));
    let released = pools.release("w2", 100.0).expect("w2 held a lease");
    assert_eq!(released.handle, "w2");
    let lease = pools
        .lease("w4")
        .expect("the first queued writer is granted");
    assert_eq!(lease.granted_at, 100.0, "queue time never eats the budget");
    assert_eq!(lease.deadline_s, Some(130.0));
    assert!(!pools.is_held("w5"), "FIFO: the second waiter stays queued");
    assert_eq!(pools.writers_held(), WRITER_PERMITS);

    // Idempotent: a duplicate (or unknown) release changes nothing.
    assert_eq!(pools.release("w2", 101.0), None);
    assert_eq!(pools.release("nobody", 101.0), None);
    assert_eq!(pools.writers_held(), WRITER_PERMITS);
    assert_eq!(
        pools.writers_held() + pools.readers_held(),
        pools.held_count()
    );

    // Drain: each release promotes the next waiter, ending empty.
    pools.release("w1", 102.0); // grants w5
    assert!(pools.is_held("w5"));
    pools.release("w3", 103.0);
    pools.release("w4", 104.0);
    pools.release("w5", 105.0);
    assert_eq!(pools.held_count(), 0);
    assert_eq!(pools.writers_held(), 0);
    assert_eq!(pools.readers_held(), 0);
    assert_eq!(pools.queued_len(), 0);
}

// ---------------------------------------------------------------------------
// Infra-only retry.
// ---------------------------------------------------------------------------

/// Only provider/network transients retry. Semantic failures, tool-effect
/// failures, approval denials and unknown-tool refusals are the task's own
/// outcome: re-running them would repeat the identical failure and could
/// repeat a side effect.
#[test]
fn retry_never_covers_semantic_tool_effect_or_approval_failures() {
    // Realistic non-infra failure lines (tool runtime / policy vocabulary).
    let semantic = [
        "denied by user",
        "tool 'exec' is not registered",
        "compile error: expected `;`, found `}`",
        "error: missing non-empty string argument 'path'; no effect was executed",
        "approval rejected by the user",
        "file was not changed: permission denied",
        "invalid tool arguments: expected object",
        "the task could not be completed with the information available",
    ];
    for line in semantic {
        assert!(!is_infra_error(line), "must not retry: {line}");
        assert_eq!(
            maybe_autoretry_infra(line, false, 0, 2, "sub_2"),
            None,
            "must not respawn: {line}"
        );
    }

    // Every provider/network marker does retry, exactly like the oracle.
    for marker in INFRA_ERROR_MARKERS {
        assert!(is_infra_error(marker), "marker must retry: {marker}");
        let outcome = maybe_autoretry_infra(marker, false, 0, 1, "sub_2")
            .unwrap_or_else(|| panic!("infra marker retries: {marker}"));
        assert_eq!(outcome.attempt, 1);
        assert_eq!(outcome.new_handle, "sub_2");
    }

    // A budget/stall kill is the parent's decision, not infra, even when its
    // line contains a transient-looking word.
    for line in [stall_error(240.0), budget_deadline_error(120.0)] {
        assert!(!is_infra_error(&line), "diagnosis is never infra: {line}");
        assert_eq!(maybe_autoretry_infra(&line, false, 0, 2, "sub_3"), None);
    }
}

/// The oracle strips the diagnosis ONCE and classifies + quotes the same
/// stripped text: whitespace never leaks into the journaled `reason` or the
/// retry note.
#[test]
fn retry_diagnosis_is_stripped_before_it_is_journaled() {
    let padded = "   rate_limit exceeded at the gateway \n\n";
    assert!(is_infra_error(padded));
    let outcome = maybe_autoretry_infra(padded, false, 0, 1, "sub_9").expect("infra error");
    assert_eq!(outcome.reason, "rate_limit exceeded at the gateway");
    assert!(!outcome.reason.starts_with(' '));
    assert!(!outcome.reason.ends_with(' '));
    assert!(outcome
        .note
        .contains("(rate_limit exceeded at the gateway)"));
    // The reason stays capped at 160 chars of the STRIPPED text (the marker
    // stays inside the head-400 classification window).
    let long = format!("   {} rate_limit   ", "z".repeat(300));
    let outcome = maybe_autoretry_infra(&long, false, 0, 1, "sub_9").expect("infra error");
    assert_eq!(outcome.reason.chars().count(), 160);
    assert!(outcome.reason.starts_with('z'));
    assert!(!outcome.reason.ends_with(' '));
    // Budget exhaustion and lineage guards still hold.
    assert_eq!(
        maybe_autoretry_infra(padded, false, 1, 1, "sub_9"),
        None,
        "budget spent"
    );
    assert_eq!(
        maybe_autoretry_infra(padded, true, 0, 2, "sub_9"),
        None,
        "already retried"
    );
}

// ---------------------------------------------------------------------------
// Watchdog kill path honesty.
// ---------------------------------------------------------------------------

/// A watchdog kill never invents a success and never journals twice: the
/// finish row carries the diagnosis (no `result`), the report pointer is the
/// salvaged report, and a racing second kill is refused by the ledger.
#[test]
fn watchdog_kill_is_honest_and_journals_exactly_one_finish() {
    let mut journal: Vec<Value> = Vec::new();
    let mut ledger = FinishLedger::new();

    let mut trace = Trace::default();
    let outcome = run_kill_path(
        &mut journal,
        &mut ledger,
        &mut trace,
        "sub_1",
        "audit the tree",
        &stall_error(240.0),
        5,
        50,
        "### `scratch/findings.md`\n\npartial findings\n",
        || true,
        || {},
    );
    assert_eq!(outcome.finish_journaled, FinishJournaled::Emitted);
    assert_eq!(
        trace.0,
        vec![TraceStep::Salvage, TraceStep::Release, TraceStep::Finish]
    );
    assert_eq!(finish_rows(&journal, "sub_1"), 1);
    let finish = &journal[0];
    assert_eq!(finish["kind"], "subagent_finish");
    assert_eq!(finish["handle"], "sub_1");
    // Honesty: the terminal row is an ERROR row, never a success string.
    assert!(finish.get("result").is_none(), "a kill has no result");
    assert_eq!(finish["error"], "stalled 240s with no progress");
    assert_eq!(finish["report_path"], "sub_1_report.md");
    assert_eq!(finish["requests"], 5);
    assert!(outcome.body.contains("SALVAGED AFTER TIMEOUT"));
    assert!(outcome.body.contains("partial findings"));

    // A racing second kill (the dying body's own handler) is refused; the
    // journal keeps exactly one row and the second trace has no Finish step.
    let mut trace = Trace::default();
    let raced = run_kill_path(
        &mut journal,
        &mut ledger,
        &mut trace,
        "sub_1",
        "audit the tree",
        &stall_error(240.0),
        5,
        50,
        "",
        || false,
        || {},
    );
    assert_eq!(raced.finish_journaled, FinishJournaled::DuplicateRefused);
    assert_eq!(finish_rows(&journal, "sub_1"), 1);
    assert_eq!(trace.0, vec![TraceStep::Salvage, TraceStep::Release]);

    // No artefacts means the report says so — never a fabricated success.
    let mut journal: Vec<Value> = Vec::new();
    let mut ledger = FinishLedger::new();
    let mut trace = Trace::default();
    let outcome = run_kill_path(
        &mut journal,
        &mut ledger,
        &mut trace,
        "sub_2",
        "t",
        &budget_deadline_error(30.0),
        0,
        50,
        "   \n",
        || true,
        || {},
    );
    assert!(outcome
        .body
        .starts_with("# Subagent Report (sub_2) — SALVAGED AFTER TIMEOUT\n"));
    assert!(outcome
        .body
        .contains("(no artefacts produced before the watchdog fired"));
    assert!(outcome
        .body
        .contains("Error: budget timeout: exceeded the timeout_s=30s"));
    // The journaled row is still an ERROR row — no success is invented.
    let finish = journal
        .iter()
        .find(|row| row["handle"] == "sub_2")
        .expect("one finish row");
    assert!(finish.get("result").is_none());
}

// ---------------------------------------------------------------------------
// Report contract honesty.
// ---------------------------------------------------------------------------

/// The one reformat turn is accepted only when it is honest AND well-formed:
/// an error-looking (or empty) second reply is never canonized even when it
/// happens to contain an `## Answer` heading. The oracle guard is
/// `reply2 and not _looks_like_error(reply2)`.
#[test]
fn report_reformat_rejects_error_looking_or_empty_second_reply() {
    // Error-looking reformat reply that contains a valid heading: rejected.
    let mut calls = 0;
    let outcome = evaluate_report(
        "sub_1",
        "freeform work",
        50,
        None,
        "sub_1_report.md",
        &mut |_prompt, _steps| {
            calls += 1;
            "stage=transport failed\n## Answer\npretend success".to_owned()
        },
    );
    assert_eq!(calls, 1, "the single reformat turn still ran");
    assert!(!outcome.reformatted);
    assert!(!outcome.contract_ok);
    assert_eq!(outcome.reply, "freeform work");
    assert!(outcome.parent_view.contains("no structured sections"));

    // Empty reformat reply: rejected.
    let outcome = evaluate_report("sub_2", "freeform", 50, None, "", &mut |_prompt, _steps| {
        String::new()
    });
    assert!(!outcome.reformatted);
    assert!(!outcome.contract_ok);

    // Positive control: an honest, well-formed second reply IS accepted.
    let mut seen_prompt = String::new();
    let outcome = evaluate_report("sub_3", "freeform", 50, None, "", &mut |prompt, steps| {
        seen_prompt = prompt.to_owned();
        assert_eq!(steps, 4);
        "## Answer\nfixed\n\n## Confidence\nhigh".to_owned()
    });
    assert_eq!(seen_prompt, reformat_prompt());
    assert!(outcome.reformatted);
    assert!(outcome.contract_ok);
    assert_eq!(outcome.reply, "## Answer\nfixed\n\n## Confidence\nhigh");
}

// ---------------------------------------------------------------------------
// Salvage: bounded, honest, char-based.
// ---------------------------------------------------------------------------

/// Salvage caps by CHARACTERS (not bytes), the exact-cap boundary is not
/// "truncated", and an error-looking reply is never turned into a success.
#[test]
fn salvage_is_bounded_by_chars_and_never_invents_success() {
    // Exactly at the per-file cap: full text, no truncation marker.
    let (text, artifacts) = salvage_text(
        &[("a.md".to_owned(), Some("0123456789".to_owned()))],
        10,
        40,
    );
    assert!(text.contains("### `a.md`\n\n0123456789\n"));
    assert!(!text.contains("truncated"));
    assert_eq!(artifacts, vec!["a.md".to_owned()]);

    // Multibyte bodies are capped in CHARS: six `é` with a cap of three.
    let (text, _) = salvage_text(&[("b.md".to_owned(), Some("éééééé".to_owned()))], 3, 40);
    assert!(text.contains("### `b.md` (truncated to 3 chars"));
    assert!(text.contains("ééé\n")); // 3 chars, not 4
    assert!(!text.contains("éééé"));

    // No readable/visible artifact -> no salvage header at all.
    let (text, artifacts) = salvage_text(
        &[
            ("missing.md".to_owned(), None),
            ("empty.md".to_owned(), Some("  \n".to_owned())),
        ],
        20_000,
        40_000,
    );
    assert!(!text.starts_with(SALVAGE_HEADER));
    assert!(artifacts.is_empty());

    // Honest work is never salvaged, even when scratch text exists.
    assert_eq!(
        salvage_error_result("## Answer\nall good", "### `x.md`\nwork"),
        None
    );
    // An error reply with nothing salvageable keeps the diagnosis verbatim.
    let outcome = salvage_error_result("error: boom", "  ").expect("error-looking");
    assert!(!outcome.salvaged);
    assert_eq!(outcome.reply, "error: boom");
    assert_eq!(outcome.error, "error: boom");
    // The error detector itself is pinned at the head-160 window.
    assert!(looks_like_error("http status=502 bad gateway"));
    assert!(!looks_like_error("## Answer\nfine"));
}

// ---------------------------------------------------------------------------
// Restart: ownership + report survival, determinism.
// ---------------------------------------------------------------------------

/// Journal replay after a restart: the spawn contract is restored (including
/// the old-journal `ts` fallback for `started`), finished children keep their
/// report pointer and re-derived sections, unfinished children are swept with
/// the fixed interrupted error, and retry/unknown rows never invent entries.
/// Folding the same journal again is deterministic.
#[test]
fn replay_survives_restart_and_keeps_ownership_and_reports() {
    let events: Vec<Value> = vec![
        json!({"n": 1, "kind": "subagent_spawn", "handle": "sub_1", "task": "audit",
               "session_id": "s1", "model": "child-model", "max_steps": 42,
               "started": 100.0, "ts": 999.0, "mode": "ro",
               "objective": "audit the tree", "deliverable": "a report"}),
        // Old-journal shape: no `started`, only `ts` (the replay fallback).
        json!({"n": 2, "kind": "subagent_spawn", "handle": "sub_2", "task": "research",
               "ts": 123.5}),
        json!({"n": 3, "kind": "subagent_finish", "handle": "sub_1",
               "result": "## Answer\n42 parsed\n\n## Evidence\nfile.rs:7",
               "report_path": "scratch/sub_1_report.md", "requests": 7}),
        json!({"n": 4, "kind": "subagent_retry", "handle": "sub_2",
               "reason": "rate_limit", "attempt": 1}),
        json!({"n": 5, "kind": "subagent_finish", "handle": "ghost", "result": "nope"}),
    ];

    let mut registry = SubagentsRegistry::new();
    registry.replay(&events, "parent-model");

    let sub_1 = registry.get("sub_1").expect("sub_1 restored");
    assert!(sub_1.completed);
    assert_eq!(sub_1.started, 100.0, "an explicit `started` wins over `ts`");
    assert_eq!(sub_1.model, "child-model");
    assert_eq!(sub_1.mode, "ro");
    assert_eq!(
        sub_1.report_path.as_deref(),
        Some("scratch/sub_1_report.md")
    );
    assert_eq!(
        sub_1.report.as_deref(),
        Some(
            [
                ("answer".to_owned(), "42 parsed".to_owned()),
                ("evidence".to_owned(), "file.rs:7".to_owned())
            ]
            .as_slice()
        ),
        "the parsed report is re-derived from the journaled result"
    );

    let sub_2 = registry.get("sub_2").expect("sub_2 restored");
    assert!(sub_2.completed);
    assert_eq!(sub_2.started, 123.5, "old journals fall back to `ts`");
    assert_eq!(sub_2.model, "parent-model");
    assert_eq!(
        sub_2.error.as_deref(),
        Some("interrupted by runtime restart; inspect child journal before retry"),
        "an unfinished child says it was interrupted — ownership survives"
    );
    assert!(
        registry.get("ghost").is_none(),
        "unknown finish invents nothing"
    );
    assert_eq!(registry.entries.len(), 2, "retry rows never create entries");
    assert_eq!(registry.live_children(), 0);

    // The S4 overlay carries the same ownership facts after restart.
    let overlay = registry.runtime_overlay();
    assert!(overlay["sub_1"].completed);
    assert_eq!(
        overlay["sub_1"].report_path.as_deref(),
        Some("scratch/sub_1_report.md")
    );
    assert_eq!(
        overlay["sub_2"].error.as_deref(),
        Some("interrupted by runtime restart; inspect child journal before retry")
    );

    // Determinism: a second fresh fold of the same journal is identical.
    let mut again = SubagentsRegistry::new();
    again.replay(&events, "parent-model");
    assert_eq!(again.entries, registry.entries);
}
