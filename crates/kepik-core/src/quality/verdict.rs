//! Typed verdicts and the evidence they require.
//!
//! A `Pass` is only constructible inside this crate and only when every
//! required obligation is `Satisfied` by a receipt. The evidence fields are
//! private so a caller cannot assemble a pass record by struct literal; the
//! public surface exposes read-only accessors and the validating constructors.
//! `RiskAcceptance` has private fields and no Phase 1-2 minting path, so
//! `PassWithRiskAcceptance` is a forward-compatible schema variant that this
//! lane can never produce.

use crate::quality::schema::QUALITY_VERDICT_SCHEMA;
use crate::quality::tier::{ProcessLevel, ReviewDepth, Tier};
use crate::quality::{CLASSIFIER_VERSION, QUALITY_POLICY_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// SHA-256 of the empty change set. Phase 1 has no change-set producer; a
/// verdict binds to this constant, so a later real change set (Phase 2)
/// cannot accidentally satisfy the Phase 1 done guard.
pub const EMPTY_CHANGE_SET_HASH: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Why a turn needs no quality process. `NotRequired` is T0 only.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotRequiredReason {
    NoMutationIntent,
}

impl NotRequiredReason {
    /// Stable journal spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoMutationIntent => "no_mutation_intent",
        }
    }
}

/// One deterministic obligation a tier requires.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Obligation {
    Fmt,
    TouchedCheck,
    FocusedTests,
    ClippyTouchedCrates,
    ContractTests,
    TouchedCrateTests,
    ReverseDependents,
    LiveSeam,
    TestIntegrity,
    Attribution,
    ChangeRequired,
    LayerDeclaration,
    BuildManifestReview,
    HumanApproval,
}

/// What kind of engine receipt satisfies an obligation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptKind {
    Check,
    Mutation,
    Probe,
    HumanApproval,
    ChangeSet,
}

/// A citation to one engine-owned receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReceiptRef {
    pub kind: ReceiptKind,
    pub id: String,
    pub sha256: String,
}

/// Whether an obligation is satisfied, absent, or unsupported in this phase.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObligationState {
    Satisfied(ReceiptRef),
    Missing,
    Unsupported,
}

/// The durable facts behind one verdict. Fields are private; constructors
/// validate, and read-only accessors expose the record.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VerdictEvidence {
    tier: Tier,
    planned_tier: Tier,
    process_level: ProcessLevel,
    change_set_hash: String,
    obligations: Vec<(Obligation, ObligationState)>,
    receipts: Vec<ReceiptRef>,
    reasons: Vec<&'static str>,
    review_depth: ReviewDepth,
    review_deferred: bool,
}

impl VerdictEvidence {
    /// Assemble evidence. Validation happens in the verdict constructor, not
    /// here: evidence may legitimately describe a non-pass verdict.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        tier: Tier,
        planned_tier: Tier,
        process_level: ProcessLevel,
        change_set_hash: impl Into<String>,
        obligations: Vec<(Obligation, ObligationState)>,
        receipts: Vec<ReceiptRef>,
        reasons: Vec<&'static str>,
        review_depth: ReviewDepth,
        review_deferred: bool,
    ) -> Self {
        Self {
            tier,
            planned_tier,
            process_level,
            change_set_hash: change_set_hash.into(),
            obligations,
            receipts,
            reasons,
            review_depth,
            review_deferred,
        }
    }

    pub fn tier(&self) -> Tier {
        self.tier
    }

    pub fn planned_tier(&self) -> Tier {
        self.planned_tier
    }

    pub fn process_level(&self) -> ProcessLevel {
        self.process_level
    }

    pub fn change_set_hash(&self) -> &str {
        &self.change_set_hash
    }

    pub fn obligations(&self) -> &[(Obligation, ObligationState)] {
        &self.obligations
    }

    pub fn receipts(&self) -> &[ReceiptRef] {
        &self.receipts
    }

    pub fn reasons(&self) -> &[&'static str] {
        &self.reasons
    }

    pub fn review_depth(&self) -> ReviewDepth {
        self.review_depth
    }

    /// Phase 1 always defers review (`true`). The semantics of a non-deferred
    /// depth and the reviewer evidence it requires land with the Phase 2/3
    /// review seam; Phase 1 has no producer for either.
    pub fn review_deferred(&self) -> bool {
        self.review_deferred
    }

    /// A pass delegates to the one shared evidence contract.
    fn validate_pass(&self) -> Result<(), VerdictError> {
        validate_pass_parts(
            self.tier,
            self.planned_tier,
            self.process_level,
            &self.obligations,
            &self.receipts,
        )
    }
}

