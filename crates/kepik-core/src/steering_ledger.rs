//! Pure, journal-ordered steering queue ledger (Slice A).
//!
//! This reducer rebuilds per-qid steering state from durable journal rows
//! only: the daemon's `queue_*` rows, the engine's model-visible
//! `user {steer_qid}` rows and its `steer {op:"inject"}` audit rows. It owns
//! no I/O, no clock and no live queue. The daemon projects it for attach and
//! actor start; recovery uses it to surface claims that lack model-visible
//! evidence.
//!
//! Rules:
//! - Journal row order is acceptance order. Random qids never decide FIFO.
//! - A matching steering `user` row always means `Delivered`, even when the
//!   daemon's own audit row is missing (lost notification, crash).
//! - A contradiction (reused qid, delivery after cancel, duplicate delivery,
//!   delivered text that differs from the accepted revision, revision jump,
//!   audit without delivery, …) is recorded as an issue that requires
//!   recovery. The reducer never resolves one by last-write-wins.
//! - Rows written before revisions existed count as revision 1; each legacy
//!   edit increments the revision by one.
//! - A claim (`injecting`) that is never resolved becomes `UncertainClaim`:
//!   it may or may not have reached the model, so it is neither editable nor
//!   promotable and needs an explicit operator decision.
//!
//! Slice B adds the durable seam claim: the SessionActor journals
//! `queue_claimed {qid, revision, claim_id, turn_id, seam}` as a CAS from
//! `Pending@revision` before the engine may write the steering `user` row,
//! and the `user`/`steer`/`queue_injected` rows repeat `claim_id` and
//! `revision`. A delivery that cites a different claim or revision is a
//! contradiction, never last-write-wins.

use crate::journal::JournalEvent;
use crate::native_journal::NativeEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Per-qid lifecycle state derived from the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteeringState {
    /// Accepted and editable; consumes live capacity.
    Pending,
    /// Durably claimed for delivery (today: idle promotion `injecting`),
    /// awaiting its resolving row.
    Claimed,
    /// A model-visible steering `user` row exists (or the daemon audited an
    /// injection).
    Delivered,
    Cancelled,
    /// Started a new turn through idle promotion.
    Promoted,
    Expired,
    /// A claim with no resolving row at the end of the journal: delivery is
    /// unknown and must not be retried, edited or promoted automatically.
    UncertainClaim,
}

impl SteeringState {
    /// The daemon wire vocabulary (`steer.v1`-compatible item `state`).
    pub fn wire_state(self) -> &'static str {
        match self {
            SteeringState::Pending => "queued",
            SteeringState::Claimed | SteeringState::UncertainClaim => "injecting",
            SteeringState::Delivered => "injected",
            SteeringState::Cancelled => "cancelled",
            SteeringState::Promoted => "promoted",
            SteeringState::Expired => "expired",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            SteeringState::Delivered
                | SteeringState::Cancelled
                | SteeringState::Promoted
                | SteeringState::Expired
        )
    }
}

/// One contradiction or unresolved claim that requires recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteeringIssue {
    pub qid: String,
    /// Stable, closed vocabulary (see `ISSUE_*` constants).
    pub kind: String,
    /// Journal sequence number of the row that exposed the issue.
    pub n: Option<u64>,
    pub reason: String,
}

pub const ISSUE_QID_REUSED: &str = "qid_reused";
pub const ISSUE_CQID_REUSED: &str = "cqid_reused";
pub const ISSUE_UNKNOWN_QID: &str = "unknown_qid";
pub const ISSUE_MALFORMED_ROW: &str = "malformed_queue_row";
pub const ISSUE_INVALID_TRANSITION: &str = "invalid_transition";
pub const ISSUE_REVISION_MISMATCH: &str = "revision_mismatch";
pub const ISSUE_DELIVERED_AFTER_TERMINAL: &str = "delivered_after_terminal";
pub const ISSUE_DUPLICATE_DELIVERY: &str = "duplicate_delivery";
pub const ISSUE_DELIVERED_TEXT_MISMATCH: &str = "delivered_text_mismatch";
pub const ISSUE_AUDIT_WITHOUT_USER: &str = "inject_audit_without_user";
pub const ISSUE_CLAIM_WITHOUT_USER: &str = "steering_claim_without_user";
pub const ISSUE_CLAIM_MISMATCH: &str = "steering_claim_mismatch";
pub const ISSUE_JOURNAL_ORDER: &str = "steering_journal_order";

/// The durable claim recorded by a `queue_claimed` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteeringClaim {
    pub claim_id: String,
    /// Revision that was claimed; delivery must carry the same text.
    pub revision: u64,
    pub turn_id: Option<String>,
    pub seam: Option<String>,
    /// Journal `n` of the `queue_claimed` row.
    pub n: Option<u64>,
}

/// Per-qid derived record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SteeringLedgerItem {
    pub qid: String,
    pub state: SteeringState,
    /// Starts at 1 and increments only on accepted edits.
    pub revision: u64,
    /// Queue mode recorded at acceptance; `None` for legacy rows.
    pub mode: Option<String>,
    /// Text of the current revision (or the delivered text for an item known
    /// only from its `user` row).
    pub text: String,
    /// Journal `n` of the first row that introduced this qid.
    pub accepted_n: Option<u64>,
    /// Journal `n` of the model-visible steering `user` row, if any.
    pub delivered_user_n: Option<u64>,
    /// Latest daemon queue row payload (without `n`/`ts`/`kind`), for
    /// projection of fields the ledger does not interpret. Empty for an item
    /// known only from engine rows.
    pub record: Map<String, Value>,
    /// True when an issue was recorded for this qid.
    pub contradicted: bool,
    /// Durable seam claim (`queue_claimed`), if any.
    #[serde(default)]
    pub claim: Option<SteeringClaim>,
}

/// A journal row as the reducer sees it.
#[derive(Debug, Clone, Copy)]
pub struct LedgerRow<'a> {
    pub kind: &'a str,
    pub n: Option<u64>,
    pub fields: &'a Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SteeringLedger {
    items: Vec<SteeringLedgerItem>,
    issues: Vec<SteeringIssue>,
}

