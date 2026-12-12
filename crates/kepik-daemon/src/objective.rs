//! Mid-turn objective preservation and reconciliation (Block 2 `QC`).
//!
//! Tracks the active turn's objective explicitly and records durable,
//! user-visible reconciliation decisions whenever a mid-turn request is queued,
//! merged at a steering seam, or explicitly supersedes the active objective.

use crate::wire::{invalid, unix_seconds};
use serde::{Deserialize, Serialize};
use std::io;

/// Maximum UTF-8 byte length stored in an [`ActiveObjective::summary`] or
/// [`ObjectiveReconciliationRecord::incoming_objective`]. Normal prompts are
/// preserved verbatim; oversized payloads are bounded on a char boundary.
pub(crate) const OBJECTIVE_SUMMARY_MAX_BYTES: usize = 512;

/// Explicit summary of the currently active turn's objective.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ActiveObjective {
    /// Stable identifier for the turn or request owning this objective
    /// (for example `run_<id>`, the promoted `qid`, or the durable `turn_id`).
    pub(crate) request_id: String,
    /// Durable engine `turn_id` once assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) turn_id: Option<String>,
    /// Verbatim (bounded) summary of the active objective text.
    pub(crate) summary: String,
    /// Unix timestamp (seconds) when this objective became active.
    pub(crate) started_ts: u64,
}

impl ActiveObjective {
    pub(crate) fn new(
        request_id: impl Into<String>,
        turn_id: Option<String>,
        objective_text: &str,
        started_ts: u64,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            turn_id,
            summary: summarize_objective(objective_text),
            started_ts,
        }
    }
}

/// Explicit reconciliation decision recorded when a mid-turn request arrives
/// or is merged into an active turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ObjectiveReconciliationDecision {
    /// Keep the active objective untouched and queue the incoming request
    /// durably for later delivery.
    PreserveAndQueue,
    /// Explicitly interrupt/supersede the active objective with the incoming
    /// request (`mode = "now"`), naming both the prior and new objectives.
    SupersedeActiveObjective,
    /// Merge a queued follow-up into the active turn at a steering seam
    /// without replacing the active objective.
    MergeQueuedFollowup,
}

impl ObjectiveReconciliationDecision {
    pub(crate) fn from_wire(value: &str) -> Option<Self> {
        match value {
            "preserve_and_queue" => Some(Self::PreserveAndQueue),
            "supersede_active_objective" => Some(Self::SupersedeActiveObjective),
            "merge_queued_followup" => Some(Self::MergeQueuedFollowup),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::PreserveAndQueue => "preserve_and_queue",
            Self::SupersedeActiveObjective => "supersede_active_objective",
            Self::MergeQueuedFollowup => "merge_queued_followup",
        }
    }
}

/// Durable, user-visible record of how a mid-turn request was reconciled
/// against the active objective.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ObjectiveReconciliationRecord {
    pub(crate) decision: ObjectiveReconciliationDecision,
    pub(crate) mode: String,
    pub(crate) qid: String,
    pub(crate) cqid: String,
    pub(crate) prior_objective: ActiveObjective,
    pub(crate) incoming_objective: String,
    pub(crate) preserved_active_objective: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) superseded_objective: Option<String>,
    pub(crate) ts: u64,
}

impl ObjectiveReconciliationRecord {
    pub(crate) fn for_queue(
        decision: ObjectiveReconciliationDecision,
        mode: &str,
        qid: &str,
        cqid: &str,
        prior_objective: ActiveObjective,
        incoming_text: &str,
    ) -> Self {
        let superseded = matches!(
            decision,
            ObjectiveReconciliationDecision::SupersedeActiveObjective
        );
        let superseded_objective = superseded.then(|| prior_objective.summary.clone());
        Self {
            decision,
            mode: mode.to_owned(),
            qid: qid.to_owned(),
            cqid: cqid.to_owned(),
            prior_objective,
            incoming_objective: summarize_objective(incoming_text),
            preserved_active_objective: !superseded,
            superseded_objective,
            ts: unix_seconds(),
        }
    }

    pub(crate) fn for_merged_followup(
        mode: &str,
        qid: &str,
        cqid: &str,
        prior_objective: ActiveObjective,
        incoming_text: &str,
    ) -> Self {
        Self {
            decision: ObjectiveReconciliationDecision::MergeQueuedFollowup,
            mode: mode.to_owned(),
            qid: qid.to_owned(),
            cqid: cqid.to_owned(),
            prior_objective,
            incoming_objective: summarize_objective(incoming_text),
            preserved_active_objective: true,
            superseded_objective: None,
            ts: unix_seconds(),
        }
    }
}

