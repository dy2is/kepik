//! Deterministic quality policy (Phase 1 core).
//!
//! The module is pure: classification, tier caps, and verdict validation do
//! no I/O, read no environment, and call no model. The engine's quality gate
//! is the only future writer of quality journal rows; the CLI report is a
//! read-only journal fold; no model-facing tool exists.
//!
//! # Temporary dead-code allowance
//!
//! This is a direct port of the external Phase 1-2 substrate. The read-only
//! CLI report consumes the classifier and verdict-row reader; the remaining
//! constructors and validators are the done-guard API whose consumer is the
//! engine gate. The gate is the next slice, so those items are compiled and
//! tested but not yet called from production. The allowance is removed when
//! the gate lands; it is registered with that removal condition in
//! `docs/research/slop/mechanism-register.json`.
#![allow(dead_code)]

pub mod change_set;
pub mod check_receipt;
pub mod check_runner;
pub mod classify;
pub mod completion_gate;
pub mod craft;
pub mod prompt;
pub mod row;
pub mod schema;
pub mod tier;
pub mod verdict;

pub use change_set::{
    canonicalize_relative_path, is_protected_oracle_path, ChangeEntry, ChangeSet, MutationKind,
    MutationReceipt, MutationReceiptOutcome, ProtectedPathPolicy,
};
pub use check_receipt::{
    fold_session_evidence, CheckReceipt, CheckReceiptError, CompletionEvidenceVerdict,
    SessionEvidenceFold,
};
pub use check_runner::{CheckRunResult, CheckRunner};
pub use classify::{
    classify_diff, classify_task, intent_from_prompt, irreversible_effect, ClassifierInputs,
    IntentFacts, PostureFacts, TierDecision, WorkspaceFacts,
};
pub use completion_gate::{
    CompletionHonestyDecision, CompletionHonestyGate, CompletionHonestyOutcome,
};
pub use craft::{evaluate_craft_for_paths, CraftConfig, CraftFinding, CraftReport, CraftSeverity};
pub use row::{PlanRow, RowDecision, RowError, RowInvalid, VerdictKind, VerdictRow};
pub use schema::is_quality_kind;
pub use tier::{ProcessLevel, ReviewDepth, Tier, TierSpec, TIER_SPECS};
pub use verdict::{
    verdict_hash, BlockReason, FindingRef, NotRequiredReason, Obligation, ObligationState,
    QualityVerdict, ReceiptKind, ReceiptRef, RiskAcceptance, Severity, UnverifiedReason,
    VerdictEvidence, EMPTY_CHANGE_SET_HASH,
};

use serde::{Deserialize, Serialize};

/// The quality policy/schema version. A verdict binds to it; a mismatch is
/// `Unverified{PolicyVersionMismatch}`.
pub const QUALITY_POLICY_VERSION: u32 = 1;

/// The deterministic classifier version. Any rule change bumps it.
pub const CLASSIFIER_VERSION: u32 = 1;

/// Product posture. `Off` is the permanent kill switch and the default; when
/// off no quality code path runs and no quality row is written.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityMode {
    Off,
    Auto,
    Quick,
    Thorough,
}

impl QualityMode {
    /// Stable journal/CLI spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::Quick => "quick",
            Self::Thorough => "thorough",
        }
    }

    /// Parse the stable journal/CLI spelling.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "auto" => Some(Self::Auto),
            "quick" => Some(Self::Quick),
            "thorough" => Some(Self::Thorough),
            _ => None,
        }
    }

    /// Whether the mode runs quality machinery.
    pub fn is_on(self) -> bool {
        self != Self::Off
    }
}

impl std::fmt::Display for QualityMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_mode_spellings_round_trip() {
        for (mode, text) in [
            (QualityMode::Off, "off"),
            (QualityMode::Auto, "auto"),
            (QualityMode::Quick, "quick"),
            (QualityMode::Thorough, "thorough"),
        ] {
            assert_eq!(mode.as_str(), text);
            assert_eq!(mode.to_string(), text);
            assert_eq!(QualityMode::parse(text), Some(mode));
            assert_eq!(QualityMode::parse(&text.to_uppercase()), None);
            assert_eq!(
                serde_json::from_value::<QualityMode>(serde_json::json!(text)).unwrap(),
                mode
            );
        }
        assert!(!QualityMode::Off.is_on());
        assert!(QualityMode::Auto.is_on());
    }
}
