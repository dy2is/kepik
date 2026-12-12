//! The tier lattice and the single tier table.
//!
//! `TIER_SPECS` is the only tier table: caps, review depth, and obligation
//! sets live here and nowhere else. The envelope tier is monotone after the
//! first effect; `ProcessLevel` is the level actually used and, in Phase 1-2,
//! is always the envelope (the `TrivialChange` witness is Phase 3).

use crate::quality::verdict::Obligation;
use serde::{Deserialize, Serialize};

/// The task tier. A total order: escalation is `max`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Tier {
    T0 = 0,
    T1 = 1,
    T2 = 2,
    T3 = 3,
    T4 = 4,
}

impl Tier {
    /// Every tier in ascending order.
    pub const ALL: [Tier; 5] = [Tier::T0, Tier::T1, Tier::T2, Tier::T3, Tier::T4];

    /// Stable journal spelling (`t0`..`t4`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::T0 => "t0",
            Self::T1 => "t1",
            Self::T2 => "t2",
            Self::T3 => "t3",
            Self::T4 => "t4",
        }
    }

    /// Parse the stable journal spelling. Unknown input is `None` (fail closed
    /// at the caller, never silently T0).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "t0" => Some(Self::T0),
            "t1" => Some(Self::T1),
            "t2" => Some(Self::T2),
            "t3" => Some(Self::T3),
            "t4" => Some(Self::T4),
            _ => None,
        }
    }

    /// Index into [`TIER_SPECS`].
    pub fn index(self) -> usize {
        self as usize
    }
}

/// The level of process actually used. Phase 1-2 value is always the envelope
/// tier; the `TrivialChange` de-escalation is Phase 3.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProcessLevel(Tier);

impl ProcessLevel {
    /// The envelope's process level.
    pub fn new(tier: Tier) -> Self {
        Self(tier)
    }

    /// The tier this process level names.
    pub fn tier(self) -> Tier {
        self.0
    }
}

/// LLM review depth. Phase 1 records the planned depth but runs no LLM review
/// (`review_depth:"none"`, `review_deferred:true` on a Phase 1 verdict); the
/// Phase 2/3 review seam owns the depth and deferral semantics.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDepth {
    None,
    OneReviewer,
    ThreeLenses,
    SealedFleet,
}

/// One tier's caps and obligations.
#[derive(Clone, Copy, Debug)]
pub struct TierSpec {
    pub tier: Tier,
    pub obligations: &'static [Obligation],
    pub review: ReviewDepth,
    /// Per-attempt failed-check rounds; enforced by the gate's `BudgetGuard`.
    pub max_check_rounds: u8,
    pub max_deterministic_checks: u16,
    pub max_check_wall_ms: u64,
    /// Reserved for the Phase 3 review ledger. No Phase 2 enforcement point
    /// reads it and the operator policy cannot raise it.
    pub max_review_calls: u8,
    pub max_attempts: u8,
    /// Reserved for the Phase 3 review ledger, like `max_review_calls`.
    pub max_quality_tokens: u64,
    pub human: bool,
}

const T0_OBLIGATIONS: &[Obligation] = &[];
const T1_OBLIGATIONS: &[Obligation] = &[
    Obligation::Fmt,
    Obligation::TouchedCheck,
    Obligation::FocusedTests,
];
// T2's "layer declaration when a new symbol exists" is expressed by
// ESCALATION, not an unconditional table row: a detected new module/public
// symbol is T3 (or Unverified{TierUnsupported}), and the Phase 0.5 workflow
// gate remains the declaration authority. A static T2 row would make a normal
// T2 change unpassable because no T2 producer emits a declaration receipt.
const T2_OBLIGATIONS: &[Obligation] = &[
    Obligation::Fmt,
    Obligation::TouchedCheck,
    Obligation::FocusedTests,
    Obligation::ClippyTouchedCrates,
    Obligation::ContractTests,
];
const T3_OBLIGATIONS: &[Obligation] = &[
    Obligation::Fmt,
    Obligation::TouchedCheck,
    Obligation::FocusedTests,
    Obligation::ClippyTouchedCrates,
    Obligation::ContractTests,
    Obligation::LayerDeclaration,
    Obligation::TouchedCrateTests,
    Obligation::ReverseDependents,
    Obligation::LiveSeam,
    Obligation::TestIntegrity,
    Obligation::Attribution,
    Obligation::BuildManifestReview,
];
const T4_OBLIGATIONS: &[Obligation] = &[
    Obligation::Fmt,
    Obligation::TouchedCheck,
    Obligation::FocusedTests,
    Obligation::ClippyTouchedCrates,
    Obligation::ContractTests,
    Obligation::LayerDeclaration,
    Obligation::TouchedCrateTests,
    Obligation::ReverseDependents,
    Obligation::LiveSeam,
    Obligation::TestIntegrity,
    Obligation::Attribution,
    Obligation::BuildManifestReview,
    Obligation::HumanApproval,
];