impl SteeringLedger {
    pub fn from_journal_events(events: &[JournalEvent]) -> Self {
        Self::from_rows(events.iter().filter_map(|event| {
            Some(LedgerRow {
                kind: event.kind()?,
                n: event.n(),
                fields: &event.fields,
            })
        }))
    }

    pub fn from_native_events(events: &[NativeEvent]) -> Self {
        Self::from_rows(events.iter().map(|event| LedgerRow {
            kind: &event.kind,
            n: Some(event.seq),
            fields: &event.payload,
        }))
    }

    pub fn from_rows<'a>(rows: impl IntoIterator<Item = LedgerRow<'a>>) -> Self {
        let mut reducer = Reducer::default();
        for row in rows {
            reducer.apply(row);
        }
        reducer.finish()
    }

    /// Items in acceptance (journal) order, including terminal history.
    pub fn items(&self) -> &[SteeringLedgerItem] {
        &self.items
    }

    pub fn get(&self, qid: &str) -> Option<&SteeringLedgerItem> {
        self.items.iter().find(|item| item.qid == qid)
    }

    pub fn issues(&self) -> &[SteeringIssue] {
        &self.issues
    }

    /// Pending items only: terminal history and claims never consume live
    /// queue capacity.
    pub fn live_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.state == SteeringState::Pending)
            .count()
    }

    pub fn requires_recovery(&self) -> bool {
        !self.issues.is_empty()
    }

    // ------------------------------------------------------------------
    // H4a — pure mutation validation substrate. Every steering mutation must
    // check these against the ledger FIRST, and never against an in-memory
    // queue. Oracle: `kern/engine/steer.py` (frozen); refusals come from
    // `crate::steering_validation::SteerRefusal` with closed tokens.
    // ------------------------------------------------------------------

    /// Refuse BEFORE acceptation (oracle `steer_queue` :524-599). `queue_full`
    /// at 8 live (every non-terminal item occupies a live slot, exactly like
    /// the oracle's `live = [it for it in self._steer if it.state not in
    /// TERMINAL_STATES]` :580), `text_too_large` > 64 KiB, `empty_text`, and a
    /// durable claim awaiting resolution. A refusal is pure: nothing is armed.
    pub fn validate_enqueue(
        &self,
        text_bytes: usize,
    ) -> Result<(), crate::steering_validation::SteerRefusal> {
        self.validate_enqueue_bytes(text_bytes)
    }

    /// Validate a caller's actual payload, including UTF-8 byte length and
    /// control characters. New callers should prefer this over the legacy
    /// byte-count compatibility method above.
    pub fn validate_enqueue_text(
        &self,
        text: &str,
    ) -> Result<(), crate::steering_validation::SteerRefusal> {
        use crate::steering_validation::{self as sv, SteerRefusal};
        let live = self
            .items
            .iter()
            .filter(|item| !item.state.is_terminal())
            .count();
        if live >= sv::QUEUE_MAX_DEFAULT {
            return Err(SteerRefusal {
                reason: sv::REASON_QUEUE_FULL,
                detail: sv::DETAIL_QUEUE_AT_MAX,
            });
        }
        sv::validate_text(text)
    }

    fn validate_enqueue_bytes(
        &self,
        text_bytes: usize,
    ) -> Result<(), crate::steering_validation::SteerRefusal> {
        use crate::steering_validation::{self as sv, SteerRefusal, TEXT_MAX_BYTES};
        let live = self
            .items
            .iter()
            .filter(|item| !item.state.is_terminal())
            .count();
        if live >= sv::QUEUE_MAX_DEFAULT {
            return Err(SteerRefusal {
                reason: sv::REASON_QUEUE_FULL,
                detail: sv::DETAIL_QUEUE_AT_MAX,
            });
        }
        if text_bytes > TEXT_MAX_BYTES {
            return Err(SteerRefusal {
                reason: sv::REASON_TEXT_TOO_LARGE,
                detail: sv::DETAIL_TEXT_OVER_BOUND,
            });
        }
        if text_bytes == 0 {
            return Err(SteerRefusal {
                reason: sv::REASON_EMPTY_TEXT,
                detail: sv::DETAIL_TEXT_EMPTY_OR_BLANK,
            });
        }
        Ok(())
    }

    /// Edit only while `queued`, only user provenance (oracle `steer_edit`
    /// :601-646; agent-queued items refuse with `not_yours_to_edit`, cancel
    /// stays allowed because it rewrites nothing). After the claim the edit is
    /// an explicit `too_late` (never silent, oracle `_steer_live_or_refuse`
    /// :703). Returns the row at its current revision; the caller journals
    /// `queue_updated` at `revision + 1`, and the reducer is the site of truth
    /// for the increment.
    pub fn validate_edit(
        &self,
        qid: &str,
        queued_by: &str,
    ) -> Result<&SteeringLedgerItem, crate::steering_validation::SteerRefusal> {
        use crate::steering_validation::{self as sv, SteerRefusal};
        let Some(item) = self.get(qid) else {
            return Err(SteerRefusal {
                reason: sv::REASON_UNKNOWN_QID,
                detail: sv::DETAIL_QID_NOT_FOUND,
            });
        };
        if item.state != SteeringState::Pending {
            return Err(SteerRefusal {
                reason: sv::REASON_TOO_LATE,
                detail: sv::too_late_detail(item.state),
            });
        }
        // G5-C35: an item queued by an AGENT is never editable — rewriting it
        // would leave `queued_by:"agent"` carrying a human text, the provenance
        // lie R-H4 forbids. The daemon's human rows carry `queued_by:"client"`
        // (a client surface IS the operator); rows without the field predate
        // the provenance amendment and default to the operator.
        let provenance = item
            .record
            .get("queued_by")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("user");
        let caller_is_operator = matches!(queued_by, "user" | "client");
        if !caller_is_operator || provenance == "agent" {
            return Err(SteerRefusal {
                reason: sv::REASON_NOT_YOURS_TO_EDIT,
                detail: sv::DETAIL_PROVENANCE_NOT_USER,
            });
        }
        Ok(item)
    }

    /// Cancel while `queued` is always allowed (the operator owns the session,
    /// G4 §7.1; a cancel rewrites nothing). After the claim — including on an
    /// `UncertainClaim`, which must never be silently re-queued — the cancel is
    /// an explicit `too_late` (oracle :648-662 and the recovery twin at
    /// engine/recovery.rs).
    pub fn validate_cancel(
        &self,
        qid: &str,
    ) -> Result<(), crate::steering_validation::SteerRefusal> {
        use crate::steering_validation::{self as sv, SteerRefusal};
        let Some(item) = self.get(qid) else {
            return Err(SteerRefusal {
                reason: sv::REASON_UNKNOWN_QID,
                detail: sv::DETAIL_QID_NOT_FOUND,
            });
        };
        if item.state != SteeringState::Pending {
            return Err(SteerRefusal {
                reason: sv::REASON_TOO_LATE,
                detail: sv::too_late_detail(item.state),
            });
        }
        Ok(())
    }

    /// The pending items in journal-acceptance order. The ledger itself is the
    /// FIFO derival: `items` is built in acceptance order, and this filters to
    /// the live `Pending` items, so a crash-rebuilt queue replays in exactly
    /// the order the messages were accepted (oracle `_steer_replay` :834).
    pub fn pending_in_acceptance_order(&self) -> Vec<&SteeringLedgerItem> {
        self.items
            .iter()
            .filter(|item| item.state == SteeringState::Pending)
            .collect()
    }
}

