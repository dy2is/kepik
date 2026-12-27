//! Deterministic receipt-bound completion honesty gate (Block 2 `QB`).
//!
//! Pure, zero-LLM-token evaluation that binds completion claims on mutated
//! turns to engine-owned [`ChangeSet`] and [`CheckReceipt`] evidence:
//! - Read-only / non-mutating turns (`change_set.is_empty()`) return
//!   [`CompletionHonestyOutcome::NotApplicable`] and are never falsely blocked.
//! - Mutated turns with any `uncertain_paths` return
//!   [`CompletionHonestyOutcome::Blocked`] fail-closed, even when a green
//!   receipt exists.
//! - Mutated turns with a fresh, authoritative [`CheckReceipt`] matching the
//!   current `ChangeSet` digest return [`CompletionHonestyOutcome::Verified`].
//! - Mutated turns without fresh authoritative evidence whose final narrative
//!   claims completion or passing tests return
//!   [`CompletionHonestyOutcome::Unverified`] with exact machine reasons and a
//!   deterministically downgraded narrative — at zero extra provider requests.

use crate::journal::JournalEvent;
use crate::memory::evidence::claims_successful_completion;
use crate::quality::change_set::ChangeSet;
use crate::quality::check_receipt::{
    fold_check_receipts, CheckReceipt, CompletionEvidenceVerdict, SessionEvidenceFold,
};
use serde::{Deserialize, Serialize};

/// Deterministic outcome of evaluating completion honesty against durable
/// engine receipts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum CompletionHonestyOutcome {
    /// Read-only / non-mutating turn (or a mutated turn making no unsupported
    /// completion claim when no mutation is uncertain). Never blocks.
    NotApplicable,
    /// Mutated workspace backed by a fresh, authoritative [`CheckReceipt`]
    /// matching the current [`ChangeSet`] digest with zero `uncertain_paths`.
    Verified,
    /// Mutated workspace whose completion/test-pass claim lacks a fresh,
    /// authoritative [`CheckReceipt`]. Carries exact reasons and a
    /// deterministically downgraded narrative (0 extra model calls).
    Unverified {
        reasons: Vec<String>,
        downgraded_narrative: String,
    },
    /// Mutated workspace with in-doubt `uncertain_paths`; fails closed even if
    /// a green [`CheckReceipt`] exists.
    Blocked { reasons: Vec<String> },
}

impl CompletionHonestyOutcome {
    /// Stable lowercase spelling for journal rows and diagnostics.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotApplicable => "not_applicable",
            Self::Verified => "verified",
            Self::Unverified { .. } => "unverified",
            Self::Blocked { .. } => "blocked",
        }
    }
}

/// Complete deterministic decision returned by [`CompletionHonestyGate`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompletionHonestyDecision {
    pub outcome: CompletionHonestyOutcome,
    pub change_set_sha256: String,
    pub claims_completion: bool,
    pub matched_receipt_count: usize,
}

impl CompletionHonestyDecision {
    /// Whether the turn was non-mutating / not subject to completion downgrade.
    pub fn is_not_applicable(&self) -> bool {
        matches!(self.outcome, CompletionHonestyOutcome::NotApplicable)
    }

    /// Whether completion evidence is cleanly verified for the current change set.
    pub fn is_verified(&self) -> bool {
        matches!(self.outcome, CompletionHonestyOutcome::Verified)
    }

    /// Whether the narrative was downgraded as unverified.
    pub fn is_unverified(&self) -> bool {
        matches!(self.outcome, CompletionHonestyOutcome::Unverified { .. })
    }

    /// Whether the turn is blocked due to uncertain workspace mutations.
    pub fn is_blocked(&self) -> bool {
        matches!(self.outcome, CompletionHonestyOutcome::Blocked { .. })
    }

    /// Machine reasons attached to `Unverified` or `Blocked` outcomes.
    pub fn reasons(&self) -> &[String] {
        match &self.outcome {
            CompletionHonestyOutcome::Unverified { reasons, .. }
            | CompletionHonestyOutcome::Blocked { reasons } => reasons,
            CompletionHonestyOutcome::NotApplicable | CompletionHonestyOutcome::Verified => &[],
        }
    }

    /// Override `turn_end` stop reason when the gate downgrades or blocks.
    pub fn stop_reason(&self) -> Option<&'static str> {
        match &self.outcome {
            CompletionHonestyOutcome::Blocked { .. } => Some("blocked"),
            CompletionHonestyOutcome::Unverified { .. } => Some("unverified"),
            CompletionHonestyOutcome::NotApplicable | CompletionHonestyOutcome::Verified => None,
        }
    }

    /// Effective final narrative after deterministic downgrade (if any).
    pub fn effective_narrative<'a>(&'a self, original: &'a str) -> std::borrow::Cow<'a, str> {
        match &self.outcome {
            CompletionHonestyOutcome::Blocked { .. } => {
                format!("[Blocked] File changes remain uncertain.\n\n{original}").into()
            }
            CompletionHonestyOutcome::Unverified {
                downgraded_narrative,
                ..
            } => downgraded_narrative.as_str().into(),
            _ => original.into(),
        }
    }
}