/// Trim surrounding whitespace and bound on a UTF-8 char boundary while
/// preserving normal objectives verbatim.
pub(crate) fn summarize_objective(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= OBJECTIVE_SUMMARY_MAX_BYTES {
        return trimmed.to_owned();
    }
    let mut end = OBJECTIVE_SUMMARY_MAX_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_owned()
}

/// Resolve and validate the reconciliation decision for a mid-turn `queue`
/// request given its `mode` (`seam`, `message`, or `now`) and an optional
/// explicit `reconciliation` wire value.
pub(crate) fn resolve_queue_reconciliation_decision(
    mode: &str,
    requested: Option<&str>,
) -> io::Result<ObjectiveReconciliationDecision> {
    match requested {
        None => Ok(if mode == "now" {
            ObjectiveReconciliationDecision::SupersedeActiveObjective
        } else {
            ObjectiveReconciliationDecision::PreserveAndQueue
        }),
        Some(raw) => {
            let decision = ObjectiveReconciliationDecision::from_wire(raw).ok_or_else(|| {
                invalid(
                    "queue reconciliation must be preserve_and_queue, supersede_active_objective, or merge_queued_followup",
                )
            })?;
            match (mode, decision) {
                ("now", ObjectiveReconciliationDecision::SupersedeActiveObjective)
                | ("seam", ObjectiveReconciliationDecision::PreserveAndQueue)
                | ("seam", ObjectiveReconciliationDecision::MergeQueuedFollowup)
                | ("message", ObjectiveReconciliationDecision::PreserveAndQueue) => Ok(decision),
                ("now", _) => Err(invalid(
                    "queue mode \"now\" supersedes the active objective and cannot use preserve_and_queue or merge_queued_followup",
                )),
                (_, ObjectiveReconciliationDecision::SupersedeActiveObjective) => Err(invalid(
                    "reconciliation \"supersede_active_objective\" requires queue mode \"now\"",
                )),
                ("message", ObjectiveReconciliationDecision::MergeQueuedFollowup) => Err(invalid(
                    "reconciliation \"merge_queued_followup\" requires queue mode \"seam\"",
                )),
                _ => Err(invalid("incompatible queue mode and reconciliation")),
            }
        }
    }
}

/// Project durable [`ObjectiveReconciliationRecord`] entries in journal order
/// from any journal row carrying `"objective_reconciliation"`.
pub(crate) fn objective_reconciliations_from_events(
    events: &[kepik_core::journal::JournalEvent],
) -> Vec<ObjectiveReconciliationRecord> {
    events
        .iter()
        .filter_map(|event| event.get("objective_reconciliation"))
        .filter_map(|value| {
            serde_json::from_value::<ObjectiveReconciliationRecord>(value.clone()).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_objective_preserves_short_text_and_bounds_utf8() {
        assert_eq!(
            summarize_objective("  Keep parser invariants intact  "),
            "Keep parser invariants intact"
        );
        let long = "é".repeat(OBJECTIVE_SUMMARY_MAX_BYTES);
        let bounded = summarize_objective(&long);
        assert!(bounded.len() <= OBJECTIVE_SUMMARY_MAX_BYTES);
        assert!(bounded.chars().all(|ch| ch == 'é'));
    }

    #[test]
    fn resolve_decision_maps_modes_and_rejects_contradictions() {
        assert_eq!(
            resolve_queue_reconciliation_decision("seam", None).unwrap(),
            ObjectiveReconciliationDecision::PreserveAndQueue
        );
        assert_eq!(
            resolve_queue_reconciliation_decision("message", None).unwrap(),
            ObjectiveReconciliationDecision::PreserveAndQueue
        );
        assert_eq!(
            resolve_queue_reconciliation_decision("now", None).unwrap(),
            ObjectiveReconciliationDecision::SupersedeActiveObjective
        );
        assert_eq!(
            resolve_queue_reconciliation_decision("seam", Some("merge_queued_followup")).unwrap(),
            ObjectiveReconciliationDecision::MergeQueuedFollowup
        );
        assert_eq!(
            ObjectiveReconciliationDecision::PreserveAndQueue.as_str(),
            "preserve_and_queue"
        );
        assert_eq!(
            ObjectiveReconciliationDecision::SupersedeActiveObjective.as_str(),
            "supersede_active_objective"
        );
        assert_eq!(
            ObjectiveReconciliationDecision::MergeQueuedFollowup.as_str(),
            "merge_queued_followup"
        );

        assert!(resolve_queue_reconciliation_decision("now", Some("preserve_and_queue")).is_err());
        assert!(
            resolve_queue_reconciliation_decision("seam", Some("supersede_active_objective"))
                .is_err()
        );
        assert!(
            resolve_queue_reconciliation_decision("message", Some("merge_queued_followup"))
                .is_err()
        );
        assert!(resolve_queue_reconciliation_decision("seam", Some("unknown")).is_err());
    }
}
