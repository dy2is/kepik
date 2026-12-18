//! M7 recovery / resume / resilience invariants (lane `m7-recovery`).
//!
//! Public-API regression tests for the engine's deterministic restart
//! classification, its view-only uncertain receipts, its bounded retry budget
//! and its typed retry classification. Every test is hermetic: tempdir
//! journals, no provider, no credentials, no daemon.
//!
//! These complement the in-module RED tests in `engine/tests_resume.rs` and
//! `engine/recovery.rs`: they pin the same invariants through the crate's
//! public surface, so a refactor that keeps the private behaviour but breaks
//! the public contract is caught too.

use kepik_core::engine::resume::{
    uncertain_receipt_text, ResumeBlock, ResumeConfig, ResumeOutcome, DEFAULT_RESUME_MAX_AGE_S,
    RESUME_MAX_AGE_ENV,
};
use kepik_core::journal::Journal;
use kepik_core::provider::ProviderError;
use kepik_core::recovery::{recover_journal, RecoveryDisposition};
use kepik_core::resilience::{RetryBillingRisk, RetryBudget, RetryClass};
use serde_json::json;
use tempfile::TempDir;

fn fresh(name: &str) -> (TempDir, Journal) {
    let root = tempfile::tempdir().unwrap();
    let journal = Journal::new(root.path(), name).unwrap();
    (root, journal)
}

// ==== deterministic recovery classification ================================

#[test]
fn recovery_classification_is_deterministic_across_repeated_derivation() {
    let (_root, mut journal) = fresh("m7-deterministic");
    for (kind, payload) in [
        ("turn_start", json!({"turn_id": "t"})),
        ("user", json!({"text": "work"})),
        (
            "provider_request",
            json!({"request_id": "r1", "turn_id": "t"}),
        ),
        ("provider_done", json!({"request_id": "r1", "turn_id": "t"})),
        (
            "action",
            json!({"call_id": "done", "tool": "read", "turn_id": "t"}),
        ),
        (
            "tool_result",
            json!({"call_id": "done", "tool": "read", "status": "succeeded", "turn_id": "t"}),
        ),
        (
            "action",
            json!({"call_id": "in-doubt", "tool": "exec", "turn_id": "t"}),
        ),
    ] {
        journal.emit(kind, payload).unwrap();
    }

    let first = recover_journal(&mut journal).unwrap();
    let second = recover_journal(&mut journal).unwrap();
    assert_eq!(first, second, "recovery is a pure function of the journal");
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(&second).unwrap(),
        "the serialized summary is byte-identical on re-derivation"
    );

    // A dangling effect is in doubt; a settled one is completed.
    assert_eq!(first.disposition, RecoveryDisposition::Uncertain);
    assert_eq!(first.completed_call_ids, vec!["done"]);
    assert_eq!(first.pending_call_ids, vec!["in-doubt"]);
    assert!(first.requires_operator_review());
    assert!(!first.can_resume_without_repeating_effects());
}

#[test]
fn open_clean_turn_is_resumable_and_terminal_reasons_are_honest() {
    // Empty journal: Idle, nothing to review.
    let (_root, mut idle) = fresh("m7-idle");
    let idle_summary = recover_journal(&mut idle).unwrap();
    assert_eq!(idle_summary.disposition, RecoveryDisposition::Idle);
    assert!(!idle_summary.requires_operator_review());

    // An open, clean turn (no in-flight fact) is Resumable.
    let (_root, mut open) = fresh("m7-open");
    open.emit("turn_start", json!({"turn_id": "t"})).unwrap();
    open.emit("user", json!({"text": "resume me"})).unwrap();
    let open_summary = recover_journal(&mut open).unwrap();
    assert_eq!(open_summary.disposition, RecoveryDisposition::Resumable);
    assert!(open_summary.can_resume_without_repeating_effects());

    // Terminal turn_end reasons map to their honest dispositions.
    for (reason, expected) in [
        ("done", RecoveryDisposition::Completed),
        ("interrupted", RecoveryDisposition::Interrupted),
        ("cancelled", RecoveryDisposition::Interrupted),
        ("error", RecoveryDisposition::Failed),
        ("budget", RecoveryDisposition::Failed),
    ] {
        let (_root, mut journal) = fresh("m7-terminal");
        journal.emit("turn_start", json!({"turn_id": "t"})).unwrap();
        journal.emit("user", json!({"text": "work"})).unwrap();
        journal.emit("turn_end", json!({"reason": reason})).unwrap();
        assert_eq!(
            recover_journal(&mut journal).unwrap().disposition,
            expected,
            "turn_end reason {reason:?}"
        );
    }
}