/// Pure, zero-LLM-token receipt-bound completion honesty gate.
pub struct CompletionHonestyGate;

impl CompletionHonestyGate {
    /// Evaluate the open turn before its `turn_end`. Evaluates the current
    /// turn's workspace changes without pulling in closed clean mutations from
    /// earlier turns, while still failing closed if any earlier unresolved
    /// `uncertain_paths` remain on the session.
    pub fn evaluate_turn(
        events: &[JournalEvent],
        final_narrative: &str,
    ) -> CompletionHonestyDecision {
        let start = events
            .iter()
            .rposition(|event| event.kind() == Some("turn_end"))
            .map_or(0, |index| index + 1);
        let turn = &events[start..];
        let mut changes = ChangeSet::from_journal_events(turn);
        if changes.is_empty() {
            return Self::evaluate(&changes, &[], final_narrative);
        }
        if start > 0 {
            let prior = ChangeSet::from_journal_events(&events[..start]);
            if !prior.uncertain_paths.is_empty() {
                changes.uncertain_paths.extend(prior.uncertain_paths);
                changes.protected_touches.extend(prior.protected_touches);
                changes.protected_touches.sort();
                changes.protected_touches.dedup();
            }
        }
        Self::evaluate_fold(&fold_check_receipts(changes, turn), final_narrative)
    }

    /// Deterministically evaluate completion honesty from a [`ChangeSet`],
    /// engine-owned [`CheckReceipt`]s, and the candidate final narrative.
    pub fn evaluate(
        change_set: &ChangeSet,
        receipts: &[CheckReceipt],
        final_narrative: &str,
    ) -> CompletionHonestyDecision {
        let verdict = CompletionEvidenceVerdict::evaluate(change_set, receipts);
        Self::evaluate_with_verdict(change_set, receipts, &verdict, final_narrative)
    }

    /// Deterministically evaluate completion honesty from a folded journal
    /// [`SessionEvidenceFold`] (preserving any `malformed_check_count` reasons).
    pub fn evaluate_fold(
        fold: &SessionEvidenceFold,
        final_narrative: &str,
    ) -> CompletionHonestyDecision {
        Self::evaluate_with_verdict(
            &fold.change_set,
            &fold.check_receipts,
            &fold.completion_verdict,
            final_narrative,
        )
    }

    fn evaluate_with_verdict(
        change_set: &ChangeSet,
        receipts: &[CheckReceipt],
        verdict: &CompletionEvidenceVerdict,
        final_narrative: &str,
    ) -> CompletionHonestyDecision {
        let change_set_sha256 = change_set.digest().to_owned();
        let claims_completion = claims_successful_completion(final_narrative);
        let matched_receipt_count = receipts
            .iter()
            .filter(|receipt| receipt.change_set_sha256 == change_set_sha256)
            .count();

        // Read-only / non-mutating turn: never falsely blocked or downgraded.
        if change_set.is_empty() {
            return CompletionHonestyDecision {
                outcome: CompletionHonestyOutcome::NotApplicable,
                change_set_sha256,
                claims_completion,
                matched_receipt_count,
            };
        }

        let outcome = match verdict {
            CompletionEvidenceVerdict::Blocked { reasons } => CompletionHonestyOutcome::Blocked {
                reasons: reasons.clone(),
            },
            CompletionEvidenceVerdict::Verified => CompletionHonestyOutcome::Verified,
            CompletionEvidenceVerdict::Unverified { reasons } => {
                if is_non_code_export_only(change_set)
                    && reasons
                        .iter()
                        .all(|reason| reason == "missing_check_receipt")
                {
                    CompletionHonestyOutcome::NotApplicable
                } else if claims_completion {
                    CompletionHonestyOutcome::Unverified {
                        reasons: reasons.clone(),
                        downgraded_narrative: downgrade_unverified_narrative(
                            final_narrative,
                            reasons,
                        ),
                    }
                } else {
                    CompletionHonestyOutcome::NotApplicable
                }
            }
        };

        CompletionHonestyDecision {
            outcome,
            change_set_sha256,
            claims_completion,
            matched_receipt_count,
        }
    }
}

