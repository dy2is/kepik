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

use crate::memory::evidence::claims_successful_completion;
use crate::quality::change_set::ChangeSet;
use crate::quality::check_receipt::{CheckReceipt, CompletionEvidenceVerdict, SessionEvidenceFold};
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
    pub fn effective_narrative<'a>(&'a self, original: &'a str) -> &'a str {
        match &self.outcome {
            CompletionHonestyOutcome::Unverified {
                downgraded_narrative,
                ..
            } => downgraded_narrative.as_str(),
            _ => original,
        }
    }
}

/// Pure, zero-LLM-token receipt-bound completion honesty gate.
pub struct CompletionHonestyGate;

impl CompletionHonestyGate {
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
                if claims_completion {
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

fn downgrade_unverified_narrative(original: &str, reasons: &[String]) -> String {
    let reason_summary = if reasons.is_empty() {
        "missing_check_receipt".to_owned()
    } else {
        reasons.join(", ")
    };
    let trimmed = original.trim();
    if trimmed.is_empty() {
        format!(
            "[Unverified] Completion cannot be verified without a fresh authoritative check receipt ({reason_summary})."
        )
    } else {
        format!(
            "[Unverified] Completion claim downgraded — no fresh authoritative check receipt for current ChangeSet ({reason_summary}).\n\nOriginal response:\n{trimmed}"
        )
    }
}