#[test]
fn interrupted_finalized_tool_lot_is_non_dispatch_evidence_not_uncertainty() {
    // SYN-06 pin: an interrupted assistant skips its finalized tool lot. That
    // is durable non-dispatch evidence, so the turn is Interrupted and needs no
    // operator review — recovery must NOT mislabel the call as pending.
    let (_root, mut journal) = fresh("m7-interrupted-lot");
    journal.emit("turn_start", json!({"turn_id": "t"})).unwrap();
    journal
        .emit("user", json!({"text": "stop after this"}))
        .unwrap();
    journal
        .emit(
            "assistant",
            json!({
                "interrupted": true,
                "tool_calls": [{"id": "call_2_0", "name": "read", "arguments": {"path": "a.txt"}}]
            }),
        )
        .unwrap();
    journal
        .emit("turn_end", json!({"reason": "interrupted", "turn_id": "t"}))
        .unwrap();

    let summary = recover_journal(&mut journal).unwrap();
    assert_eq!(summary.disposition, RecoveryDisposition::Interrupted);
    assert!(!summary.requires_operator_review());
    assert!(summary.resume_facts.is_empty());
}

// ==== uncertain receipts stay view-only ====================================

#[test]
fn dangling_action_stays_uncertain_with_a_view_only_receipt() {
    let (_root, mut journal) = fresh("m7-dangling");
    journal.emit("turn_start", json!({"turn_id": "t"})).unwrap();
    journal.emit("user", json!({"text": "read a.txt"})).unwrap();
    journal
        .emit(
            "action",
            json!({"call_id": "call_2_0", "name": "read", "arguments": {"path": "a.txt"}, "turn_id": "t"}),
        )
        .unwrap();

    let summary = recover_journal(&mut journal).unwrap();
    assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
    assert_eq!(summary.pending_call_ids, vec!["call_2_0"]);
    assert!(summary.completed_call_ids.is_empty());
    assert!(summary.requires_operator_review());
    assert!(!summary.can_resume_without_repeating_effects());

    // The in-doubt effect is Uncertain and carries NO receipt: the view-only
    // uncertain receipt is synthesized later, never promoted to success.
    let effect = summary
        .in_flight_effects
        .iter()
        .find(|effect| effect.call_id == "call_2_0")
        .expect("dangling action is an in-flight effect");
    assert_eq!(effect.disposition, RecoveryDisposition::Uncertain);
    assert_eq!(effect.result_n, None);
    assert_eq!(effect.receipt_status, None);

    // The reducer records exactly one dangling-effect fact and no fabricated
    // durable result was written.
    assert_eq!(summary.resume_facts.len(), 1);
    assert_eq!(summary.resume_facts[0].kind, "effect_in_flight");
    assert_eq!(summary.resume_facts[0].call_id.as_deref(), Some("call_2_0"));
    let rows = journal.read_all().unwrap();
    assert!(
        !rows.iter().any(|event| event.kind() == Some("tool_result")),
        "no durable tool_result is fabricated for a view-only receipt"
    );
}

#[test]
fn unrecognized_receipt_status_is_never_promoted_to_success() {
    let (_root, mut journal) = fresh("m7-unknown-receipt");
    journal.emit("user", json!({"text": "work"})).unwrap();
    journal
        .emit("action", json!({"call_id": "c", "tool": "exec"}))
        .unwrap();
    journal
        .emit(
            "tool_result",
            json!({"call_id": "c", "status": "future_status"}),
        )
        .unwrap();
    journal.emit("turn_end", json!({"reason": "done"})).unwrap();

    let summary = recover_journal(&mut journal).unwrap();
    assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
    assert!(summary.completed_call_ids.is_empty());
    assert!(summary.requires_operator_review());
}

#[test]
fn uncertain_receipt_text_is_pinned_and_deterministic() {
    let text = uncertain_receipt_text("read", "call_7_1");
    assert_eq!(text, uncertain_receipt_text("read", "call_7_1"));
    assert!(text.contains("uncertain"), "{text}");
    assert!(text.contains("read"), "{text}");
    assert!(text.contains("call_7_1"), "{text}");
    assert!(text.contains("started but not acked"), "{text}");
    assert!(text.contains("do not retry"), "{text}");
}

// ==== retry budget exhaustion =============================================

#[test]
fn retry_budget_is_bounded_and_effect_intent_never_retries() {
    // Default per-turn budget is 3 attempts.
    let fresh_budget = RetryBudget::for_turn();
    assert_eq!(fresh_budget.remaining(), RetryBudget::DEFAULT_MAX_RETRIES);
    assert!(fresh_budget.can_retry(false));

    // A budget of 2 grants retry numbers 0 and 1, then refuses.
    let mut budget = RetryBudget::new(2);
    assert_eq!(budget.claim(), Some(0));
    assert_eq!(budget.claim(), Some(1));
    assert_eq!(budget.claim(), None, "exhaustion is a bounded refusal");
    assert_eq!(budget.remaining(), 0);
    assert_eq!(budget.retries_used(), 2);
    assert!(!budget.can_retry(false));

    // Effect-intent retries are refused even on a fresh budget: a failed
    // effect must never be silently re-run.
    assert!(!RetryBudget::for_turn().can_retry(true));
    let mut effect_budget = RetryBudget::new(5);
    assert!(!effect_budget.can_retry(true));
    // Claiming still counts, so a caller that ignores the guard cannot loop.
    assert!(effect_budget.claim().is_some());
}