fn is_non_code_artifact_path(path: &str) -> bool {
    let Some(file_name) = path.rsplit('/').next().filter(|name| !name.is_empty()) else {
        return false;
    };
    let Some((_, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "csv" | "tsv" | "log" | "rst" | "adoc" | "asciidoc"
    )
}

fn is_non_code_export_only(change_set: &ChangeSet) -> bool {
    !change_set.is_empty()
        && !change_set.has_uncertain()
        && !change_set.has_protected_touches()
        && change_set
            .entries
            .keys()
            .all(|path| is_non_code_artifact_path(path))
}

fn humanize_unverified_reasons(reasons: &[String]) -> String {
    if reasons.is_empty() {
        return "no verification check was run after the latest edits (missing_check_receipt)"
            .to_owned();
    }
    reasons
        .iter()
        .map(|reason| {
            if reason == "missing_check_receipt" {
                "no verification check was run after the latest edits (missing_check_receipt)"
                    .to_owned()
            } else if reason.starts_with("stale_change_set_sha256") {
                format!("the latest check predates subsequent edits ({reason})")
            } else if reason.starts_with("zero_collected_tests:") {
                format!("the test command collected zero tests ({reason})")
            } else if reason.starts_with("non_authoritative_exit_status:") {
                format!(
                    "the command exit status was masked by a shell pipeline or fallback ({reason})"
                )
            } else if reason.starts_with("nonzero_exit_code:") {
                format!("the verification command exited with a failure status ({reason})")
            } else if reason.starts_with("missing_collected_count:") {
                format!("no test count was observed in the command output ({reason})")
            } else if reason.starts_with("malformed_check_receipt:") {
                format!("a recorded check receipt was incomplete ({reason})")
            } else {
                reason.clone()
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn downgrade_unverified_narrative(original: &str, reasons: &[String]) -> String {
    let explanation = humanize_unverified_reasons(reasons);
    let trimmed = original.trim();
    if trimmed.is_empty() {
        format!("[Unverified] Completion could not be verified: {explanation}.")
    } else {
        format!("[Unverified] Could not verify these changes: {explanation}.\n\n{trimmed}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::fold_session_evidence;
    use serde_json::{json, Value};

    fn row(value: Value) -> JournalEvent {
        JournalEvent {
            fields: value.as_object().unwrap().clone(),
        }
    }

    fn write(call: &str) -> [JournalEvent; 2] {
        write_path(call, "src/lib.rs")
    }

    fn write_path(call: &str, path: &str) -> [JournalEvent; 2] {
        [
            row(json!({
                "kind": "action", "call_id": call, "tool": "write",
                "arguments": {"path": path, "content": call}
            })),
            row(json!({
                "kind": "tool_result", "call_id": call, "tool": "write",
                "status": "succeeded", "executed": true
            })),
        ]
    }

    fn check(changes: &ChangeSet) -> JournalEvent {
        row(json!({
            "kind": "quality_check", "check_id": "unit", "command": "cargo test",
            "change_set_sha256": changes.digest(), "exit_code": 0,
            "collected_count": 1, "authoritative_exit_status": true
        }))
    }

    #[test]
    fn read_only_follow_up_inherits_neither_downgrade_nor_verification() {
        for checked in [false, true] {
            let mut events = write("first").to_vec();
            if checked {
                events.push(check(&ChangeSet::from_journal_events(&events)));
            }
            events.push(row(json!({"kind": "turn_end"})));
            events.push(row(json!({"kind": "turn_start"})));
            events.push(row(
                json!({"kind": "action", "call_id": "r", "tool": "read"}),
            ));
            let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
            assert!(decision.is_not_applicable());
            assert_eq!(decision.matched_receipt_count, 0);
            assert_eq!(decision.stop_reason(), None);
            assert_eq!(decision.effective_narrative("Done!"), "Done!");
        }
    }

    #[test]
    fn active_turn_checks_must_cover_cumulative_changes_across_steering() {
        let mut events = write("first").to_vec();
        events.push(row(json!({"kind": "quality_check"})));
        events.push(row(json!({"kind": "turn_end"})));
        events.push(row(json!({"kind": "turn_start"})));
        let turn_start_idx = events.len();
        let next = write("second");
        events.extend(next);
        events.push(row(json!({"kind": "user", "text": "Continue"})));
        let third = write("third");
        let partial = ChangeSet::from_journal_events(&third);
        events.extend(third);
        let turn_cumulative = ChangeSet::from_journal_events(&events[turn_start_idx..]);
        events.push(check(&partial));
        let stale = CompletionHonestyGate::evaluate_turn(&events, "Done!");
        assert!(stale.is_unverified());
        assert_eq!(stale.change_set_sha256, turn_cumulative.digest());
        assert_eq!(stale.matched_receipt_count, 0);

        events.push(check(&turn_cumulative));
        let verified = CompletionHonestyGate::evaluate_turn(&events, "Done!");
        assert!(verified.is_verified());
        assert_eq!(verified.matched_receipt_count, 1);
        assert_eq!(fold_session_evidence(&events).malformed_check_count, 1);
        events.push(row(json!({"kind": "quality_check"})));
        let malformed = CompletionHonestyGate::evaluate_turn(&events, "Done!");
        assert!(malformed.is_unverified());
        assert_eq!(malformed.reasons(), &["malformed_check_receipt:1"]);
    }

    #[test]
    fn closed_prior_turn_unverified_edit_does_not_bleed_into_verified_new_turn() {
        let mut events = write_path("t1_w", "src/old.rs").to_vec();
        events.push(row(json!({"kind": "turn_end"})));
        events.push(row(json!({"kind": "turn_start"})));
        let turn_two = write_path("t2_w", "src/new.rs");
        let turn_two_changes = ChangeSet::from_journal_events(&turn_two);
        events.extend(turn_two);
        events.push(check(&turn_two_changes));

        let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
        assert!(decision.is_verified(), "{decision:?}");
        assert_eq!(decision.change_set_sha256, turn_two_changes.digest());
        assert_eq!(decision.matched_receipt_count, 1);
    }

    #[test]
    fn non_code_export_artifacts_are_exempt_from_missing_check_receipt() {
        for path in [
            "docs/transcript.md",
            "exports/summary.markdown",
            "out/report.csv",
            "logs/session.log",
            "notes/guide.rst",
            "notes/spec.adoc",
        ] {
            let events = write_path("doc1", path).to_vec();
            let decision = CompletionHonestyGate::evaluate_turn(&events, "Done! Exported.");
            assert!(
                decision.is_not_applicable(),
                "expected NotApplicable for {path}, got {decision:?}"
            );
            assert_eq!(decision.stop_reason(), None);
            assert_eq!(
                decision.effective_narrative("Done! Exported."),
                "Done! Exported."
            );
        }

        // Source, build, config, and mixed turns still require a check receipt.
        for path in [
            "Cargo.toml",
            "package.json",
            "src/lib.rs",
            "scripts/check.py",
            "app/index.ts",
            "app/index.js",
            "app/Main.kt",
            "app/App.java",
            "main.go",
            "main.c",
            "main.cpp",
            "run.sh",
            "build.ps1",
            "config.yaml",
            "config.toml",
            "Patch.smali",
            "AndroidManifest.xml",
            "CLAUDE.md",
        ] {
            let events = write_path("code1", path).to_vec();
            let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
            assert!(
                decision.is_unverified(),
                "expected Unverified for {path}, got {decision:?}"
            );
        }
    }

    #[test]
    fn prior_uncertain_mutation_still_blocks_new_writes() {
        let [action, _] = write("unresolved");
        let mut events = vec![action, row(json!({"kind": "turn_end"}))];
        events.extend(write("second"));
        events.push(check(&ChangeSet::from_journal_events(&events)));
        let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
        assert!(decision.is_blocked());
        assert_eq!(decision.reasons(), &["uncertain_mutation:src/lib.rs"]);
    }

    #[test]
    fn code_spans_and_clause_negations_are_not_falsely_downgraded() {
        let events = write("first").to_vec();
        for narrative in [
            "Updated `done` and `verified` flags in src/lib.rs.",
            "The field `verified` was updated, tests have not been run.",
            "Partially implemented, not yet tested.",
            "This change has not been verified yet.",
            "I haven't verified it yet.",
        ] {
            let decision = CompletionHonestyGate::evaluate_turn(&events, narrative);
            assert!(
                decision.is_not_applicable(),
                "expected NotApplicable for {narrative:?}, got {decision:?}"
            );
            assert!(!decision.claims_completion);
            assert_eq!(decision.stop_reason(), None);
            assert_eq!(decision.effective_narrative(narrative), narrative);
        }
    }

    #[test]
    fn fresh_non_test_verification_receipt_verifies_mutated_turn() {
        let mut events = write("first").to_vec();
        let changes = ChangeSet::from_journal_events(&events);
        events.push(row(json!({
            "kind": "quality_check",
            "check_id": "verify-clippy",
            "command": "cargo clippy --all-targets",
            "change_set_sha256": changes.digest(),
            "exit_code": 0,
            "collected_count": 1,
            "authoritative_exit_status": true
        })));
        let decision = CompletionHonestyGate::evaluate_turn(&events, "Done!");
        assert!(decision.is_verified());
        assert_eq!(decision.matched_receipt_count, 1);
        assert_eq!(decision.stop_reason(), None);
        assert_eq!(decision.effective_narrative("Done!"), "Done!");
    }
}