/// The only tier table. Caps are upper bounds; a cap may never be lowered.
pub const TIER_SPECS: [TierSpec; 5] = [
    TierSpec {
        tier: Tier::T0,
        obligations: T0_OBLIGATIONS,
        review: ReviewDepth::None,
        max_check_rounds: 0,
        max_deterministic_checks: 0,
        max_check_wall_ms: 0,
        max_review_calls: 0,
        max_attempts: 0,
        max_quality_tokens: 0,
        human: false,
    },
    TierSpec {
        tier: Tier::T1,
        obligations: T1_OBLIGATIONS,
        review: ReviewDepth::None,
        max_check_rounds: 1,
        max_deterministic_checks: 4,
        max_check_wall_ms: 120_000,
        max_review_calls: 0,
        max_attempts: 0,
        max_quality_tokens: 0,
        human: false,
    },
    TierSpec {
        tier: Tier::T2,
        obligations: T2_OBLIGATIONS,
        review: ReviewDepth::OneReviewer,
        max_check_rounds: 1,
        max_deterministic_checks: 8,
        max_check_wall_ms: 300_000,
        max_review_calls: 1,
        max_attempts: 1,
        max_quality_tokens: 12_000,
        human: false,
    },
    TierSpec {
        tier: Tier::T3,
        obligations: T3_OBLIGATIONS,
        review: ReviewDepth::ThreeLenses,
        max_check_rounds: 2,
        max_deterministic_checks: 16,
        max_check_wall_ms: 900_000,
        max_review_calls: 4,
        max_attempts: 2,
        max_quality_tokens: 36_000,
        human: false,
    },
    TierSpec {
        tier: Tier::T4,
        obligations: T4_OBLIGATIONS,
        review: ReviewDepth::SealedFleet,
        max_check_rounds: 2,
        max_deterministic_checks: 24,
        max_check_wall_ms: 1_800_000,
        max_review_calls: 8,
        max_attempts: 2,
        max_quality_tokens: 120_000,
        human: true,
    },
];

impl TierSpec {
    /// The one spec for a tier.
    pub fn for_tier(tier: Tier) -> &'static TierSpec {
        &TIER_SPECS[tier.index()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_order_is_total() {
        let mut sorted = vec![Tier::T4, Tier::T0, Tier::T3, Tier::T1, Tier::T2];
        sorted.sort();
        assert_eq!(sorted, Tier::ALL.to_vec());
        for tier in Tier::ALL {
            assert_eq!(Tier::parse(tier.as_str()), Some(tier));
            assert_eq!(TierSpec::for_tier(tier).tier, tier);
        }
        assert_eq!(Tier::parse("t5"), None);
        assert_eq!(Tier::parse(""), None);
    }

    #[test]
    fn tier_specs_are_monotone() {
        for pair in TIER_SPECS.windows(2) {
            let lower = &pair[0];
            let higher = &pair[1];
            assert!(lower.tier < higher.tier);
            assert!(lower.max_quality_tokens <= higher.max_quality_tokens);
            assert!(lower.max_review_calls <= higher.max_review_calls);
            assert!(lower.max_attempts <= higher.max_attempts);
            assert!(lower.max_check_rounds <= higher.max_check_rounds);
            assert!(lower.max_deterministic_checks <= higher.max_deterministic_checks);
            assert!(lower.max_check_wall_ms <= higher.max_check_wall_ms);
            assert!(
                lower.obligations.len() <= higher.obligations.len(),
                "obligations only grow with the tier"
            );
            assert!(!lower.human || higher.human, "human approval is monotone");
        }
        assert!(TIER_SPECS[4].human);
        assert_eq!(TIER_SPECS[0].max_quality_tokens, 0);
        assert_eq!(TIER_SPECS[2].max_quality_tokens, 12_000);
        assert_eq!(TIER_SPECS[4].max_check_wall_ms, 1_800_000);
    }
}