/// The ONE pass-evidence contract, shared by the in-memory constructor and the
/// durable row evaluator (`quality/row.rs`). It requires:
///
/// - a non-T3/T4 tier (T3/T4 never pass in Phase 1-2);
/// - `planned_tier == tier` and, in Phase 1, `process_level == tier`;
/// - exactly the full `TIER_SPECS[tier]` obligation set (no missing, unknown,
///   or duplicate obligation), every one `Satisfied`;
/// - every `Satisfied` receipt present in `receipts` with the same
///   (kind, id, sha256), every receipt referenced, and `receipts` non-empty.
///
/// Phase 1 receipt validity is structural/reference validity only; Phase 2
/// adds journal-bound provenance and zero unattributed mutations.
pub(crate) fn validate_pass_parts(
    tier: Tier,
    planned_tier: Tier,
    process_level: ProcessLevel,
    obligations: &[(Obligation, ObligationState)],
    receipts: &[ReceiptRef],
) -> Result<(), VerdictError> {
    use crate::quality::tier::TierSpec;

    if tier == Tier::T3 || tier == Tier::T4 {
        return Err(VerdictError::TierCannotPass);
    }
    if planned_tier != tier {
        return Err(VerdictError::PlannedTierMismatch);
    }
    if process_level.tier() != tier {
        return Err(VerdictError::ProcessLevelMismatch);
    }
    let spec = TierSpec::for_tier(tier);
    if obligations.len() != spec.obligations.len() {
        return Err(VerdictError::ObligationSetMismatch);
    }
    let mut seen: Vec<Obligation> = Vec::with_capacity(obligations.len());
    for (obligation, state) in obligations {
        if seen.contains(obligation) {
            return Err(VerdictError::DuplicateObligation);
        }
        if !spec.obligations.contains(obligation) {
            return Err(VerdictError::UnknownObligation);
        }
        seen.push(*obligation);
        if !matches!(state, ObligationState::Satisfied(_)) {
            return Err(VerdictError::UnsatisfiedObligation);
        }
    }
    for expected in spec.obligations {
        if !seen.contains(expected) {
            return Err(VerdictError::ObligationSetMismatch);
        }
    }
    if receipts.is_empty() {
        return Err(VerdictError::PassWithoutReceipt);
    }
    let satisfied: Vec<&ReceiptRef> = obligations
        .iter()
        .filter_map(|(_, state)| match state {
            ObligationState::Satisfied(receipt) => Some(receipt),
            ObligationState::Missing | ObligationState::Unsupported => None,
        })
        .collect();
    for receipt in &satisfied {
        if !receipts.contains(receipt) {
            return Err(VerdictError::ReceiptNotIncluded);
        }
    }
    for receipt in receipts {
        if !satisfied.contains(&receipt) {
            return Err(VerdictError::UnreferencedReceipt);
        }
    }
    Ok(())
}

/// A human risk acceptance. Private fields and no constructor: typed validity
/// (who accepted which risk, with what scope) is Phase 4, so Phase 1 has no
/// producer and the gate can never mint `PassWithRiskAcceptance`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RiskAcceptance {
    accepted_by: String,
    reason: String,
    downgraded_from: Tier,
    scope: Vec<Obligation>,
}

/// Severity of a reviewer finding.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Blocking,
}

/// A citation to one reviewer finding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FindingRef {
    pub id: String,
    pub severity: Severity,
}