#[derive(Default)]
struct Reducer {
    order: Vec<String>,
    items: BTreeMap<String, SteeringLedgerItem>,
    issues: Vec<SteeringIssue>,
    /// Journal `n` of the row that made each qid `Claimed`.
    claim_n: BTreeMap<String, Option<u64>>,
    claim_owners: BTreeMap<String, String>,
    submission_owners: BTreeMap<String, String>,
    last_n: Option<u64>,
}

fn strip_meta(fields: &Map<String, Value>) -> Map<String, Value> {
    fields
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "n" | "ts" | "kind"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn str_field<'a>(fields: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    fields.get(key).and_then(Value::as_str)
}

impl Reducer {
    fn issue(&mut self, qid: &str, kind: &str, n: Option<u64>, reason: impl Into<String>) {
        if let Some(item) = self.items.get_mut(qid) {
            item.contradicted = true;
        }
        self.issues.push(SteeringIssue {
            qid: qid.to_owned(),
            kind: kind.to_owned(),
            n,
            reason: reason.into(),
        });
    }

    fn apply(&mut self, row: LedgerRow<'_>) {
        if let Some(n) = row.n {
            if self.last_n.is_some_and(|last| n <= last) {
                let qid = str_field(row.fields, "qid")
                    .or_else(|| str_field(row.fields, "steer_qid"))
                    .unwrap_or_default();
                self.issue(
                    qid,
                    ISSUE_JOURNAL_ORDER,
                    row.n,
                    "journal sequence is not strictly increasing",
                );
            }
            self.last_n = Some(self.last_n.map_or(n, |last| last.max(n)));
        }
        // Keep reducing physical row order. Even a malformed journal can
        // contain model-visible delivery evidence that must not be retried.
        match row.kind {
            "queue_added" | "queue_updated" | "queue_injected" | "queue_cancelled" => {
                self.apply_queue_row(row)
            }
            "queue_claimed" => self.apply_claim(row),
            "user" => self.apply_user(row),
            "steer" if str_field(row.fields, "op") == Some("inject") => self.apply_audit(row),
            _ => {}
        }
    }

