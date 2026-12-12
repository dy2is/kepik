//! Quarantined descriptors and pure read-only seams for advanced tool families.
//!
//! This module is deliberately not a tool executor.  The five family names are
//! described here so a later capability/registry lane has one contract to wire,
//! while [`dispatch`] remains fail-closed.  Read-only projections are separate
//! from execution and call only the existing journal/value reducers; they do
//! not open files, spawn processes, or make network requests.

use crate::engine::deepthink::run::DtRun;
use crate::memory::consolidation::R2Candidate;
use crate::memory::slate_legacy::{scan_subagents, SubagentRecord, SubagentRuntimeEntry};
use crate::memory::workstate_projection::TaskProjection;
use crate::native_journal::NativeEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const UNAVAILABLE_REASON: &str = "advanced builtin family is not enabled in the M6 runtime";

/// The advanced builtin families reserved by the M6 contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FamilyId {
    Memory,
    State,
    Orchestration,
    SubAgent,
    Deepthink,
}

impl FamilyId {
    pub const ALL: [Self; 5] = [
        Self::Memory,
        Self::State,
        Self::Orchestration,
        Self::SubAgent,
        Self::Deepthink,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::State => "state",
            Self::Orchestration => "orchestration",
            Self::SubAgent => "sub_agent",
            Self::Deepthink => "deepthink",
        }
    }
}