/// Why the gate stopped a turn without a pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockReason {
    BudgetExhausted,
    ApprovalRefused,
    ApprovalChannelUnavailable,
}

impl BlockReason {
    /// Stable journal spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BudgetExhausted => "budget_exhausted",
            Self::ApprovalRefused => "approval_refused",
            Self::ApprovalChannelUnavailable => "approval_channel_unavailable",
        }
    }
}

/// Why the gate could not verify a turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnverifiedReason {
    NoPlan,
    MissingVerdict,
    TerminalBeforeVerdict,
    ChecksUnavailable,
    ChecksFailed,
    TierUnsupported,
    LayerGateUnavailable,
    SealedGateRequired,
    NoChange,
    NoProgress,
    EvidenceTruncated,
    PolicyVersionMismatch,
    UnstableEvidence,
    ReviewUnavailable,
    /// A durable effect row exists after a T0 plan. Phase 1 fail-closed floor;
    /// the typed attribution is Phase 2 vocabulary.
    UnattributedMutation,
}

impl UnverifiedReason {
    /// Stable journal spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoPlan => "no_plan",
            Self::MissingVerdict => "missing_verdict",
            Self::TerminalBeforeVerdict => "terminal_before_verdict",
            Self::ChecksUnavailable => "checks_unavailable",
            Self::ChecksFailed => "checks_failed",
            Self::TierUnsupported => "tier_unsupported",
            Self::LayerGateUnavailable => "layer_gate_unavailable",
            Self::SealedGateRequired => "sealed_gate_required",
            Self::NoChange => "no_change",
            Self::NoProgress => "no_progress",
            Self::EvidenceTruncated => "evidence_truncated",
            Self::PolicyVersionMismatch => "policy_version_mismatch",
            Self::UnstableEvidence => "unstable_evidence",
            Self::ReviewUnavailable => "review_unavailable",
            Self::UnattributedMutation => "unattributed_mutation",
        }
    }
}

/// The one verdict vocabulary. `done` is allowed only on `NotRequired(T0)`,
/// an evidence-bearing `Pass`, or a non-T4 `PassWithRiskAcceptance`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityVerdict {
    NotRequired {
        tier: Tier,
        reason: NotRequiredReason,
        /// The cumulative change-set hash at the verdict's turn. It is the
        /// same identity the done guard re-folds, so a T0 chat after an
        /// earlier mutation is not rewritten as unstable evidence.
        change_set_hash: String,
    },
    Pass(Box<VerdictEvidence>),
    PassWithRiskAcceptance {
        evidence: Box<VerdictEvidence>,
        acceptance: RiskAcceptance,
    },
    NeedsWork {
        evidence: Box<VerdictEvidence>,
        missing: Vec<Obligation>,
        findings: Vec<FindingRef>,
    },
    Blocked {
        evidence: Box<VerdictEvidence>,
        reason: BlockReason,
    },
    Unverified {
        evidence: Box<VerdictEvidence>,
        reason: UnverifiedReason,
    },
}

/// A constructor rejected an invalid verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VerdictError {
    NotT0,
    /// T3/T4 pass needs checks/review evidence this phase cannot mint.
    TierCannotPass,
    /// The evidence tier must equal the plan's tier.
    PlannedTierMismatch,
    /// Phase 1 process level must track the tier exactly.
    ProcessLevelMismatch,
    /// The obligations are not exactly the tier spec's obligation set.
    ObligationSetMismatch,
    DuplicateObligation,
    UnknownObligation,
    PassWithoutReceipt,
    UnsatisfiedObligation,
    ReceiptNotIncluded,
    UnreferencedReceipt,
    #[allow(dead_code)] // Phase 2 is the first NeedsWork producer.
    EmptyNeedsWork,
}