    fn apply_queue_row(&mut self, row: LedgerRow<'_>) {
        let Some(qid) = str_field(row.fields, "qid").filter(|qid| !qid.is_empty()) else {
            self.issues.push(SteeringIssue {
                qid: String::new(),
                kind: ISSUE_MALFORMED_ROW.into(),
                n: row.n,
                reason: format!("{} row has no qid", row.kind),
            });
            return;
        };
        let qid = qid.to_owned();
        let row_revision = row.fields.get("revision").and_then(Value::as_u64);
        // A present-but-non-integer `revision` is a malformed guard, never a
        // legacy row: it must be a contradiction, not silently tolerated.
        let revision_malformed = row.fields.contains_key("revision") && row_revision.is_none();
        let row_state = str_field(row.fields, "state");
        let record = strip_meta(row.fields);

        if row.kind == "queue_added" {
            if self.items.contains_key(&qid) {
                self.issue(
                    &qid,
                    ISSUE_QID_REUSED,
                    row.n,
                    "queue_added for a qid the journal already knows",
                );
                return;
            }
            // A submission (client) id is the idempotence key: a second
            // `queue_added` with the same cqid under a different qid means a
            // retry was accepted twice, which must never yield two items.
            if let Some(cqid) = str_field(row.fields, "cqid").filter(|cqid| !cqid.is_empty()) {
                if let Some(owner) = self.submission_owners.get(cqid) {
                    self.issue(
                        &qid,
                        ISSUE_CQID_REUSED,
                        row.n,
                        format!("cqid {cqid} already belongs to {owner}"),
                    );
                    return;
                }
                self.submission_owners.insert(cqid.to_owned(), qid.clone());
            }
            let revision = row_revision.unwrap_or(1);
            self.order.push(qid.clone());
            self.items.insert(
                qid.clone(),
                SteeringLedgerItem {
                    qid: qid.clone(),
                    state: SteeringState::Pending,
                    revision,
                    mode: str_field(row.fields, "mode").map(str::to_owned),
                    text: str_field(row.fields, "text").unwrap_or_default().to_owned(),
                    accepted_n: row.n,
                    delivered_user_n: None,
                    record,
                    contradicted: false,
                    claim: None,
                },
            );
            if revision_malformed {
                self.issue(
                    &qid,
                    ISSUE_REVISION_MISMATCH,
                    row.n,
                    "queue_added carries a non-integer revision",
                );
            } else if revision != 1 {
                self.issue(
                    &qid,
                    ISSUE_REVISION_MISMATCH,
                    row.n,
                    format!("queue_added starts at revision {revision}, expected 1"),
                );
            }
            return;
        }

        let Some(current) = self.items.get(&qid).map(|item| (item.state, item.revision)) else {
            self.issues.push(SteeringIssue {
                qid: qid.clone(),
                kind: ISSUE_UNKNOWN_QID.into(),
                n: row.n,
                reason: format!("{} for a qid that was never added", row.kind),
            });
            return;
        };
        let (state, revision) = current;
        if revision_malformed {
            self.issue(
                &qid,
                ISSUE_REVISION_MISMATCH,
                row.n,
                format!("{} carries a non-integer revision", row.kind),
            );
            return;
        }

        // Decide the target transition from the row kind and recorded state.
        let target = match (row.kind, row_state) {
            ("queue_cancelled", _) | (_, Some("cancelled")) => SteeringState::Cancelled,
            ("queue_updated", Some("queued")) => SteeringState::Pending,
            ("queue_updated", Some("injecting")) => SteeringState::Claimed,
            (_, Some("expired")) => SteeringState::Expired,
            ("queue_injected", Some("promoted")) => SteeringState::Promoted,
            ("queue_injected", Some("injected")) => SteeringState::Delivered,
            _ => {
                self.issue(
                    &qid,
                    ISSUE_MALFORMED_ROW,
                    row.n,
                    format!("{} with unrecognized state {:?}", row.kind, row_state),
                );
                return;
            }
        };

        let edit = state == SteeringState::Pending && target == SteeringState::Pending;
        let expected_revision = if edit {
            revision.saturating_add(1)
        } else {
            revision
        };
        if let Some(row_revision) = row_revision {
            if row_revision != expected_revision {
                self.issue(
                    &qid,
                    ISSUE_REVISION_MISMATCH,
                    row.n,
                    format!(
                        "{} carries revision {row_revision}, expected {expected_revision}",
                        row.kind
                    ),
                );
                return;
            }
        }

        if let Some(row_claim) = str_field(row.fields, "claim_id") {
            let known = self.items[&qid]
                .claim
                .as_ref()
                .map(|claim| claim.claim_id.as_str());
            if known != Some(row_claim) {
                self.issue(
                    &qid,
                    ISSUE_CLAIM_MISMATCH,
                    row.n,
                    format!(
                        "{} cites claim {row_claim}, journal has {known:?}",
                        row.kind
                    ),
                );
                return;
            }
        }
        if target == SteeringState::Delivered
            && self.items[&qid].claim.is_some()
            && self.items[&qid].delivered_user_n.is_none()
        {
            self.issue(
                &qid,
                ISSUE_AUDIT_WITHOUT_USER,
                row.n,
                "queue_injected cannot resolve a durable claim without a preceding user row",
            );
            return;
        }
        let allowed = match (state, target) {
            (SteeringState::Pending, SteeringState::Pending)
            | (SteeringState::Pending, SteeringState::Cancelled)
            | (SteeringState::Pending, SteeringState::Claimed)
            | (SteeringState::Pending, SteeringState::Expired)
            // Legacy promotion rows predate the durable `injecting` claim.
            | (SteeringState::Pending, SteeringState::Promoted)
            | (SteeringState::Pending, SteeringState::Delivered)
            | (SteeringState::Claimed, SteeringState::Promoted)
            | (SteeringState::Claimed, SteeringState::Expired)
            | (SteeringState::Claimed, SteeringState::Delivered) => true,
            // The daemon audit after an engine `user` row is idempotent.
            (SteeringState::Delivered, SteeringState::Delivered) => true,
            _ => false,
        };
        if !allowed {
            self.issue(
                &qid,
                ISSUE_INVALID_TRANSITION,
                row.n,
                format!("{} cannot move {:?} to {:?}", row.kind, state, target),
            );
            return;
        }
        let item = self.items.get_mut(&qid).expect("item checked above");
        if edit {
            item.revision = expected_revision;
            if let Some(text) = str_field(row.fields, "text") {
                item.text = text.to_owned();
            }
        }
        // Keep the delivery `seam`/`event_n` the daemon recorded, but never
        // let an audit row replace the state derived from the user row.
        item.record = record;
        item.state = target;
        if target == SteeringState::Claimed {
            self.claim_n.insert(qid, row.n);
        }
    }

    /// `queue_claimed`: CAS `Pending@revision -> Claimed`.
    fn apply_claim(&mut self, row: LedgerRow<'_>) {
        let Some(qid) = str_field(row.fields, "qid").filter(|qid| !qid.is_empty()) else {
            self.issues.push(SteeringIssue {
                qid: String::new(),
                kind: ISSUE_MALFORMED_ROW.into(),
                n: row.n,
                reason: "queue_claimed row has no qid".into(),
            });
            return;
        };
        let qid = qid.to_owned();
        let Some((state, revision)) = self.items.get(&qid).map(|item| (item.state, item.revision))
        else {
            self.issues.push(SteeringIssue {
                qid: qid.clone(),
                kind: ISSUE_UNKNOWN_QID.into(),
                n: row.n,
                reason: "queue_claimed for a qid that was never added".into(),
            });
            return;
        };
        let (Some(claim_id), Some(row_revision)) = (
            str_field(row.fields, "claim_id").filter(|id| !id.is_empty()),
            row.fields.get("revision").and_then(Value::as_u64),
        ) else {
            self.issue(
                &qid,
                ISSUE_MALFORMED_ROW,
                row.n,
                "queue_claimed requires claim_id and revision",
            );
            return;
        };
        if state != SteeringState::Pending {
            self.issue(
                &qid,
                ISSUE_INVALID_TRANSITION,
                row.n,
                format!("queue_claimed cannot claim an item that is {state:?}"),
            );
            return;
        }
        if row_revision != revision {
            self.issue(
                &qid,
                ISSUE_REVISION_MISMATCH,
                row.n,
                format!("queue_claimed claims revision {row_revision}, current is {revision}"),
            );
            return;
        }
        if let Some(owner) = self.claim_owners.get(claim_id) {
            self.issue(
                &qid,
                ISSUE_CLAIM_MISMATCH,
                row.n,
                format!("claim identity {claim_id} already belongs to {owner}"),
            );
            return;
        }
        self.claim_owners.insert(claim_id.to_owned(), qid.clone());
        let claim = SteeringClaim {
            claim_id: claim_id.to_owned(),
            revision,
            turn_id: str_field(row.fields, "turn_id").map(str::to_owned),
            seam: str_field(row.fields, "seam").map(str::to_owned),
            n: row.n,
        };
        let record = strip_meta(row.fields);
        let item = self.items.get_mut(&qid).expect("item checked above");
        item.state = SteeringState::Claimed;
        item.claim = Some(claim);
        item.record = record;
        self.claim_n.insert(qid, row.n);
    }

