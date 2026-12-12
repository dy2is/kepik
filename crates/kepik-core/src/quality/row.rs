//! The one durable quality-row contract.
//!
//! Both enforcement points use this module: the in-crate `Pass` constructor
//! validates through the same [`validate_pass_parts`] evidence contract, and
//! the engine's done guard reads journal rows through [`PlanRow`] and
//! [`VerdictRow`]. A row that exists but is malformed, stale, or inconsistent
//! denies `done`; it is never treated as "no row".
//!
//! The module is pure: it parses already-read journal values and performs no
//! I/O. The verdict hash is an integrity self-hash over the canonical verdict
//! subset, not a MAC; the same-uid journal trust boundary is unchanged.

use crate::engine::journal_port::SessionEvent;
use crate::quality::schema::{QUALITY_PLAN_SCHEMA, QUALITY_VERDICT_SCHEMA};
use crate::quality::tier::{ProcessLevel, ReviewDepth, Tier, TierSpec};
use crate::quality::verdict::{
    validate_pass_parts, verdict_hash_from_row, Obligation, ObligationState, ReceiptRef,
    VerdictError,
};
use serde_json::{Map, Value};

/// Why a journal value is not the schema row it claims to be.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RowError {
    WrongKind,
    WrongSchema,
    MissingField,
    BadField,
}

/// Why a well-formed row still cannot allow `done`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RowInvalid {
    /// The row does not belong to the turn/plan it is evaluated against.
    BindingMismatch,
    PolicyVersionMismatch,
    TierMismatch,
    ChangeSetHashMismatch,
    HashMismatch,
    EvidenceInvalid,
    /// The row could not be parsed as its schema at all.
    Malformed,
}

/// The evaluator's verdict. `Invalid` distinguishes a row that is present but
/// untrustworthy from a `Deny` that is a well-formed refusal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RowDecision {
    Allow,
    Deny,
    Invalid(RowInvalid),
}

/// The durable `quality_plan` row, validated against its schema.
#[derive(Clone, Debug)]
pub struct PlanRow {
    /// The journal sequence number of the plan row. A3 folds effect rows after
    /// this `n`.
    pub n: u64,
    pub task_id: String,
    pub turn_id: String,
    pub epoch_id: Option<String>,
    pub tier: Tier,
    pub process_level: ProcessLevel,
    pub policy_version: u64,
    pub can_mutate: bool,
    /// The plan's intent fact (`intent.mutation`). A mutation-intent turn
    /// with an empty change set is `NeedsWork{ChangeRequired}` / `NoChange`.
    pub mutation_intent: bool,
}

impl PlanRow {
    /// Parse a `quality_plan` event. `Err` means the row exists but is not a
    /// valid plan; the caller must deny `done`, not fall back to T0.
    pub(crate) fn from_event(event: &SessionEvent) -> Result<Self, RowError> {
        if event.kind() != Some("quality_plan") {
            return Err(RowError::WrongKind);
        }
        Self::from_value(event.n(), &row_map(|field| event.get(field)))
    }

    /// The same parser over the flat journal row (the CLI read-only fold).
    pub fn from_journal_event(event: &crate::journal::JournalEvent) -> Result<Self, RowError> {
        if event.kind() != Some("quality_plan") {
            return Err(RowError::WrongKind);
        }
        Self::from_value(event.n(), &row_map(|field| event.get(field)))
    }