impl std::fmt::Display for VerdictError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::NotT0 => "NotRequired is T0 only",
            Self::TierCannotPass => "T3/T4 never pass",
            Self::PlannedTierMismatch => "the evidence tier must match the planned tier",
            Self::ProcessLevelMismatch => "the process level must match the verdict tier",
            Self::ObligationSetMismatch => "a pass requires exactly the tier's obligation set",
            Self::DuplicateObligation => "a pass may not repeat an obligation",
            Self::UnknownObligation => "a pass may not claim an obligation outside the tier spec",
            Self::PassWithoutReceipt => "a pass requires at least one receipt",
            Self::UnsatisfiedObligation => "a pass requires every obligation satisfied",
            Self::ReceiptNotIncluded => "a satisfied obligation cites a receipt not included",
            Self::UnreferencedReceipt => "a pass includes a receipt no obligation cites",
            Self::EmptyNeedsWork => "NeedsWork requires a missing obligation or a finding",
        };
        f.write_str(text)
    }
}

impl std::error::Error for VerdictError {}

impl QualityVerdict {
    /// `NotRequired` is T0 only.
    pub(crate) fn not_required(
        tier: Tier,
        reason: NotRequiredReason,
        change_set_hash: impl Into<String>,
    ) -> Result<Self, VerdictError> {
        if tier != Tier::T0 {
            return Err(VerdictError::NotT0);
        }
        Ok(Self::NotRequired {
            tier,
            reason,
            change_set_hash: change_set_hash.into(),
        })
    }

    /// A pass with validating evidence. Phase 2's check runner is the first
    /// producer; without engine check receipts there is no Pass.
    #[allow(dead_code)]
    pub(crate) fn pass(evidence: VerdictEvidence) -> Result<Self, VerdictError> {
        evidence.validate_pass()?;
        Ok(Self::Pass(Box::new(evidence)))
    }

    /// Forward-compatible schema variant. No Phase 1-2 producer exists; the
    /// constructor is kept for the boundary approval flow that will mint
    /// `RiskAcceptance`. T4 is structurally disallowed.
    #[allow(dead_code)]
    pub(crate) fn pass_with_risk_acceptance(
        evidence: VerdictEvidence,
        acceptance: RiskAcceptance,
    ) -> Result<Self, VerdictError> {
        evidence.validate_pass()?;
        Ok(Self::PassWithRiskAcceptance {
            evidence: Box::new(evidence),
            acceptance,
        })
    }

    /// A non-terminal verdict that asks for another attempt. Phase 2 owns the
    /// change-set gate that produces it; Phase 1 has no continuation verdict.
    #[allow(dead_code)]
    pub(crate) fn needs_work(
        evidence: VerdictEvidence,
        missing: Vec<Obligation>,
        findings: Vec<FindingRef>,
    ) -> Result<Self, VerdictError> {
        if missing.is_empty() && findings.is_empty() {
            return Err(VerdictError::EmptyNeedsWork);
        }
        Ok(Self::NeedsWork {
            evidence: Box::new(evidence),
            missing,
            findings,
        })
    }

    /// A typed block. Phase 2 (budget/T4 approval) is the first producer.
    #[allow(dead_code)]
    pub(crate) fn blocked(evidence: VerdictEvidence, reason: BlockReason) -> Self {
        Self::Blocked {
            evidence: Box::new(evidence),
            reason,
        }
    }

    /// A typed inability to verify.
    pub(crate) fn unverified(evidence: VerdictEvidence, reason: UnverifiedReason) -> Self {
        Self::Unverified {
            evidence: Box::new(evidence),
            reason,
        }
    }