    fn apply_user(&mut self, row: LedgerRow<'_>) {
        let Some(qid) = str_field(row.fields, "steer_qid").filter(|qid| !qid.is_empty()) else {
            return;
        };
        let qid = qid.to_owned();
        let text = str_field(row.fields, "text").unwrap_or_default().to_owned();
        let Some(item) = self.items.get(&qid) else {
            // Delivered without any daemon queue record (legacy or lost
            // audit). The model-visible row alone proves delivery.
            self.order.push(qid.clone());
            self.items.insert(
                qid.clone(),
                SteeringLedgerItem {
                    qid,
                    state: SteeringState::Delivered,
                    revision: 1,
                    mode: None,
                    text,
                    accepted_n: row.n,
                    delivered_user_n: row.n,
                    record: Map::new(),
                    contradicted: false,
                    claim: None,
                },
            );
            return;
        };
        let (state, current_text, already) = (item.state, item.text.clone(), item.delivered_user_n);
        let known_claim = item.claim.clone();
        let daemon_recorded = !item.record.is_empty();
        let revision = item.revision;
        if let Some(claim) = &known_claim {
            if !row.fields.contains_key("steer_claim_id") {
                self.issue(
                    &qid,
                    ISSUE_CLAIM_MISMATCH,
                    row.n,
                    "steering user row omits the durable claim identity",
                );
            }
            if row
                .fields
                .get("steer_revision")
                .and_then(Value::as_u64)
                .is_none()
            {
                self.issue(
                    &qid,
                    ISSUE_REVISION_MISMATCH,
                    row.n,
                    "steering user row omits a valid durable claim revision",
                );
            }
            if claim
                .turn_id
                .as_deref()
                .is_some_and(|turn| str_field(row.fields, "turn_id") != Some(turn))
            {
                self.issue(
                    &qid,
                    ISSUE_CLAIM_MISMATCH,
                    row.n,
                    "steering user row does not match the claimed turn",
                );
            }
        }
        match state {
            SteeringState::Pending | SteeringState::Claimed | SteeringState::UncertainClaim => {}
            SteeringState::Delivered if already.is_none() => {}
            SteeringState::Delivered => {
                self.issue(
                    &qid,
                    ISSUE_DUPLICATE_DELIVERY,
                    row.n,
                    "a second model-visible steering user row for one qid",
                );
            }
            SteeringState::Cancelled | SteeringState::Promoted | SteeringState::Expired => {
                self.issue(
                    &qid,
                    ISSUE_DELIVERED_AFTER_TERMINAL,
                    row.n,
                    format!("steering user row after the item was {state:?}"),
                );
            }
        }
        if let Some(row_claim) = str_field(row.fields, "steer_claim_id") {
            match &known_claim {
                Some(claim) if claim.claim_id == row_claim => {}
                Some(claim) => self.issue(
                    &qid,
                    ISSUE_CLAIM_MISMATCH,
                    row.n,
                    format!(
                        "steering user row cites claim {row_claim}, journal claimed {}",
                        claim.claim_id
                    ),
                ),
                // The daemon queued this qid but never journaled the claim the
                // engine says it consumed.
                None if daemon_recorded => self.issue(
                    &qid,
                    ISSUE_CLAIM_MISMATCH,
                    row.n,
                    format!("steering user row cites claim {row_claim} that was never journaled"),
                ),
                None => {}
            }
        }
        if let Some(row_revision) = row.fields.get("steer_revision").and_then(Value::as_u64) {
            if daemon_recorded && row_revision != revision {
                self.issue(
                    &qid,
                    ISSUE_REVISION_MISMATCH,
                    row.n,
                    format!(
                        "steering user row delivers revision {row_revision}, expected {revision}"
                    ),
                );
            }
        }
        if text != current_text {
            self.issue(
                &qid,
                ISSUE_DELIVERED_TEXT_MISMATCH,
                row.n,
                "delivered text differs from the accepted revision",
            );
        }
        // A matching user row always means Delivered.
        let item = self.items.get_mut(&qid).expect("item checked above");
        item.state = SteeringState::Delivered;
        if item.delivered_user_n.is_none() {
            item.delivered_user_n = row.n;
        }
        item.text = text;
    }