/// Policy facts that must be satisfied before a future executor could serve a
/// family.  These are declarations, not grants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRequirements {
    pub read_capability: bool,
    pub write_capability: bool,
    pub network_capability: bool,
    pub policy_family: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalClass {
    Never,
    PerCall,
    DurableFamily,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainmentNeed {
    JournalOnly,
    SessionOnly,
    Workspace,
    ProcessSandbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancellationSemantics {
    ImmediateBeforeStart,
    Cooperative,
    DeferredUntilProjectionBoundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptShape {
    ProjectionOnly,
    ExactlyOneTerminalResult,
    ParentAndChildResults,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadOnlyViewKind {
    MemoryCandidates,
    WorkStateProjection,
    RecoveryFacts,
    SubAgentRegistry,
    DeepthinkRuns,
}

/// Complete contract metadata for one family.  Every field is required so a
/// future wiring lane cannot advertise a family with an implicit security
/// default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyDescriptor {
    pub family: FamilyId,
    pub description: String,
    pub policy: PolicyRequirements,
    pub approval: ApprovalClass,
    pub containment: ContainmentNeed,
    pub cancellation: CancellationSemantics,
    pub receipt: ReceiptShape,
    pub read_only_view: ReadOnlyViewKind,
    pub available: bool,
    pub unavailable_reason: String,
}

impl FamilyDescriptor {
    pub fn is_complete(&self) -> bool {
        !self.description.trim().is_empty()
            && !self.policy.policy_family.trim().is_empty()
            && !self.unavailable_reason.trim().is_empty()
            && !self.available
    }
}

fn descriptor(
    family: FamilyId,
    description: &str,
    policy_family: &str,
    view: ReadOnlyViewKind,
    receipt: ReceiptShape,
    cancellation: CancellationSemantics,
) -> FamilyDescriptor {
    FamilyDescriptor {
        family,
        description: description.into(),
        policy: PolicyRequirements {
            read_capability: true,
            write_capability: false,
            network_capability: false,
            policy_family: policy_family.into(),
        },
        approval: ApprovalClass::Never,
        containment: ContainmentNeed::JournalOnly,
        cancellation,
        receipt,
        read_only_view: view,
        available: false,
        unavailable_reason: UNAVAILABLE_REASON.into(),
    }
}

/// Canonical descriptors for the advanced families.  This function does not
/// change availability and has no effectful side effects.
pub fn descriptors() -> Vec<FamilyDescriptor> {
    vec![
        descriptor(
            FamilyId::Memory,
            "Project memory recall and promotion projections.",
            "family:memory",
            ReadOnlyViewKind::MemoryCandidates,
            ReceiptShape::ProjectionOnly,
            CancellationSemantics::ImmediateBeforeStart,
        ),
        descriptor(
            FamilyId::State,
            "Rebuildable work-state projections from native journal events.",
            "family:state",
            ReadOnlyViewKind::WorkStateProjection,
            ReceiptShape::ProjectionOnly,
            CancellationSemantics::DeferredUntilProjectionBoundary,
        ),
        descriptor(
            FamilyId::Orchestration,
            "Restart and resume facts from the native journal.",
            "family:orchestration",
            ReadOnlyViewKind::RecoveryFacts,
            ReceiptShape::ProjectionOnly,
            CancellationSemantics::DeferredUntilProjectionBoundary,
        ),
        descriptor(
            FamilyId::SubAgent,
            "Pure sub-agent registry and journal projection.",
            "family:sub_agent",
            ReadOnlyViewKind::SubAgentRegistry,
            ReceiptShape::ParentAndChildResults,
            CancellationSemantics::Cooperative,
        ),
        descriptor(
            FamilyId::Deepthink,
            "Pure DeepThink run folds over journal rows.",
            "family:deepthink",
            ReadOnlyViewKind::DeepthinkRuns,
            ReceiptShape::ProjectionOnly,
            CancellationSemantics::DeferredUntilProjectionBoundary,
        ),
    ]
}

pub fn descriptor_for(family: FamilyId) -> FamilyDescriptor {
    descriptors()
        .into_iter()
        .find(|descriptor| descriptor.family == family)
        .expect("FamilyId::ALL and descriptors must remain in parity")
}

/// A request crossing the future execution seam.  Arguments are retained for
/// deterministic rejection diagnostics but are never interpreted by dispatch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FamilyDispatchRequest {
    pub family: FamilyId,
    pub call_id: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailableFamily {
    pub family: FamilyId,
    pub call_id: String,
    pub reason: String,
}

/// Fail-closed execution seam.  All advanced families remain unavailable;
/// notably this function does not fall back to shell, filesystem, process, or
/// network operations.
pub fn dispatch(request: FamilyDispatchRequest) -> Result<FamilyReadOnlyView, UnavailableFamily> {
    Err(UnavailableFamily {
        family: request.family,
        call_id: request.call_id,
        reason: descriptor_for(request.family).unavailable_reason,
    })
}

/// Inputs accepted by pure read-only family projections.  Callers provide
/// already-loaded journal rows; this type intentionally has no path or handle
/// fields from which an effectful implementation could be inferred.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FamilyReadOnlyInput {
    pub journal_events: Vec<Value>,
    pub native_events: Vec<NativeEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FamilyReadOnlyView {
    pub family: FamilyId,
    pub kind: ReadOnlyViewKind,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CandidateView {
    text: String,
    topic: String,
    key: String,
    source: String,
    kind: String,
}

fn candidate_view(candidate: &R2Candidate) -> CandidateView {
    CandidateView {
        text: candidate.text.clone(),
        topic: candidate.topic.into(),
        key: candidate.key.clone(),
        source: candidate.source.into(),
        kind: candidate.kind.into(),
    }
}

fn subagent_view(records: BTreeMap<String, SubagentRecord>) -> Value {
    serde_json::to_value(records).expect("sub-agent pure view is serializable")
}

fn deepthink_view(runs: Vec<DtRun>) -> Value {
    let summaries = runs
        .into_iter()
        .map(|run| {
            let mut summary = Map::new();
            summary.insert("run".into(), Value::String(run.run));
            summary.insert("task".into(), Value::String(run.task));
            summary.insert("phase".into(), Value::String(run.phase));
            summary.insert("closed".into(), Value::Bool(run.closed));
            summary.insert("last_ev".into(), Value::from(run.last_ev));
            Value::Object(summary)
        })
        .collect::<Vec<_>>();
    Value::Array(summaries)
}

/// Reduce one family through its existing pure module.  This is a view seam,
/// not an execution seam, and is safe to use while all family descriptors are
/// unavailable.
pub fn read_only_view(
    family: FamilyId,
    input: &FamilyReadOnlyInput,
) -> Result<FamilyReadOnlyView, String> {
    let (kind, payload) = match family {
        FamilyId::Memory => {
            let candidates = crate::memory::consolidation::promotion_candidates(
                &input.journal_events,
                usize::MAX,
            )
            .iter()
            .map(candidate_view)
            .collect::<Vec<_>>();
            (
                ReadOnlyViewKind::MemoryCandidates,
                serde_json::to_value(candidates).expect("memory pure view is serializable"),
            )
        }
        FamilyId::State => {
            if input.native_events.is_empty() {
                return Err("state view requires native journal events".into());
            }
            let projection = TaskProjection::reduce(&input.native_events)
                .map_err(|error| format!("state projection refused: {error}"))?;
            (
                ReadOnlyViewKind::WorkStateProjection,
                serde_json::to_value(projection).expect("state pure view is serializable"),
            )
        }
        FamilyId::Orchestration => {
            if input.native_events.is_empty() {
                return Err("orchestration view requires native journal events".into());
            }
            let recovery = crate::engine::recovery::recover_native_events(&input.native_events)
                .map_err(|error| format!("orchestration projection refused: {error}"))?;
            (
                ReadOnlyViewKind::RecoveryFacts,
                serde_json::to_value(recovery).expect("recovery pure view is serializable"),
            )
        }
        FamilyId::SubAgent => (
            ReadOnlyViewKind::SubAgentRegistry,
            subagent_view(scan_subagents(
                &input.journal_events,
                None::<&BTreeMap<String, SubagentRuntimeEntry>>,
            )),
        ),
        FamilyId::Deepthink => (
            ReadOnlyViewKind::DeepthinkRuns,
            deepthink_view(DtRun::fold(&input.journal_events)),
        ),
    };
    Ok(FamilyReadOnlyView {
        family,
        kind,
        payload,
    })
}

/// A test and future-boundary helper: dispatch is unavailable for every
/// descriptor, while read-only views remain explicitly separated.
pub fn all_unavailable() -> bool {
    descriptors().iter().all(|descriptor| !descriptor.available)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deepthink_view_is_the_literal_fold_result() {
        let events = vec![
            json!({"kind": "dt_phase", "run": "r1", "task": "t", "phase": "opened", "n": 1, "ts": 1.0}),
            json!({"kind": "dt_candidate", "run": "r1", "cid": "c1", "claim": "x", "n": 2}),
        ];
        let view = read_only_view(
            FamilyId::Deepthink,
            &FamilyReadOnlyInput {
                journal_events: events.clone(),
                native_events: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(view.payload, deepthink_view(DtRun::fold(&events)));
        assert_eq!(DtRun::fold(&events).len(), 1);
    }
}