    /// Stable journal spelling of the variant.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NotRequired { .. } => "not_required",
            Self::Pass(_) => "pass",
            Self::PassWithRiskAcceptance { .. } => "pass_with_risk_acceptance",
            Self::NeedsWork { .. } => "needs_work",
            Self::Blocked { .. } => "blocked",
            Self::Unverified { .. } => "unverified",
        }
    }

    /// The tier this verdict speaks for.
    pub fn tier(&self) -> Tier {
        match self {
            Self::NotRequired { tier, .. } => *tier,
            Self::Pass(evidence)
            | Self::PassWithRiskAcceptance { evidence, .. }
            | Self::NeedsWork { evidence, .. }
            | Self::Blocked { evidence, .. }
            | Self::Unverified { evidence, .. } => evidence.tier,
        }
    }

    /// Whether this verdict permits `done`. A pass is re-validated; a forged
    /// label is not enough. The durable read side uses the canonical row
    /// evaluator (`quality/row.rs`), which additionally binds the plan tier
    /// and the current change-set hash.
    pub fn allows_done(&self) -> bool {
        match self {
            Self::NotRequired { tier, .. } => *tier == Tier::T0,
            Self::Pass(evidence) => evidence.validate_pass().is_ok(),
            Self::PassWithRiskAcceptance { evidence, .. } => evidence.validate_pass().is_ok(),
            Self::NeedsWork { .. } | Self::Blocked { .. } | Self::Unverified { .. } => false,
        }
    }

    /// Whether this verdict is a typed block.
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked { .. })
    }

    /// The typed reason, when the variant carries one.
    pub fn reason_text(&self) -> Option<&'static str> {
        match self {
            Self::NotRequired { reason, .. } => Some(reason.as_str()),
            Self::Blocked { reason, .. } => Some(reason.as_str()),
            Self::Unverified { reason, .. } => Some(reason.as_str()),
            Self::Pass(_) | Self::PassWithRiskAcceptance { .. } | Self::NeedsWork { .. } => None,
        }
    }

    /// The evidence-bearing fields of the durable row, in the canonical order
    /// the hash binds. The envelope (ids, attempt, policy versions) and the
    /// hash itself are excluded so `quality/row.rs` can recompute the same
    /// value from the journal row.
    fn hash_fields(&self) -> Value {
        let (tier, planned_tier, process_level, change_set_hash, obligations, receipts, reasons) =
            match self {
                Self::NotRequired {
                    tier,
                    reason,
                    change_set_hash,
                } => (
                    *tier,
                    *tier,
                    ProcessLevel::new(*tier),
                    change_set_hash.clone(),
                    Vec::new(),
                    Vec::new(),
                    vec![reason.as_str()],
                ),
                Self::Pass(evidence)
                | Self::PassWithRiskAcceptance { evidence, .. }
                | Self::NeedsWork { evidence, .. }
                | Self::Blocked { evidence, .. }
                | Self::Unverified { evidence, .. } => (
                    evidence.tier,
                    evidence.planned_tier,
                    evidence.process_level,
                    evidence.change_set_hash.clone(),
                    evidence
                        .obligations
                        .iter()
                        .map(|(obligation, state)| {
                            let mut row = json!({ "obligation": obligation });
                            match state {
                                ObligationState::Satisfied(receipt) => {
                                    row["state"] = json!("satisfied");
                                    row["receipt"] = serde_json::to_value(receipt)
                                        .expect("a receipt reference serializes");
                                }
                                ObligationState::Missing => row["state"] = json!("missing"),
                                ObligationState::Unsupported => {
                                    row["state"] = json!("unsupported");
                                }
                            }
                            row
                        })
                        .collect::<Vec<_>>(),
                    evidence.receipts.clone(),
                    evidence.reasons.clone(),
                ),
            };
        let (review_depth, review_deferred) = match self {
            Self::NotRequired { .. } => (ReviewDepth::None, false),
            Self::Pass(evidence)
            | Self::PassWithRiskAcceptance { evidence, .. }
            | Self::NeedsWork { evidence, .. }
            | Self::Blocked { evidence, .. }
            | Self::Unverified { evidence, .. } => {
                (evidence.review_depth, evidence.review_deferred)
            }
        };
        let mut fields = json!({
            "verdict": self.kind(),
            "tier": tier,
            "planned_tier": planned_tier,
            "process_level": process_level,
            "change_set_hash": change_set_hash,
            "obligations": obligations,
            "receipts": receipts,
            "reasons": reasons,
            "review_depth": review_depth,
            "review_deferred": review_deferred,
        });
        match self {
            Self::NeedsWork {
                missing, findings, ..
            } => {
                fields["missing"] =
                    serde_json::to_value(missing).expect("the missing obligation list serializes");
                fields["findings"] =
                    serde_json::to_value(findings).expect("the finding list serializes");
            }
            Self::PassWithRiskAcceptance { acceptance, .. } => {
                fields["acceptance"] =
                    serde_json::to_value(acceptance).expect("the risk acceptance serializes");
            }
            _ => {}
        }
        fields
    }

    /// The complete `quality_verdict` journal row.
    pub(crate) fn journal_fields(
        &self,
        task_id: &str,
        turn_id: &str,
        attempt: u32,
        epoch_id: Option<&str>,
    ) -> Value {
        let mut row = json!({
            "schema": QUALITY_VERDICT_SCHEMA,
            "task_id": task_id,
            "turn_id": turn_id,
            "epoch_id": epoch_id,
            "attempt": attempt,
        });
        if let Some(reason) = self.reason_text() {
            row["reason"] = json!(reason);
        }
        let fields = self.hash_fields();
        for (key, value) in fields.as_object().expect("hash fields are an object") {
            row[key] = value.clone();
        }
        row["verdict_hash"] = json!(verdict_hash(self));
        row["policy_version"] = json!(QUALITY_POLICY_VERSION);
        row["classifier_version"] = json!(CLASSIFIER_VERSION);
        row
    }
}