    fn apply_audit(&mut self, row: LedgerRow<'_>) {
        let Some(qid) = str_field(row.fields, "qid") else {
            return;
        };
        let delivered = self
            .items
            .get(qid)
            .is_some_and(|item| item.delivered_user_n.is_some());
        if let Some(row_claim) = str_field(row.fields, "claim_id") {
            let known = self
                .items
                .get(qid)
                .and_then(|item| item.claim.as_ref())
                .map(|claim| claim.claim_id.clone());
            if delivered && known.as_deref().is_some_and(|known| known != row_claim) {
                let qid = qid.to_owned();
                self.issue(
                    &qid,
                    ISSUE_CLAIM_MISMATCH,
                    row.n,
                    format!("steer audit cites claim {row_claim}, journal claimed {known:?}"),
                );
                return;
            }
        }
        if delivered {
            if let Some(row_revision) = row.fields.get("revision").and_then(Value::as_u64) {
                let expected = self.items.get(qid).map(|item| item.revision);
                if expected != Some(row_revision) {
                    let qid = qid.to_owned();
                    self.issue(
                        &qid,
                        ISSUE_REVISION_MISMATCH,
                        row.n,
                        format!(
                            "steer audit carries revision {row_revision}, expected {expected:?}"
                        ),
                    );
                    return;
                }
            } else if self
                .items
                .get(qid)
                .and_then(|item| item.claim.as_ref())
                .is_some()
            {
                let qid = qid.to_owned();
                self.issue(
                    &qid,
                    ISSUE_REVISION_MISMATCH,
                    row.n,
                    "steer audit omits the durable claim revision",
                );
                return;
            }
        }
        if !delivered {
            let qid = qid.to_owned();
            self.issue(
                &qid,
                ISSUE_AUDIT_WITHOUT_USER,
                row.n,
                "steer inject audit without a preceding model-visible user row",
            );
        }
    }

    fn finish(mut self) -> SteeringLedger {
        let claimed = self
            .order
            .iter()
            .filter(|qid| {
                self.items
                    .get(*qid)
                    .is_some_and(|item| item.state == SteeringState::Claimed)
            })
            .cloned()
            .collect::<Vec<_>>();
        for qid in claimed {
            let n = self.claim_n.get(&qid).copied().flatten();
            if let Some(item) = self.items.get_mut(&qid) {
                item.state = SteeringState::UncertainClaim;
            }
            self.issue(
                &qid,
                ISSUE_CLAIM_WITHOUT_USER,
                n,
                "durable steering claim has no resolving delivery, promotion or expiry row",
            );
        }
        let items = self
            .order
            .iter()
            .filter_map(|qid| self.items.remove(qid))
            .collect();
        SteeringLedger {
            items,
            issues: self.issues,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows(events: &[(&str, Value)]) -> Vec<JournalEvent> {
        events
            .iter()
            .enumerate()
            .map(|(index, (kind, fields))| {
                let mut map = fields.as_object().cloned().unwrap_or_default();
                map.insert("kind".into(), json!(kind));
                map.insert("n".into(), json!(index as u64 + 1));
                JournalEvent { fields: map }
            })
            .collect()
    }

    fn added(qid: &str, text: &str) -> (&'static str, Value) {
        (
            "queue_added",
            json!({"qid": qid, "cqid": qid, "text": text, "state": "queued"}),
        )
    }

    fn ledger(events: &[(&str, Value)]) -> SteeringLedger {
        SteeringLedger::from_journal_events(&rows(events))
    }

    fn kinds(ledger: &SteeringLedger) -> Vec<&str> {
        ledger
            .issues()
            .iter()
            .map(|issue| issue.kind.as_str())
            .collect()
    }

    #[test]
    fn acceptance_order_is_journal_order_not_qid_order() {
        let ledger = ledger(&[
            added("q_zulu", "z"),
            added("q_alpha", "a"),
            added("q_mike", "m"),
        ]);
        let order = ledger
            .items()
            .iter()
            .map(|item| item.qid.as_str())
            .collect::<Vec<_>>();
        assert_eq!(order, vec!["q_zulu", "q_alpha", "q_mike"]);
        assert_eq!(ledger.live_count(), 3);
        assert!(!ledger.requires_recovery());
    }

    #[test]
    fn legacy_rows_start_at_revision_one_and_edits_increment() {
        let ledger = ledger(&[
            added("q1", "one"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"two","state":"queued"}),
            ),
            (
                "queue_updated",
                json!({"qid":"q1","text":"three","state":"queued","revision":3}),
            ),
        ]);
        let item = ledger.get("q1").unwrap();
        assert_eq!(item.revision, 3);
        assert_eq!(item.text, "three");
        assert_eq!(item.state, SteeringState::Pending);
        assert!(!ledger.requires_recovery());
    }