    fn from_value(n: Option<u64>, value: &Value) -> Result<Self, RowError> {
        if value.get("schema").and_then(Value::as_str) != Some(QUALITY_PLAN_SCHEMA) {
            return Err(RowError::WrongSchema);
        }
        let n = n.ok_or(RowError::MissingField)?;
        let task_id = required_str(value, "task_id")?.to_owned();
        let turn_id = required_str(value, "turn_id")?.to_owned();
        let tier = value
            .get("tier")
            .and_then(Value::as_str)
            .and_then(Tier::parse)
            .ok_or(RowError::BadField)?;
        let process_level = value
            .get("process_level")
            .and_then(Value::as_str)
            .and_then(Tier::parse)
            .map(ProcessLevel::new)
            .ok_or(RowError::BadField)?;
        let policy_version = value
            .get("policy_version")
            .and_then(Value::as_u64)
            .ok_or(RowError::MissingField)?;
        Ok(Self {
            n,
            task_id,
            turn_id,
            epoch_id: value
                .get("epoch_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            tier,
            process_level,
            policy_version,
            can_mutate: value
                .get("can_mutate")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            mutation_intent: value
                .get("intent")
                .and_then(|intent| intent.get("mutation"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// Plan-level consistency. A plan that fails this denies `done`.
    pub(crate) fn validate(&self, policy_version: u32) -> Result<(), RowInvalid> {
        if self.policy_version != u64::from(policy_version) {
            return Err(RowInvalid::PolicyVersionMismatch);
        }
        // Phase 1 has no de-escalation witness; the plan's process level must
        // be its tier.
        if self.process_level.tier() != self.tier {
            return Err(RowInvalid::TierMismatch);
        }
        Ok(())
    }
}

/// The verdict variant spelled in the durable row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerdictKind {
    NotRequired,
    Pass,
    PassWithRiskAcceptance,
    NeedsWork,
    Blocked,
    Unverified,
}

impl VerdictKind {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "not_required" => Some(Self::NotRequired),
            "pass" => Some(Self::Pass),
            "pass_with_risk_acceptance" => Some(Self::PassWithRiskAcceptance),
            "needs_work" => Some(Self::NeedsWork),
            "blocked" => Some(Self::Blocked),
            "unverified" => Some(Self::Unverified),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRequired => "not_required",
            Self::Pass => "pass",
            Self::PassWithRiskAcceptance => "pass_with_risk_acceptance",
            Self::NeedsWork => "needs_work",
            Self::Blocked => "blocked",
            Self::Unverified => "unverified",
        }
    }
}

/// The durable `quality_verdict` row, parsed from its journal JSON.
#[derive(Clone, Debug)]
pub struct VerdictRow {
    pub n: u64,
    pub task_id: String,
    pub turn_id: String,
    pub epoch_id: Option<String>,
    pub attempt: u32,
    pub kind: VerdictKind,
    pub tier: Tier,
    pub planned_tier: Tier,
    pub process_level: ProcessLevel,
    pub change_set_hash: String,
    pub obligations: Vec<(Obligation, ObligationState)>,
    pub receipts: Vec<ReceiptRef>,
    pub reasons: Vec<String>,
    pub review_depth: ReviewDepth,
    pub review_deferred: bool,
    pub verdict_hash: String,
    pub policy_version: u64,
    /// Whether the row carries a non-null risk acceptance. The acceptance's
    /// typed validity is a later-phase approval concern; Phase 1 has no
    /// producer, and the field's presence is all the schema check can own.
    pub has_acceptance: bool,
    /// The exact row value the hash is recomputed over.
    raw: Value,
}

impl VerdictRow {
    /// Parse a `quality_verdict` event. `Err` means the row exists but is not
    /// a valid verdict; the caller must deny `done` with `UnstableEvidence`.
    pub(crate) fn from_event(event: &SessionEvent) -> Result<Self, RowError> {
        if event.kind() != Some("quality_verdict") {
            return Err(RowError::WrongKind);
        }
        Self::from_value(event.n(), row_map(|field| event.get(field)))
    }

    /// The same parser over the flat journal row (the CLI read-only fold).
    pub fn from_journal_event(event: &crate::journal::JournalEvent) -> Result<Self, RowError> {
        if event.kind() != Some("quality_verdict") {
            return Err(RowError::WrongKind);
        }
        Self::from_value(event.n(), row_map(|field| event.get(field)))
    }

    fn from_value(n: Option<u64>, raw: Value) -> Result<Self, RowError> {
        if raw.get("schema").and_then(Value::as_str) != Some(QUALITY_VERDICT_SCHEMA) {
            return Err(RowError::WrongSchema);
        }
        let n = n.ok_or(RowError::MissingField)?;
        let kind = raw
            .get("verdict")
            .and_then(Value::as_str)
            .and_then(VerdictKind::parse)
            .ok_or(RowError::BadField)?;
        let tier = parse_tier(&raw, "tier")?;
        let planned_tier = parse_tier(&raw, "planned_tier")?;
        let process_level = raw
            .get("process_level")
            .and_then(Value::as_str)
            .and_then(Tier::parse)
            .map(ProcessLevel::new)
            .ok_or(RowError::BadField)?;
        let attempt = raw
            .get("attempt")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(RowError::MissingField)?;
        let review_depth = raw
            .get("review_depth")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| RowError::BadField)?
            .ok_or(RowError::MissingField)?;
        let obligations = parse_obligations(&raw)?;
        let receipts: Vec<ReceiptRef> = raw
            .get("receipts")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| RowError::BadField)?
            .ok_or(RowError::MissingField)?;
        let reasons: Vec<String> = raw
            .get("reasons")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| RowError::BadField)?
            .ok_or(RowError::MissingField)?;
        Ok(Self {
            n,
            task_id: required_str(&raw, "task_id")?.to_owned(),
            turn_id: required_str(&raw, "turn_id")?.to_owned(),
            epoch_id: raw
                .get("epoch_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            attempt,
            kind,
            tier,
            planned_tier,
            process_level,
            change_set_hash: required_str(&raw, "change_set_hash")?.to_owned(),
            obligations,
            receipts,
            reasons,
            review_depth,
            review_deferred: raw
                .get("review_deferred")
                .and_then(Value::as_bool)
                .ok_or(RowError::MissingField)?,
            verdict_hash: required_str(&raw, "verdict_hash")?.to_owned(),
            policy_version: raw
                .get("policy_version")
                .and_then(Value::as_u64)
                .ok_or(RowError::MissingField)?,
            has_acceptance: raw.get("acceptance").is_some_and(|value| !value.is_null()),
            raw,
        })
    }

    /// The shared evidence contract, applied to the durable row.
    pub(crate) fn validate_evidence(&self) -> Result<(), VerdictError> {
        match self.kind {
            VerdictKind::NotRequired => {
                if self.tier != Tier::T0 {
                    return Err(VerdictError::NotT0);
                }
                if !self.obligations.is_empty() {
                    return Err(VerdictError::ObligationSetMismatch);
                }
                if !self.receipts.is_empty() {
                    return Err(VerdictError::UnreferencedReceipt);
                }
                Ok(())
            }
            VerdictKind::Pass | VerdictKind::PassWithRiskAcceptance => {
                if self.kind == VerdictKind::PassWithRiskAcceptance && !self.has_acceptance {
                    return Err(VerdictError::PassWithoutReceipt);
                }
                validate_pass_parts(
                    self.tier,
                    self.planned_tier,
                    self.process_level,
                    &self.obligations,
                    &self.receipts,
                )
            }
            // A refusal never claims evidence; it only denies.
            VerdictKind::NeedsWork | VerdictKind::Blocked | VerdictKind::Unverified => Ok(()),
        }
    }

    /// The A1 invariant. A row may allow `done` only when it belongs to the
    /// plan's turn/epoch, is current, binds the plan tier and the current
    /// change-set hash, verifies its own hash, and satisfies the shared
    /// evidence contract.
    pub(crate) fn allows_done(
        &self,
        plan: &PlanRow,
        current_change_set_hash: &str,
        policy_version: u32,
    ) -> RowDecision {
        if self.task_id != plan.task_id
            || self.turn_id != plan.turn_id
            || self.epoch_id != plan.epoch_id
        {
            return RowDecision::Invalid(RowInvalid::BindingMismatch);
        }
        if self.policy_version != u64::from(policy_version) {
            return RowDecision::Invalid(RowInvalid::PolicyVersionMismatch);
        }
        if self.tier != plan.tier
            || self.planned_tier != plan.tier
            || self.process_level.tier() != plan.process_level.tier()
            || self.process_level.tier() != self.tier
        {
            return RowDecision::Invalid(RowInvalid::TierMismatch);
        }
        if self.change_set_hash != current_change_set_hash {
            return RowDecision::Invalid(RowInvalid::ChangeSetHashMismatch);
        }
        if verdict_hash_from_row(&self.raw) != self.verdict_hash {
            return RowDecision::Invalid(RowInvalid::HashMismatch);
        }
        if self.validate_evidence().is_err() {
            return RowDecision::Invalid(RowInvalid::EvidenceInvalid);
        }
        match self.kind {
            VerdictKind::NotRequired | VerdictKind::Pass | VerdictKind::PassWithRiskAcceptance => {
                RowDecision::Allow
            }
            VerdictKind::NeedsWork | VerdictKind::Blocked | VerdictKind::Unverified => {
                RowDecision::Deny
            }
        }
    }

    /// Read-only accessor used by the CLI report's projection.
    pub(crate) fn kind_str(&self) -> &'static str {
        self.kind.as_str()
    }
}