/// Recompute the canonical hash from a durable row. `quality/row.rs` uses
/// this so a tampered or stale row fails hash verification.
pub(crate) fn verdict_hash_from_row(row: &Value) -> String {
    let mut hashed = serde_json::Map::new();
    for key in [
        "verdict",
        "tier",
        "planned_tier",
        "process_level",
        "change_set_hash",
        "obligations",
        "receipts",
        "reasons",
        "review_depth",
        "review_deferred",
        "acceptance",
    ] {
        if let Some(value) = row.get(key) {
            hashed.insert(key.to_owned(), value.clone());
        }
    }
    sha256_hex(&serde_json::to_vec(&Value::Object(hashed)).expect("hash fields serialize"))
}

/// SHA-256 over the canonical verdict serialization. The row's own
/// `verdict_hash` is not part of the hashed value.
pub fn verdict_hash(verdict: &QualityVerdict) -> String {
    verdict_hash_from_row(&verdict.hash_fields())
}

/// Lowercase hex SHA-256 (the journal's hash convention).
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::tier::TierSpec;

    fn receipt() -> ReceiptRef {
        ReceiptRef {
            kind: ReceiptKind::Check,
            id: "check:fmt".into(),
            sha256: "a".repeat(64),
        }
    }

    fn evidence(tier: Tier) -> VerdictEvidence {
        let obligations = TierSpec::for_tier(tier)
            .obligations
            .iter()
            .map(|obligation| (*obligation, ObligationState::Satisfied(receipt())))
            .collect();
        VerdictEvidence::new(
            tier,
            tier,
            ProcessLevel::new(tier),
            EMPTY_CHANGE_SET_HASH,
            obligations,
            vec![receipt()],
            vec!["deterministic_checks_passed"],
            ReviewDepth::None,
            true,
        )
    }

    #[test]
    fn empty_change_set_hash_is_sha256_of_empty_bytes() {
        assert_eq!(sha256_hex(b""), EMPTY_CHANGE_SET_HASH);
    }

    #[test]
    fn verdict_requires_evidence() {
        // No receipt: the pass constructor rejects it.
        let mut no_receipt = evidence(Tier::T2);
        no_receipt.receipts.clear();
        assert_eq!(
            QualityVerdict::pass(no_receipt),
            Err(VerdictError::PassWithoutReceipt)
        );

        // A missing obligation: rejected even with a receipt.
        let mut missing = evidence(Tier::T2);
        missing.obligations[0].1 = ObligationState::Missing;
        assert_eq!(
            QualityVerdict::pass(missing),
            Err(VerdictError::UnsatisfiedObligation)
        );

        // Fully satisfied evidence passes.
        assert!(QualityVerdict::pass(evidence(Tier::T2)).is_ok());
    }

    #[test]
    fn pass_requires_the_full_tier_obligation_set() {
        let mut empty = evidence(Tier::T2);
        empty.obligations.clear();
        assert_eq!(
            QualityVerdict::pass(empty),
            Err(VerdictError::ObligationSetMismatch)
        );

        // A subset of the spec's obligations is not a pass.
        let mut subset = evidence(Tier::T2);
        subset.obligations.truncate(2);
        assert_eq!(
            QualityVerdict::pass(subset),
            Err(VerdictError::ObligationSetMismatch)
        );

        // Full count but one obligation outside the tier spec.
        let mut unknown = evidence(Tier::T2);
        unknown.obligations[4] = (
            Obligation::LayerDeclaration,
            ObligationState::Satisfied(receipt()),
        );
        assert_eq!(
            QualityVerdict::pass(unknown),
            Err(VerdictError::UnknownObligation)
        );

        // Full count but one obligation repeated.
        let mut duplicate = evidence(Tier::T2);
        duplicate.obligations[4] = duplicate.obligations[0].clone();
        assert_eq!(
            QualityVerdict::pass(duplicate),
            Err(VerdictError::DuplicateObligation)
        );
    }

    #[test]
    fn pass_binds_planned_tier_and_process_level() {
        let mut planned = evidence(Tier::T2);
        planned.planned_tier = Tier::T1;
        assert_eq!(
            QualityVerdict::pass(planned),
            Err(VerdictError::PlannedTierMismatch)
        );

        let mut process = evidence(Tier::T2);
        process.process_level = ProcessLevel::new(Tier::T1);
        assert_eq!(
            QualityVerdict::pass(process),
            Err(VerdictError::ProcessLevelMismatch)
        );
    }

    #[test]
    fn pass_receipts_must_match_satisfied_obligations() {
        let mut dangling = evidence(Tier::T2);
        let mut other = receipt();
        other.id = "check:other".into();
        dangling.obligations[0].1 = ObligationState::Satisfied(other);
        assert_eq!(
            QualityVerdict::pass(dangling),
            Err(VerdictError::ReceiptNotIncluded)
        );

        let mut unreferenced = evidence(Tier::T2);
        let mut extra = receipt();
        extra.id = "check:extra".into();
        unreferenced.receipts.push(extra);
        assert_eq!(
            QualityVerdict::pass(unreferenced),
            Err(VerdictError::UnreferencedReceipt)
        );
    }

    #[test]
    fn t2_spec_does_not_require_layer_declaration() {
        assert!(!TierSpec::for_tier(Tier::T2)
            .obligations
            .contains(&Obligation::LayerDeclaration));
    }

    #[test]
    fn t0_is_not_required() {
        assert!(QualityVerdict::not_required(
            Tier::T0,
            NotRequiredReason::NoMutationIntent,
            EMPTY_CHANGE_SET_HASH
        )
        .is_ok());
        assert_eq!(
            QualityVerdict::not_required(
                Tier::T1,
                NotRequiredReason::NoMutationIntent,
                EMPTY_CHANGE_SET_HASH
            ),
            Err(VerdictError::NotT0)
        );
        let verdict = QualityVerdict::not_required(
            Tier::T0,
            NotRequiredReason::NoMutationIntent,
            EMPTY_CHANGE_SET_HASH,
        )
        .unwrap();
        assert!(verdict.allows_done());
        assert!(!verdict.is_blocked());
        assert_eq!(verdict.reason_text(), Some("no_mutation_intent"));
    }

    #[test]
    fn t3_is_not_passable() {
        assert_eq!(
            QualityVerdict::pass(evidence(Tier::T3)),
            Err(VerdictError::TierCannotPass)
        );
    }

    #[test]
    fn t4_is_not_passable() {
        assert_eq!(
            QualityVerdict::pass(evidence(Tier::T4)),
            Err(VerdictError::TierCannotPass)
        );
    }

    #[test]
    fn t2_deterministic_pass_with_review_deferred() {
        let verdict = QualityVerdict::pass(evidence(Tier::T2)).unwrap();
        assert!(verdict.allows_done());
        let QualityVerdict::Pass(evidence) = &verdict else {
            panic!("expected a pass");
        };
        assert_eq!(evidence.review_depth(), ReviewDepth::None);
        assert!(evidence.review_deferred());
        assert_eq!(evidence.planned_tier(), Tier::T2);
        assert_eq!(verdict.kind(), "pass");
        assert_eq!(verdict.reason_text(), None);
    }

    #[test]
    fn mutation_intent_empty_change_is_needs_work() {
        assert_eq!(
            QualityVerdict::needs_work(evidence(Tier::T2), Vec::new(), Vec::new()),
            Err(VerdictError::EmptyNeedsWork)
        );
        let verdict = QualityVerdict::needs_work(
            evidence(Tier::T2),
            vec![Obligation::ChangeRequired],
            Vec::new(),
        )
        .unwrap();
        assert!(!verdict.allows_done());
        assert_eq!(verdict.kind(), "needs_work");
    }

    #[test]
    fn no_phase_1_2_risk_acceptance_producer() {
        // This lane has no risk-acceptance producer at any tier.
        for tier in Tier::ALL {
            let verdict =
                QualityVerdict::unverified(evidence(tier), UnverifiedReason::ChecksUnavailable);
            assert!(!verdict.allows_done());
            assert_ne!(verdict.kind(), "pass_with_risk_acceptance");
        }
    }

    #[test]
    fn verdict_hash_is_deterministic_and_binds_evidence() {
        let first = QualityVerdict::pass(evidence(Tier::T2)).unwrap();
        let second = QualityVerdict::pass(evidence(Tier::T2)).unwrap();
        assert_eq!(verdict_hash(&first), verdict_hash(&second));
        let mut changed = evidence(Tier::T2);
        changed.change_set_hash = "a".repeat(64);
        let third = QualityVerdict::pass(changed).unwrap();
        assert_ne!(verdict_hash(&first), verdict_hash(&third));
    }

    #[test]
    fn journal_verdict_hash_is_recomputable_from_the_row() {
        let verdict = QualityVerdict::pass(evidence(Tier::T2)).unwrap();
        let row = verdict.journal_fields("session", "turn", 0, Some("epoch:turn"));
        assert_eq!(row["verdict_hash"], verdict_hash(&verdict));
        assert_eq!(
            row["verdict_hash"],
            verdict_hash_from_row(&row),
            "the durable row must recompute to its own hash"
        );

        let mut tampered = row.clone();
        tampered["change_set_hash"] = json!("b".repeat(64));
        assert_ne!(tampered["verdict_hash"], verdict_hash_from_row(&tampered));
    }

    #[test]
    fn verdict_row_carries_the_evidence_fields() {
        let verdict = QualityVerdict::pass(evidence(Tier::T2)).unwrap();
        let row = verdict.journal_fields("session", "turn", 0, Some("epoch:turn"));
        assert_eq!(row["schema"], QUALITY_VERDICT_SCHEMA);
        assert_eq!(row["verdict"], "pass");
        assert_eq!(row["tier"], "t2");
        assert_eq!(row["planned_tier"], "t2");
        assert_eq!(row["process_level"], "t2");
        assert_eq!(row["change_set_hash"], EMPTY_CHANGE_SET_HASH);
        assert_eq!(row["epoch_id"], "epoch:turn");
        assert_eq!(row["review_depth"], "none");
        assert_eq!(row["review_deferred"], true);
        assert_eq!(row["policy_version"], QUALITY_POLICY_VERSION);
        assert_eq!(row["verdict_hash"], verdict_hash(&verdict));
        assert_eq!(row["obligations"].as_array().unwrap().len(), 5);
        assert_eq!(row["receipts"].as_array().unwrap().len(), 1);
    }
}