// ==== typed, deterministic retry classification ===========================

#[test]
fn retry_classification_is_typed_and_body_text_never_changes_it() {
    let http = |status: u16, body: &str| ProviderError::Http {
        retry_after: None,
        status,
        body: body.into(),
    };

    assert_eq!(http(429, "busy").retry_class(), Some(RetryClass::RateLimit));
    assert_eq!(http(500, "oops").retry_class(), Some(RetryClass::Server));
    assert_eq!(
        http(503, "unavailable").retry_class(),
        Some(RetryClass::Server)
    );
    assert_eq!(http(599, "edge").retry_class(), Some(RetryClass::Server));
    assert_eq!(http(400, "bad request").retry_class(), None);
    assert_eq!(
        ProviderError::Stall {
            phase: "first content",
            seconds: 60,
        }
        .retry_class(),
        Some(RetryClass::Stall)
    );
    assert_eq!(ProviderError::Protocol("bad".into()).retry_class(), None);
    assert_eq!(
        ProviderError::Incomplete("short".into()).retry_class(),
        None
    );
    // A deterministic local misconfiguration is never retried.
    assert_eq!(
        ProviderError::Configuration("endpoint unset".into()).retry_class(),
        None
    );

    // Body substrings can never reclassify a rejection as free transport.
    for body in [
        "connection reset by peer",
        "upstream disconnected",
        "overloaded",
    ] {
        let error = http(400, body);
        assert_eq!(error.retry_class(), None, "body {body:?}");
        assert_ne!(error.retry_class(), Some(RetryClass::Transport));
    }

    // Retry delays are deterministic and capped.
    assert!(RetryClass::Transport.delay(0) < RetryClass::Transport.delay(3));
    assert_eq!(
        RetryClass::RateLimit.delay(9),
        RetryClass::RateLimit.delay(5),
        "backoff saturates at the cap"
    );
}

#[test]
fn retry_billing_risk_is_conservative_and_never_claims_a_free_retry() {
    // Every HTTP response leaves remote billing unknown.
    for status in [400, 429, 500, 503] {
        let risk = ProviderError::Http {
            retry_after: None,
            status,
            body: "not billed; free retry".into(),
        }
        .setup_retry_billing_risk();
        assert_eq!(risk, RetryBillingRisk::Unknown);
        assert!(risk.counts_as_billed());
    }
    // A validated configuration fault proves the request was never sent.
    assert_eq!(
        ProviderError::Configuration("bad".into()).setup_retry_billing_risk(),
        RetryBillingRisk::RequestNotSent
    );
    assert!(!RetryBillingRisk::RequestNotSent.counts_as_billed());
    // After headers arrive, the request may have been billed: stay unknown.
    assert_eq!(
        ProviderError::Stall {
            phase: "next content",
            seconds: 45,
        }
        .stream_retry_billing_risk(),
        RetryBillingRisk::Unknown
    );
}

// ==== resume configuration surface ========================================

#[test]
fn resume_config_defaults_are_pinned() {
    assert_eq!(DEFAULT_RESUME_MAX_AGE_S, 3600.0);
    assert_eq!(RESUME_MAX_AGE_ENV, "KEPIK_RESUME_MAX_AGE_S");

    // The fresh-turn engine disables the boot-resume age gate explicitly.
    assert_eq!(ResumeConfig::disabled().max_age_s, None);
}

#[test]
fn resume_outcome_and_block_surface_is_stable() {
    // The outcomes a caller must handle: resume, refuse (with named reasons),
    // and honest expiry. Lease conflicts are a named refusal.
    let refused = ResumeOutcome::Refused {
        reasons: vec![ResumeBlock::LeaseHeld],
    };
    assert!(matches!(refused, ResumeOutcome::Refused { .. }));
    assert_eq!(ResumeOutcome::Resuming, ResumeOutcome::Resuming);
    let expired = ResumeOutcome::Expired {
        age_s: 7200.0,
        detail: "journal silent for 2.0h".into(),
    };
    match expired {
        ResumeOutcome::Expired { age_s, detail } => {
            assert!((age_s - 7200.0).abs() < 1e-9);
            assert!(detail.contains("journal silent"));
        }
        other => panic!("expected Expired, got {other:?}"),
    }
}