fn row_map<'a>(get: impl Fn(&str) -> Option<&'a Value>) -> Value {
    const FIELDS: &[&str] = &[
        "schema",
        "task_id",
        "turn_id",
        "epoch_id",
        "attempt",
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
        "reason",
        "missing",
        "findings",
        "acceptance",
        "verdict_hash",
        "policy_version",
        "classifier_version",
        // The plan's `intent` object must survive the durable round trip:
        // `PlanRow::mutation_intent` reads `intent.mutation`.
        "intent",
    ];
    let mut map = Map::new();
    for field in FIELDS {
        if let Some(value) = get(field) {
            map.insert((*field).to_owned(), value.clone());
        }
    }
    Value::Object(map)
}

fn required_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, RowError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or(RowError::MissingField)
}

fn parse_tier(value: &Value, field: &str) -> Result<Tier, RowError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .and_then(Tier::parse)
        .ok_or(RowError::BadField)
}

fn parse_obligations(value: &Value) -> Result<Vec<(Obligation, ObligationState)>, RowError> {
    let rows = value
        .get("obligations")
        .and_then(Value::as_array)
        .ok_or(RowError::MissingField)?;
    let mut obligations = Vec::with_capacity(rows.len());
    for row in rows {
        let obligation: Obligation = row
            .get("obligation")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| RowError::BadField)?
            .ok_or(RowError::MissingField)?;
        let state = match row.get("state").and_then(Value::as_str) {
            Some("satisfied") => {
                let receipt: ReceiptRef = row
                    .get("receipt")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|_| RowError::BadField)?
                    .ok_or(RowError::MissingField)?;
                ObligationState::Satisfied(receipt)
            }
            Some("missing") => ObligationState::Missing,
            Some("unsupported") => ObligationState::Unsupported,
            _ => return Err(RowError::BadField),
        };
        obligations.push((obligation, state));
    }
    Ok(obligations)
}