    #[test]
    fn revision_jump_is_a_contradiction_not_last_write_wins() {
        let ledger = ledger(&[
            added("q1", "one"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"skipped","state":"queued","revision":5}),
            ),
        ]);
        assert_eq!(kinds(&ledger), vec![ISSUE_REVISION_MISMATCH]);
        let item = ledger.get("q1").unwrap();
        assert_eq!(item.text, "one");
        assert_eq!(item.revision, 1);
        assert!(item.contradicted);
    }

    #[test]
    fn reused_qid_requires_recovery_and_keeps_the_first_item() {
        let ledger = ledger(&[added("q1", "first"), added("q1", "second")]);
        assert_eq!(kinds(&ledger), vec![ISSUE_QID_REUSED]);
        assert_eq!(ledger.items().len(), 1);
        assert_eq!(ledger.get("q1").unwrap().text, "first");
        assert!(ledger.requires_recovery());
    }

    #[test]
    fn matching_user_row_means_delivered_without_any_audit() {
        let ledger = ledger(&[
            added("q1", "steer"),
            (
                "user",
                json!({"text":"steer","steer":true,"steer_qid":"q1"}),
            ),
        ]);
        let item = ledger.get("q1").unwrap();
        assert_eq!(item.state, SteeringState::Delivered);
        assert_eq!(item.delivered_user_n, Some(2));
        assert!(!ledger.requires_recovery());
        assert_eq!(ledger.live_count(), 0);
    }

    #[test]
    fn user_without_any_queue_record_is_delivered() {
        let ledger = ledger(&[(
            "user",
            json!({"text":"legacy","steer":true,"steer_qid":"q_py"}),
        )]);
        assert_eq!(ledger.get("q_py").unwrap().state, SteeringState::Delivered);
        assert!(!ledger.requires_recovery());
    }

    #[test]
    fn audit_after_user_is_idempotent_but_audit_without_user_is_flagged() {
        let ok = ledger(&[
            added("q1", "s"),
            ("user", json!({"text":"s","steer_qid":"q1"})),
            ("steer", json!({"op":"inject","qid":"q1","seam":"A"})),
            (
                "queue_injected",
                json!({"qid":"q1","text":"s","state":"injected","seam":"A"}),
            ),
        ]);
        assert!(!ok.requires_recovery(), "{:?}", ok.issues());
        assert_eq!(ok.get("q1").unwrap().state, SteeringState::Delivered);

        let bad = ledger(&[
            added("q1", "s"),
            ("steer", json!({"op":"inject","qid":"q1","seam":"A"})),
        ]);
        assert_eq!(kinds(&bad), vec![ISSUE_AUDIT_WITHOUT_USER]);
    }

    #[test]
    fn claim_without_user_becomes_uncertain_and_requires_recovery() {
        let ledger = ledger(&[
            added("q1", "promote me"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"promote me","state":"injecting","seam":"idle"}),
            ),
        ]);
        let item = ledger.get("q1").unwrap();
        assert_eq!(item.state, SteeringState::UncertainClaim);
        assert_eq!(item.state.wire_state(), "injecting");
        assert_eq!(kinds(&ledger), vec![ISSUE_CLAIM_WITHOUT_USER]);
        assert_eq!(ledger.live_count(), 0);
    }

    #[test]
    fn resolved_promotion_claim_is_terminal_history() {
        let ledger = ledger(&[
            added("q1", "p"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"p","state":"injecting","seam":"idle"}),
            ),
            (
                "queue_injected",
                json!({"qid":"q1","text":"p","state":"promoted"}),
            ),
            added("q2", "e"),
            (
                "queue_updated",
                json!({"qid":"q2","text":"e","state":"injecting","seam":"idle"}),
            ),
            (
                "queue_updated",
                json!({"qid":"q2","text":"e","state":"expired","reason":"promote_failed"}),
            ),
        ]);
        assert!(!ledger.requires_recovery(), "{:?}", ledger.issues());
        assert_eq!(ledger.get("q1").unwrap().state, SteeringState::Promoted);
        assert_eq!(ledger.get("q2").unwrap().state, SteeringState::Expired);
        assert_eq!(ledger.live_count(), 0);
    }

    #[test]
    fn delivery_after_cancel_is_delivered_and_flagged() {
        let ledger = ledger(&[
            added("q1", "cancelled text"),
            (
                "queue_cancelled",
                json!({"qid":"q1","text":"cancelled text","state":"cancelled","reason":"user"}),
            ),
            ("user", json!({"text":"cancelled text","steer_qid":"q1"})),
        ]);
        assert_eq!(ledger.get("q1").unwrap().state, SteeringState::Delivered);
        assert_eq!(kinds(&ledger), vec![ISSUE_DELIVERED_AFTER_TERMINAL]);
    }

    #[test]
    fn delivered_text_that_differs_from_the_accepted_edit_is_flagged() {
        let ledger = ledger(&[
            added("q1", "original"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"replacement","state":"queued","revision":2}),
            ),
            ("user", json!({"text":"original","steer_qid":"q1"})),
        ]);
        assert_eq!(kinds(&ledger), vec![ISSUE_DELIVERED_TEXT_MISMATCH]);
        let item = ledger.get("q1").unwrap();
        assert_eq!(item.state, SteeringState::Delivered);
        assert_eq!(item.text, "original", "the model saw the original text");
    }

    #[test]
    fn duplicate_delivery_and_invalid_transitions_are_flagged() {
        let ledger = ledger(&[
            added("q1", "s"),
            ("user", json!({"text":"s","steer_qid":"q1"})),
            ("user", json!({"text":"s","steer_qid":"q1"})),
            added("q2", "t"),
            (
                "queue_cancelled",
                json!({"qid":"q2","text":"t","state":"cancelled"}),
            ),
            (
                "queue_updated",
                json!({"qid":"q2","text":"edit after cancel","state":"queued"}),
            ),
            (
                "queue_updated",
                json!({"qid":"q_missing","text":"x","state":"queued"}),
            ),
        ]);
        assert_eq!(
            kinds(&ledger),
            vec![
                ISSUE_DUPLICATE_DELIVERY,
                ISSUE_INVALID_TRANSITION,
                ISSUE_UNKNOWN_QID
            ]
        );
        assert_eq!(ledger.get("q2").unwrap().state, SteeringState::Cancelled);
        assert_eq!(ledger.get("q2").unwrap().text, "t");
    }

    #[test]
    fn modes_are_recorded_and_live_count_is_pending_only() {
        let ledger = ledger(&[
            (
                "queue_added",
                json!({"qid":"q1","text":"a","state":"queued","mode":"now","revision":1}),
            ),
            added("q2", "b"),
            ("user", json!({"text":"b","steer_qid":"q2"})),
        ]);
        assert_eq!(ledger.get("q1").unwrap().mode.as_deref(), Some("now"));
        assert_eq!(ledger.get("q2").unwrap().mode, None);
        assert_eq!(ledger.live_count(), 1);
    }

    fn claimed(qid: &str, revision: u64, claim_id: &str) -> (&'static str, Value) {
        (
            "queue_claimed",
            json!({"qid": qid, "text": "ignored", "state": "injecting", "seam": "A",
                   "revision": revision, "claim_id": claim_id, "turn_id": "t1"}),
        )
    }

    fn steer_user(qid: &str, text: &str, revision: u64, claim_id: &str) -> (&'static str, Value) {
        (
            "user",
            json!({"text": text, "steer": true, "steer_qid": qid,
                   "steer_claim_id": claim_id, "steer_revision": revision, "turn_id": "t1"}),
        )
    }

    #[test]
    fn durable_claim_then_matching_user_is_delivered_without_issues() {
        let ledger = ledger(&[
            added("q1", "one"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"two","state":"queued","revision":2}),
            ),
            claimed("q1", 2, "c1"),
            steer_user("q1", "two", 2, "c1"),
            (
                "steer",
                json!({"op":"inject","qid":"q1","claim_id":"c1","revision":2,"seam":"A"}),
            ),
            (
                "queue_injected",
                json!({"qid":"q1","text":"two","state":"injected","seam":"A","claim_id":"c1","revision":2}),
            ),
        ]);
        assert!(!ledger.requires_recovery(), "{:?}", ledger.issues());
        let item = ledger.get("q1").unwrap();
        assert_eq!(item.state, SteeringState::Delivered);
        assert_eq!(item.claim.as_ref().unwrap().claim_id, "c1");
        assert_eq!(item.claim.as_ref().unwrap().revision, 2);
        assert_eq!(item.delivered_user_n, Some(4));
    }

    #[test]
    fn durable_claim_without_user_is_uncertain_and_blocks_live_capacity() {
        let ledger = ledger(&[added("q1", "one"), claimed("q1", 1, "c1")]);
        let item = ledger.get("q1").unwrap();
        assert_eq!(item.state, SteeringState::UncertainClaim);
        assert_eq!(item.state.wire_state(), "injecting");
        assert_eq!(kinds(&ledger), vec![ISSUE_CLAIM_WITHOUT_USER]);
        assert_eq!(ledger.issues()[0].n, Some(2));
    }

    #[test]
    fn claim_is_a_cas_on_pending_at_the_current_revision() {
        let stale = ledger(&[
            added("q1", "one"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"two","state":"queued","revision":2}),
            ),
            claimed("q1", 1, "c1"),
        ]);
        assert_eq!(kinds(&stale), vec![ISSUE_REVISION_MISMATCH]);
        assert_eq!(stale.get("q1").unwrap().state, SteeringState::Pending);

        let cancelled = ledger(&[
            added("q1", "one"),
            (
                "queue_cancelled",
                json!({"qid":"q1","text":"one","state":"cancelled","reason":"user"}),
            ),
            claimed("q1", 1, "c1"),
        ]);
        assert_eq!(kinds(&cancelled), vec![ISSUE_INVALID_TRANSITION]);
        assert_eq!(cancelled.get("q1").unwrap().state, SteeringState::Cancelled);

        let double = ledger(&[
            added("q1", "one"),
            claimed("q1", 1, "c1"),
            claimed("q1", 1, "c2"),
            steer_user("q1", "one", 1, "c1"),
        ]);
        assert_eq!(kinds(&double), vec![ISSUE_INVALID_TRANSITION]);
        assert_eq!(
            double.get("q1").unwrap().claim.as_ref().unwrap().claim_id,
            "c1"
        );
    }

    #[test]
    fn edit_or_cancel_after_a_durable_claim_is_a_contradiction() {
        let ledger = ledger(&[
            added("q1", "one"),
            claimed("q1", 1, "c1"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"late edit","state":"queued","revision":2}),
            ),
            (
                "queue_cancelled",
                json!({"qid":"q1","text":"one","state":"cancelled","reason":"user"}),
            ),
            steer_user("q1", "one", 1, "c1"),
        ]);
        assert_eq!(
            kinds(&ledger),
            vec![ISSUE_REVISION_MISMATCH, ISSUE_INVALID_TRANSITION]
        );
        let item = ledger.get("q1").unwrap();
        assert_eq!(item.state, SteeringState::Delivered);
        assert_eq!(item.text, "one");
    }

    #[test]
    fn delivery_citing_another_claim_or_revision_is_flagged() {
        let wrong_claim = ledger(&[
            added("q1", "one"),
            claimed("q1", 1, "c1"),
            steer_user("q1", "one", 1, "c_other"),
        ]);
        assert_eq!(kinds(&wrong_claim), vec![ISSUE_CLAIM_MISMATCH]);

        let unjournaled = ledger(&[added("q1", "one"), steer_user("q1", "one", 1, "c1")]);
        assert_eq!(kinds(&unjournaled), vec![ISSUE_CLAIM_MISMATCH]);

        let wrong_revision = ledger(&[
            added("q1", "one"),
            claimed("q1", 1, "c1"),
            steer_user("q1", "one", 2, "c1"),
        ]);
        assert_eq!(kinds(&wrong_revision), vec![ISSUE_REVISION_MISMATCH]);

        let wrong_ack = ledger(&[
            added("q1", "one"),
            claimed("q1", 1, "c1"),
            steer_user("q1", "one", 1, "c1"),
            (
                "queue_injected",
                json!({"qid":"q1","text":"one","state":"injected","claim_id":"c2"}),
            ),
        ]);
        assert_eq!(kinds(&wrong_ack), vec![ISSUE_CLAIM_MISMATCH]);
    }

    #[test]
    fn engine_only_delivery_with_local_claim_id_needs_no_queue_rows() {
        // Isolated engines use the non-durable local port: no daemon queue
        // record exists, so a local claim id is not a contradiction.
        let ledger = ledger(&[steer_user("q_local", "s", 1, "clm_local_1")]);
        assert!(!ledger.requires_recovery(), "{:?}", ledger.issues());
        assert_eq!(
            ledger.get("q_local").unwrap().state,
            SteeringState::Delivered
        );
    }

    #[test]
    fn native_rows_reduce_like_flat_rows() {
        let native = rows(&[
            added("q_b", "b"),
            added("q_a", "a"),
            ("user", json!({"text":"b","steer_qid":"q_b"})),
        ])
        .into_iter()
        .map(|event| NativeEvent {
            schema: "test".into(),
            seq: event.n().unwrap(),
            event_id: format!("e{}", event.n().unwrap()),
            ts: 0.0,
            kind: event.kind().unwrap().to_owned(),
            payload: strip_meta(&event.fields),
            legacy: None,
            extra: Map::new(),
        })
        .collect::<Vec<_>>();
        let ledger = SteeringLedger::from_native_events(&native);
        let order = ledger
            .items()
            .iter()
            .map(|item| (item.qid.as_str(), item.state))
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            vec![
                ("q_b", SteeringState::Delivered),
                ("q_a", SteeringState::Pending)
            ]
        );
    }
}