/// The full obligation set for a tier, used by the gate to build fail-closed
/// evidence rows. Kept here so `row.rs` remains the single schema owner.
pub(crate) fn missing_obligations(tier: Tier) -> Vec<(Obligation, ObligationState)> {
    TierSpec::for_tier(tier)
        .obligations
        .iter()
        .map(|obligation| (*obligation, ObligationState::Missing))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::verdict::{
        verdict_hash, NotRequiredReason, UnverifiedReason, VerdictEvidence,
    };
    use crate::quality::{EMPTY_CHANGE_SET_HASH, QUALITY_POLICY_VERSION};
    use serde_json::{json, Map as JsonMap};

    fn event(kind: &str, n: u64, payload: Value) -> SessionEvent {
        let mut fields = payload.as_object().cloned().unwrap_or_default();
        fields.insert("n".into(), json!(n));
        fields.insert("ts".into(), json!(0.0));
        fields.insert("kind".into(), json!(kind));
        SessionEvent::Flat(crate::journal::JournalEvent { fields })
    }

    fn plan_event(n: u64, tier: &str) -> SessionEvent {
        event(
            "quality_plan",
            n,
            json!({
                "schema": QUALITY_PLAN_SCHEMA,
                "task_id": "session",
                "turn_id": "turn",
                "epoch_id": "epoch:turn",
                "tier": tier,
                "process_level": tier,
                "policy_version": QUALITY_POLICY_VERSION,
                "can_mutate": true,
            }),
        )
    }

    fn parse_plan(n: u64, tier: &str) -> PlanRow {
        PlanRow::from_event(&plan_event(n, tier)).unwrap()
    }

    #[test]
    fn plan_row_parses_mutation_intent() {
        // The `intent` object must survive the durable row projection; the
        // gate's ChangeRequired/NoChange branch reads `intent.mutation`.
        let event = event(
            "quality_plan",
            1,
            json!({
                "schema": QUALITY_PLAN_SCHEMA,
                "task_id": "session",
                "turn_id": "turn",
                "epoch_id": "epoch:turn",
                "tier": "t2",
                "process_level": "t2",
                "policy_version": QUALITY_POLICY_VERSION,
                "can_mutate": false,
                "intent": {"mutation": true, "code": true, "irreversible": false},
            }),
        );
        let plan = PlanRow::from_event(&event).unwrap();
        assert!(plan.mutation_intent, "intent.mutation is parsed");
        assert!(!plan.can_mutate, "can_mutate is informational");
    }

    fn receipt() -> ReceiptRef {
        ReceiptRef {
            kind: crate::quality::ReceiptKind::Check,
            id: "check:fmt".into(),
            sha256: "a".repeat(64),
        }
    }

    fn t2_evidence() -> VerdictEvidence {
        let obligations = TierSpec::for_tier(Tier::T2)
            .obligations
            .iter()
            .map(|obligation| (*obligation, ObligationState::Satisfied(receipt())))
            .collect();
        VerdictEvidence::new(
            Tier::T2,
            Tier::T2,
            ProcessLevel::new(Tier::T2),
            EMPTY_CHANGE_SET_HASH,
            obligations,
            vec![receipt()],
            vec!["deterministic_checks_passed"],
            ReviewDepth::None,
            true,
        )
    }

    fn verdict_event(verdict: &crate::quality::QualityVerdict, n: u64) -> SessionEvent {
        event(
            "quality_verdict",
            n,
            verdict.journal_fields("session", "turn", 0, Some("epoch:turn")),
        )
    }

    fn parse_verdict(verdict: &crate::quality::QualityVerdict, n: u64) -> VerdictRow {
        VerdictRow::from_event(&verdict_event(verdict, n)).unwrap()
    }

    fn pass_verdict() -> crate::quality::QualityVerdict {
        crate::quality::QualityVerdict::pass(t2_evidence()).unwrap()
    }

    fn rehash(row: &mut Value) {
        let hash = verdict_hash_from_row(row);
        row["verdict_hash"] = json!(hash);
    }

    fn evaluate_t2(row: &VerdictRow, plan: &PlanRow) -> RowDecision {
        row.allows_done(plan, EMPTY_CHANGE_SET_HASH, QUALITY_POLICY_VERSION)
    }

    #[test]
    fn t2_pass_row_allows_done() {
        let plan = parse_plan(1, "t2");
        let row = parse_verdict(&pass_verdict(), 2);
        assert_eq!(evaluate_t2(&row, &plan), RowDecision::Allow);
        assert_eq!(row.verdict_hash, verdict_hash(&pass_verdict()));
    }

    #[test]
    fn t0_not_required_row_allows_done() {
        let plan = parse_plan(1, "t0");
        let verdict = crate::quality::QualityVerdict::not_required(
            Tier::T0,
            NotRequiredReason::NoMutationIntent,
            EMPTY_CHANGE_SET_HASH,
        )
        .unwrap();
        let row = parse_verdict(&verdict, 2);
        assert_eq!(evaluate_t2(&row, &plan), RowDecision::Allow);
    }

    #[test]
    fn forged_subset_pass_does_not_allow_done() {
        let plan = parse_plan(1, "t2");
        let mut row = parse_verdict(&pass_verdict(), 2);
        row.obligations.truncate(2);
        let mut raw = row.raw.clone();
        raw["obligations"] = serde_json::to_value(
            row.obligations
                .iter()
                .map(|(obligation, state)| {
                    let mut item = json!({ "obligation": obligation });
                    if let ObligationState::Satisfied(receipt) = state {
                        item["state"] = json!("satisfied");
                        item["receipt"] = serde_json::to_value(receipt).unwrap();
                    }
                    item
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        rehash(&mut raw);
        row.verdict_hash = raw["verdict_hash"].as_str().unwrap().to_owned();
        row.raw = raw;
        assert_eq!(
            evaluate_t2(&row, &plan),
            RowDecision::Invalid(RowInvalid::EvidenceInvalid)
        );
    }

    #[test]
    fn t3_pass_row_does_not_allow_done() {
        // A T2-shaped pass relabelled T3: T3/T4 never pass.
        let plan = parse_plan(1, "t3");
        let mut raw = pass_verdict().journal_fields("session", "turn", 0, Some("epoch:turn"));
        raw["tier"] = json!("t3");
        raw["planned_tier"] = json!("t3");
        raw["process_level"] = json!("t3");
        rehash(&mut raw);
        let row = VerdictRow::from_event(&event("quality_verdict", 2, raw)).unwrap();
        assert_eq!(
            evaluate_t2(&row, &plan),
            RowDecision::Invalid(RowInvalid::EvidenceInvalid)
        );
    }

    #[test]
    fn t4_plan_t0_not_required_is_not_done() {
        let plan = parse_plan(1, "t4");
        let verdict = crate::quality::QualityVerdict::not_required(
            Tier::T0,
            NotRequiredReason::NoMutationIntent,
            EMPTY_CHANGE_SET_HASH,
        )
        .unwrap();
        let mut raw = verdict.journal_fields("session", "turn", 0, Some("epoch:turn"));
        raw["planned_tier"] = json!("t4");
        rehash(&mut raw);
        let row = VerdictRow::from_event(&event("quality_verdict", 2, raw)).unwrap();
        assert_eq!(
            evaluate_t2(&row, &plan),
            RowDecision::Invalid(RowInvalid::TierMismatch)
        );
    }

    #[test]
    fn malformed_verdict_row_does_not_allow_done() {
        let raw = pass_verdict().journal_fields("session", "turn", 0, Some("epoch:turn"));
        let mut value = raw.as_object().cloned().unwrap();
        value.remove("verdict_hash");
        assert_eq!(
            VerdictRow::from_event(&event("quality_verdict", 2, Value::Object(value))).unwrap_err(),
            RowError::MissingField
        );
    }

    #[test]
    fn malformed_plan_row_does_not_allow_done() {
        let mut fields = JsonMap::new();
        fields.insert("schema".into(), json!(QUALITY_PLAN_SCHEMA));
        fields.insert("task_id".into(), json!("session"));
        fields.insert("turn_id".into(), json!("turn"));
        fields.insert("tier".into(), json!("not-a-tier"));
        fields.insert("process_level".into(), json!("t2"));
        fields.insert("policy_version".into(), json!(QUALITY_POLICY_VERSION));
        fields.insert("n".into(), json!(1));
        fields.insert("kind".into(), json!("quality_plan"));
        let error =
            PlanRow::from_event(&SessionEvent::Flat(crate::journal::JournalEvent { fields }))
                .unwrap_err();
        assert_eq!(error, RowError::BadField);
    }

    #[test]
    fn stale_change_set_hash_is_not_done() {
        let plan = parse_plan(1, "t2");
        let row = parse_verdict(&pass_verdict(), 2);
        assert_eq!(
            row.allows_done(&plan, &"b".repeat(64), QUALITY_POLICY_VERSION),
            RowDecision::Invalid(RowInvalid::ChangeSetHashMismatch)
        );
    }

    #[test]
    fn tampered_row_hash_is_not_done() {
        let plan = parse_plan(1, "t2");
        let mut raw = pass_verdict().journal_fields("session", "turn", 0, Some("epoch:turn"));
        // A hashed field that the binding checks do not themselves compare.
        raw["reasons"] = json!(["tampered_reason"]);
        let row = VerdictRow::from_event(&event("quality_verdict", 2, raw)).unwrap();
        assert_eq!(
            row.allows_done(&plan, EMPTY_CHANGE_SET_HASH, QUALITY_POLICY_VERSION),
            RowDecision::Invalid(RowInvalid::HashMismatch)
        );
    }

    #[test]
    fn plan_policy_version_mismatch_is_not_done() {
        let plan = parse_plan(1, "t2");
        assert_eq!(
            plan.validate(QUALITY_POLICY_VERSION + 1),
            Err(RowInvalid::PolicyVersionMismatch)
        );
        let row = parse_verdict(&pass_verdict(), 2);
        assert_eq!(
            row.allows_done(&plan, EMPTY_CHANGE_SET_HASH, QUALITY_POLICY_VERSION + 1),
            RowDecision::Invalid(RowInvalid::PolicyVersionMismatch)
        );
    }

    #[test]
    fn verdict_and_plan_binding_mismatch_is_not_done() {
        let plan = parse_plan(1, "t2");
        let raw = pass_verdict().journal_fields("other-turn", "turn", 0, Some("epoch:turn"));
        let row = VerdictRow::from_event(&event("quality_verdict", 2, raw)).unwrap();
        assert_eq!(
            evaluate_t2(&row, &plan),
            RowDecision::Invalid(RowInvalid::BindingMismatch)
        );
    }

    #[test]
    fn refusal_rows_deny_but_are_well_formed() {
        let plan = parse_plan(1, "t2");
        let unverified = crate::quality::QualityVerdict::unverified(
            t2_evidence(),
            UnverifiedReason::ChecksUnavailable,
        );
        assert_eq!(
            evaluate_t2(&parse_verdict(&unverified, 2), &plan),
            RowDecision::Deny
        );

        let needs_work = crate::quality::QualityVerdict::needs_work(
            t2_evidence(),
            vec![Obligation::ChangeRequired],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            evaluate_t2(&parse_verdict(&needs_work, 2), &plan),
            RowDecision::Deny
        );

        let blocked = crate::quality::QualityVerdict::blocked(
            t2_evidence(),
            crate::quality::BlockReason::BudgetExhausted,
        );
        assert_eq!(
            evaluate_t2(&parse_verdict(&blocked, 2), &plan),
            RowDecision::Deny
        );
    }

    #[test]
    fn verdict_kind_spellings_round_trip() {
        for (kind, text) in [
            (VerdictKind::NotRequired, "not_required"),
            (VerdictKind::Pass, "pass"),
            (
                VerdictKind::PassWithRiskAcceptance,
                "pass_with_risk_acceptance",
            ),
            (VerdictKind::NeedsWork, "needs_work"),
            (VerdictKind::Blocked, "blocked"),
            (VerdictKind::Unverified, "unverified"),
        ] {
            assert_eq!(kind.as_str(), text);
            assert_eq!(VerdictKind::parse(text), Some(kind));
        }
    }
}
