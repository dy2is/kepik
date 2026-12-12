//! H4a — pure steering-mutation validation substrate.
//!
//! Every steering mutation must check this module FIRST, against the
//! journal-reduced ledger (`steering_ledger.rs`) and never against an
//! in-memory queue. The substrate is pure: no I/O, no clock, no provider. It
//! reproduces the frozen Python oracle `kern/engine/steer.py`
//! (`QUEUE_MAX_DEFAULT = 8` :59, `TEXT_MAX_BYTES = 64*1024` :63, the
//! `SteerRefused` reason/detail split :133-168, `steer_edit` :601,
//! `steer_cancel` :648, `_steer_live_or_refuse` :703, `steer_take_promotable`
//! R-D6 :988).
//!
//! Refusals are EXPLICIT — never silent (§6.3 "erreurs explicites, jamais de
//! silence"): `reason` is the coarse CLOSED token a surface switches on,
//! `detail` the fine token. A refusal happens BEFORE acceptation, so nothing
//! is armed (oracle :546-550, `interrupted:false`).
//!
//! `check_delivery` is DUPLICATED (not moved) from the daemon actor's
//! `steering_delivered` revision check (`kepik-daemon/src/actor.rs:915-931`) so
//! H4a stays zero-daemon-wiring; H4b performs the swap.

use crate::journal::JournalEvent;
use crate::native_journal::NativeEvent;
use crate::steering::SteeringDelivery;
use crate::steering_ledger::{LedgerRow, SteeringClaim, SteeringLedger, SteeringState};

/// Frozen oracle bound (`steer.py:59` R-S4 — every injected item is paid
/// context). Mirrors `crate::steering::MAX_STEERING_ITEMS`.
pub const QUEUE_MAX_DEFAULT: usize = 8;

/// Frozen oracle bound (`steer.py:63` R-W6 — beyond this a single `user`
/// event can trigger the context degradation path). Stricter than the 32 MiB
/// WS limit on purpose: refuse explicitly rather than serve less.
pub const TEXT_MAX_BYTES: usize = 64 * 1024;

/// The CLOSED coarse refusal vocabulary (`SteerRefused.reason`). A surface
/// switches on these; they are NOT the frames' `WIRE_REASONS` (no enum
/// widens, G5-C12/C44).
pub const REASON_TOO_LATE: &str = "too_late";
pub const REASON_UNKNOWN_QID: &str = "unknown_qid";
pub const REASON_NOT_YOURS_TO_EDIT: &str = "not_yours_to_edit";
pub const REASON_QUEUE_FULL: &str = "queue_full";
pub const REASON_TEXT_TOO_LARGE: &str = "text_too_large";
pub const REASON_EMPTY_TEXT: &str = "empty_text";
pub const REASON_INVALID_TEXT: &str = "invalid_text";
pub const REASON_REVISION_MISMATCH: &str = "revision_mismatch";
pub const REASON_EXPIRED: &str = "expired";

pub const REFUSAL_REASONS: &[&str] = &[
    REASON_TOO_LATE,
    REASON_UNKNOWN_QID,
    REASON_NOT_YOURS_TO_EDIT,
    REASON_QUEUE_FULL,
    REASON_TEXT_TOO_LARGE,
    REASON_EMPTY_TEXT,
    REASON_INVALID_TEXT,
    REASON_REVISION_MISMATCH,
    REASON_EXPIRED,
];

/// The CLOSED fine refusal vocabulary (`SteerRefused.detail`). A snake_case
/// token, never a sentence (G5-C44): a sentence here would reopen the trap of
/// recognising a case by comparing text (C-10a).
///
/// The brief's initial registry (`already_injected | already_cancelled |
/// already_promoted | already_expired`, `provenance_not_user`,
/// `queue_at_max`, `text_over_bound`, `text_empty_or_blank`) plus the three
/// tokens the oracle itself defines for reasons these four methods exercise:
/// `qid_not_found` (`steer.py:723`), `already_injecting` (the `already_<state>`
/// f-string at `:714-716` for the claim/uncertain-claim wire state
/// `injecting`), and `stale_claim` (the revision-checked delivery).
pub const DETAIL_ALREADY_INJECTED: &str = "already_injected";
pub const DETAIL_ALREADY_INJECTING: &str = "already_injecting";
pub const DETAIL_ALREADY_CANCELLED: &str = "already_cancelled";
pub const DETAIL_ALREADY_PROMOTED: &str = "already_promoted";
pub const DETAIL_ALREADY_EXPIRED: &str = "already_expired";
pub const DETAIL_PROVENANCE_NOT_USER: &str = "provenance_not_user";
pub const DETAIL_QUEUE_AT_MAX: &str = "queue_at_max";
pub const DETAIL_TEXT_OVER_BOUND: &str = "text_over_bound";
pub const DETAIL_TEXT_EMPTY_OR_BLANK: &str = "text_empty_or_blank";
pub const DETAIL_TEXT_CONTROL_CHAR: &str = "text_contains_control_character";
pub const DETAIL_STALE_CLAIM: &str = "stale_claim";
pub const DETAIL_WRONG_TURN: &str = "wrong_turn";
pub const DETAIL_WRONG_SEAM: &str = "wrong_seam";
pub const DETAIL_PRE_CLAIM_USER: &str = "user_row_precedes_claim";
pub const DETAIL_QID_NOT_FOUND: &str = "qid_not_found";

pub const REFUSAL_DETAILS: &[&str] = &[
    DETAIL_ALREADY_INJECTED,
    DETAIL_ALREADY_INJECTING,
    DETAIL_ALREADY_CANCELLED,
    DETAIL_ALREADY_PROMOTED,
    DETAIL_ALREADY_EXPIRED,
    DETAIL_PROVENANCE_NOT_USER,
    DETAIL_QUEUE_AT_MAX,
    DETAIL_TEXT_OVER_BOUND,
    DETAIL_TEXT_EMPTY_OR_BLANK,
    DETAIL_TEXT_CONTROL_CHAR,
    DETAIL_STALE_CLAIM,
    DETAIL_WRONG_TURN,
    DETAIL_WRONG_SEAM,
    DETAIL_PRE_CLAIM_USER,
    DETAIL_QID_NOT_FOUND,
];

/// The fine token for a `too_late` refusal on an item in `state`
/// (`already_<wire_state>`, oracle `steer.py:714-716`).
pub(crate) fn too_late_detail(state: SteeringState) -> &'static str {
    match state.wire_state() {
        "injecting" => DETAIL_ALREADY_INJECTING,
        "injected" => DETAIL_ALREADY_INJECTED,
        "cancelled" => DETAIL_ALREADY_CANCELLED,
        "promoted" => DETAIL_ALREADY_PROMOTED,
        "expired" => DETAIL_ALREADY_EXPIRED,
        // No other wire state is terminal-or-claimed; fail closed to the
        // claimed token rather than inventing one.
        _ => DETAIL_ALREADY_INJECTING,
    }
}

/// An explicit steering-mutation refusal. Both fields are closed tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteerRefusal {
    pub reason: &'static str,
    pub detail: &'static str,
}

impl std::fmt::Display for SteerRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.reason, self.detail)
    }
}

impl std::error::Error for SteerRefusal {}

fn refusal(reason: &'static str, detail: &'static str) -> SteerRefusal {
    SteerRefusal { reason, detail }
}

/// Validate the actual UTF-8 payload without rewriting it. Newlines, tabs and
/// carriage returns are allowed for multiline text and CRLF input.
pub fn validate_text(text: &str) -> Result<(), SteerRefusal> {
    if text.len() > TEXT_MAX_BYTES {
        return Err(refusal(REASON_TEXT_TOO_LARGE, DETAIL_TEXT_OVER_BOUND));
    }
    if text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err(refusal(REASON_INVALID_TEXT, DETAIL_TEXT_CONTROL_CHAR));
    }
    if text.trim().is_empty() {
        return Err(refusal(REASON_EMPTY_TEXT, DETAIL_TEXT_EMPTY_OR_BLANK));
    }
    Ok(())
}

/// What a restarted runtime must do for a session, given its journal and
/// whether a turn is open. R-D6: exactly ONE path — a survived queue is
/// REPLAYED and starts no turn (no billed call); an open, non-contradictory
/// turn RESUMES; anything else starts nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootAction {
    /// Nothing to do: no surviving queue and no turn to resume.
    StartNothing,
    /// A queue survived a CLOSED turn (crash between `turn_end` and the
    /// promotion, oracle `steer_journal_has_pending` :117): rebuild the queue
    /// and start NO turn — the first seam of the next turn injects it.
    ReplayQueueOnly,
    /// An open turn with no contradictory steering facts: resume it.
    ResumeTurn,
}

fn boot_action_from_rows<'a>(
    rows: impl IntoIterator<Item = LedgerRow<'a>>,
    turn_is_open: bool,
) -> BootAction {
    let ledger = SteeringLedger::from_rows(rows);
    // A durable claim with no model-visible `user` row is explicit recoverable
    // uncertainty: it may or may not have reached the model, so it blocks
    // auto-resume and needs an operator decision (never a silent re-queue).
    if ledger
        .items()
        .iter()
        .any(|item| item.state == SteeringState::UncertainClaim)
    {
        return BootAction::StartNothing;
    }
    if ledger.requires_recovery() {
        return BootAction::StartNothing;
    }
    if turn_is_open {
        return BootAction::ResumeTurn;
    }
    if ledger
        .items()
        .iter()
        .any(|item| item.state == SteeringState::Pending)
    {
        BootAction::ReplayQueueOnly
    } else {
        BootAction::StartNothing
    }
}

/// The boot predicate over the live flat journal.
///
/// Deviation from the brief's `&[impl RecoveryRecord]`: the crate's
/// `RecoveryRecord` trait is `pub(crate)`, so it cannot appear in a `pub`
/// signature without widening the trait (out of H4a's file ownership). The two
/// concrete entry points below cover exactly the trait's two impls.
pub fn steering_boot_action(events: &[JournalEvent], turn_is_open: bool) -> BootAction {
    boot_action_from_rows(
        events.iter().filter_map(|event| {
            Some(LedgerRow {
                kind: event.kind()?,
                n: event.n(),
                fields: &event.fields,
            })
        }),
        turn_is_open,
    )
}

/// The boot predicate over staged native rows (see `steering_boot_action`).
pub fn steering_boot_action_native(events: &[NativeEvent], turn_is_open: bool) -> BootAction {
    boot_action_from_rows(
        events.iter().map(|event| LedgerRow {
            kind: &event.kind,
            n: Some(event.seq),
            fields: &event.payload,
        }),
        turn_is_open,
    )
}

/// Revision-checked delivery (DUPLICATED from `kepik-daemon/src/actor.rs:919-931`,
/// never moved — H4b performs the swap). A delivery that cites a different
/// claim id or revision than the durable claim is a contradiction, never
/// last-write-wins. The caller records the refusal and keeps the live item.
///
/// The qid lookup stays with the caller: `SteeringClaim` carries the claim
/// identity, and the caller already resolved the item by qid.
pub fn check_delivery(
    claim: &SteeringClaim,
    delivery: &SteeringDelivery,
) -> Result<(), SteerRefusal> {
    if claim.claim_id != delivery.claim_id || claim.revision != delivery.revision {
        return Err(refusal("revision_mismatch", "stale_claim"));
    }
    if claim
        .turn_id
        .as_deref()
        .is_some_and(|turn| turn != delivery.turn_id)
    {
        return Err(refusal("revision_mismatch", "wrong_turn"));
    }
    if claim
        .seam
        .as_deref()
        .is_some_and(|seam| seam != delivery.seam)
    {
        return Err(refusal("revision_mismatch", "wrong_seam"));
    }
    if delivery
        .user_n
        .is_some_and(|n| claim.n.is_some_and(|claimed_n| n <= claimed_n))
    {
        return Err(refusal("revision_mismatch", "user_row_precedes_claim"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::JournalEvent;
    use crate::steering::SteeringDelivery;
    use crate::steering_ledger::{
        SteeringLedger, SteeringState, ISSUE_CLAIM_WITHOUT_USER, ISSUE_INVALID_TRANSITION,
        ISSUE_REVISION_MISMATCH,
    };
    use serde_json::{json, Value};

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

    fn reduce(events: &[(&str, Value)]) -> SteeringLedger {
        SteeringLedger::from_journal_events(&rows(events))
    }

    fn added(qid: &str, text: &str) -> (&'static str, Value) {
        (
            "queue_added",
            json!({"qid": qid, "cqid": qid, "text": text, "state": "queued", "queued_by": "user"}),
        )
    }

    fn added_by(qid: &str, text: &str, by: &str) -> (&'static str, Value) {
        (
            "queue_added",
            json!({"qid": qid, "cqid": qid, "text": text, "state": "queued", "queued_by": by}),
        )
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

    /// Evidence-only §5.3 fixture emission: written when the evidence run sets
    /// `KEPIK_H4A_STEER_V1_DIR`, never registered in the checked-in fixture
    /// corpus (that dir is H4b-owned per PLAN.md:250-251).
    fn emit_fixture(dir: &str, case: &str, events: &[JournalEvent], expect: Value) {
        let root = std::path::Path::new(dir);
        if std::fs::create_dir_all(root).is_err() {
            return;
        }
        let package = json!({
            "schema": "kepik.steer-v1.pure-rows/1",
            "case": case,
            "provenance_class": "rust_self_pinned",
            "differential_evidence": false,
            "rows": events.iter().map(JournalEvent::to_value).collect::<Vec<Value>>(),
            "expect": expect,
        });
        let name = format!("steer-v1-{case}.json");
        let _ = std::fs::write(
            root.join(name),
            serde_json::to_vec_pretty(&package).unwrap(),
        );
    }

    fn fixture_dir() -> Option<String> {
        std::env::var("KEPIK_H4A_STEER_V1_DIR").ok()
    }

    // 1 --------------------------------------------------------------------
    #[test]
    fn validation_refuses_edit_after_claim_with_too_late() {
        let ledger = reduce(&[added("q1", "hello"), claimed("q1", 1, "c1")]);
        assert_eq!(
            ledger.get("q1").unwrap().state,
            SteeringState::UncertainClaim
        );
        let refusal = ledger
            .validate_edit("q1", "user")
            .expect_err("an edit after the claim is too late");
        assert_eq!(refusal.reason, "too_late");
        assert_eq!(
            refusal.detail,
            too_late_detail(SteeringState::UncertainClaim),
            "the `already_<wire_state>` family: claiming maps to injecting"
        );
    }

    // 2 --------------------------------------------------------------------
    #[test]
    fn validation_refuses_agent_edit_and_allows_user_edit_and_cancel() {
        let ledger = reduce(&[
            added_by("q_agent", "agent words", "agent"),
            added_by("q_user", "mine", "user"),
        ]);

        let agent_edit = ledger
            .validate_edit("q_agent", "agent")
            .expect_err("an agent's words are not the operator's to rewrite");
        assert_eq!(agent_edit.reason, "not_yours_to_edit");
        assert_eq!(agent_edit.detail, "provenance_not_user");
        assert!(
            ledger.validate_cancel("q_agent").is_ok(),
            "a cancel rewrites nothing, so it stays allowed"
        );

        let item = ledger
            .validate_edit("q_user", "user")
            .expect("the operator's own item is editable");
        assert_eq!(item.revision, 1);
        // The acceptance appends `queue_updated` at revision + 1; the reducer is
        // the site of truth for the incremented row.
        let edited = reduce(&[
            added_by("q_user", "mine", "user"),
            (
                "queue_updated",
                json!({"qid":"q_user","text":"mine, edited","state":"queued",
                       "revision": item.revision + 1}),
            ),
        ]);
        let row = edited.get("q_user").unwrap();
        assert_eq!(
            row.revision, 2,
            "an accepted edit increments the revision by one"
        );
        assert_eq!(row.text, "mine, edited");
        assert!(!edited.requires_recovery(), "{:?}", edited.issues());
    }

    // 3 --------------------------------------------------------------------
    #[test]
    fn pending_in_acceptance_order_is_fifo_across_crash() {
        let mut events: Vec<(&'static str, Value)> = Vec::new();
        let mut acceptance_order: Vec<String> = Vec::new();
        // Insertion order deliberately DESCENDS so a qid-sorted derival (the
        // in-memory BTreeMap trap, mutation 1) cannot pass as FIFO.
        for index in 0..1000usize {
            let qid = format!("q{:04}", 999 - index);
            events.push((
                "queue_added",
                json!({"qid": qid, "cqid": qid, "text": qid, "state": "queued"}),
            ));
            match index % 3 {
                0 => events.push((
                    "user",
                    json!({"text": qid, "steer": true, "steer_qid": qid}),
                )),
                1 => events.push((
                    "queue_cancelled",
                    json!({"qid": qid, "text": qid, "state": "cancelled", "reason": "user"}),
                )),
                _ => acceptance_order.push(qid),
            }
        }
        let ledger = SteeringLedger::from_journal_events(&rows(&events));
        assert!(!ledger.requires_recovery(), "{:?}", ledger.issues());
        let pending_qids = ledger
            .pending_in_acceptance_order()
            .iter()
            .map(|item| item.qid.clone())
            .collect::<Vec<_>>();
        assert_eq!(pending_qids, acceptance_order, "FIFO stability");
        assert_ne!(
            pending_qids,
            {
                let mut sorted = acceptance_order.clone();
                sorted.sort();
                sorted
            },
            "the acceptance order is not merely the qid-sorted order"
        );
    }

    // 4 --------------------------------------------------------------------
    #[test]
    fn survived_queue_in_closed_turn_yields_replay_and_starts_nothing() {
        let events = rows(&[
            ("turn_start", json!({"turn_id": "t1"})),
            ("user", json!({"text": "work", "turn_id": "t1"})),
            (
                "turn_end",
                json!({"reason": "interrupted", "turn_id": "t1"}),
            ),
            (
                "queue_added",
                json!({"qid": "q1", "cqid": "q1", "text": "steer later", "state": "queued"}),
            ),
        ]);
        assert_eq!(
            steering_boot_action(&events, false),
            BootAction::ReplayQueueOnly,
            "a queue that survived a closed turn is replayed, and no turn starts"
        );
        assert_eq!(steering_boot_action(&events, true), BootAction::ResumeTurn);
        let idle = rows(&[("turn_end", json!({"reason": "done"}))]);
        assert_eq!(steering_boot_action(&idle, false), BootAction::StartNothing);

        if let Some(dir) = fixture_dir() {
            emit_fixture(
                &dir,
                "restart-fifo",
                &events,
                json!({"boot_action": "ReplayQueueOnly", "starts_turn": false}),
            );
        }
    }

    // 5 --------------------------------------------------------------------
    #[test]
    fn claim_without_user_is_uncertain_and_blocks_resume() {
        let events = rows(&[added("q1", "promote me"), claimed("q1", 1, "c1")]);
        let ledger = SteeringLedger::from_journal_events(&events);
        assert_eq!(
            ledger.get("q1").unwrap().state,
            SteeringState::UncertainClaim
        );
        assert!(
            ledger
                .issues()
                .iter()
                .any(|issue| issue.kind == ISSUE_CLAIM_WITHOUT_USER),
            "{:?}",
            ledger.issues()
        );
        let refusal = ledger
            .validate_cancel("q1")
            .expect_err("an uncertain claim is never silently re-queued");
        assert_eq!(refusal.reason, "too_late");
        assert_eq!(
            steering_boot_action(&events, true),
            BootAction::StartNothing,
            "a claim with no model-visible user row blocks auto-resume"
        );

        // A claim resolved by the marked `user` row is not uncertain.
        let resolved = rows(&[
            added("q1", "x"),
            claimed("q1", 1, "c1"),
            steer_user("q1", "x", 1, "c1"),
            (
                "steer",
                json!({"op":"inject","qid":"q1","claim_id":"c1","revision":1,"seam":"A"}),
            ),
            (
                "queue_injected",
                json!({"qid":"q1","text":"x","state":"injected","claim_id":"c1",
                       "revision":1,"seam":"A"}),
            ),
        ]);
        let delivered = SteeringLedger::from_journal_events(&resolved);
        assert!(!delivered.requires_recovery(), "{:?}", delivered.issues());
        assert_eq!(
            steering_boot_action(&resolved, true),
            BootAction::ResumeTurn
        );
    }

    // 6 --------------------------------------------------------------------
    #[test]
    fn revision_checked_delivery_refuses_stale_claims() {
        let events = rows(&[
            added("q1", "one"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"two","state":"queued","revision":2}),
            ),
            claimed("q1", 2, "c1"),
        ]);
        let ledger = SteeringLedger::from_journal_events(&events);
        let claim = ledger
            .get("q1")
            .unwrap()
            .claim
            .clone()
            .expect("a durable claim");
        assert_eq!(claim.revision, 2);

        let stale = SteeringDelivery {
            qid: "q1".into(),
            claim_id: "c1".into(),
            revision: 1,
            turn_id: "t1".into(),
            seam: "A".into(),
            user_n: Some(9),
        };
        let mut recorded: Vec<SteerRefusal> = Vec::new();
        if let Err(refusal) = check_delivery(&claim, &stale) {
            recorded.push(refusal);
        }
        assert_eq!(recorded.len(), 1, "the refusal is recorded by the caller");
        assert_eq!(recorded[0].reason, "revision_mismatch");
        assert_eq!(recorded[0].detail, "stale_claim");
        // The live item survives the refused delivery untouched.
        assert_eq!(ledger.items().len(), 1);
        assert_eq!(
            ledger.get("q1").unwrap().claim.as_ref().unwrap().claim_id,
            "c1"
        );

        let wrong_claim = SteeringDelivery {
            claim_id: "c2".into(),
            revision: 2,
            ..stale.clone()
        };
        assert_eq!(
            check_delivery(&claim, &wrong_claim).unwrap_err().reason,
            "revision_mismatch"
        );
        let matching = SteeringDelivery {
            claim_id: "c1".into(),
            revision: 2,
            ..stale.clone()
        };
        assert!(check_delivery(&claim, &matching).is_ok());
    }

    // 7 --------------------------------------------------------------------
    #[test]
    fn steer_v1_fixture_chains_are_complete_and_absent_when_refused() {
        // §5.3 create/deliver chain: queue_added -> queue_updated(+revision) ->
        // queue_claimed -> marked user -> steer inject + queue_injected.
        let inject = [
            added("q_i", "first"),
            (
                "queue_updated",
                json!({"qid":"q_i","text":"first, edited","state":"queued","revision":2}),
            ),
            claimed("q_i", 2, "c_i"),
            steer_user("q_i", "first, edited", 2, "c_i"),
            (
                "steer",
                json!({"op":"inject","qid":"q_i","claim_id":"c_i","revision":2,"seam":"A"}),
            ),
            (
                "queue_injected",
                json!({"qid":"q_i","text":"first, edited","state":"injected",
                       "claim_id":"c_i","revision":2,"seam":"A"}),
            ),
        ];
        let ledger = reduce(&inject);
        assert!(ledger.issues().is_empty(), "{:?}", ledger.issues());
        assert_eq!(ledger.get("q_i").unwrap().state, SteeringState::Delivered);

        // Cancel chain.
        let cancel = [
            added("q_c", "bye"),
            (
                "queue_cancelled",
                json!({"qid":"q_c","text":"bye","state":"cancelled","reason":"user"}),
            ),
        ];
        assert!(!reduce(&cancel).requires_recovery());
        assert_eq!(
            reduce(&cancel).get("q_c").unwrap().state,
            SteeringState::Cancelled
        );

        // Honest expiry chain.
        let expire = [
            added("q_e", "old"),
            (
                "queue_updated",
                json!({"qid":"q_e","text":"old","state":"expired","reason":"promote_failed"}),
            ),
        ];
        assert!(!reduce(&expire).requires_recovery());
        assert_eq!(
            reduce(&expire).get("q_e").unwrap().state,
            SteeringState::Expired
        );

        // Promotion chain (-> the new plain user row of the promoted turn).
        let promote = [
            added("q_p", "promote me"),
            (
                "queue_updated",
                json!({"qid":"q_p","text":"promote me","state":"injecting","seam":"idle"}),
            ),
            (
                "queue_injected",
                json!({"qid":"q_p","text":"promote me","state":"promoted"}),
            ),
            ("user", json!({"text":"promote me","turn_id":"t2"})),
        ];
        assert!(!reduce(&promote).requires_recovery());
        assert_eq!(
            reduce(&promote).get("q_p").unwrap().state,
            SteeringState::Promoted
        );

        // NEGATIVE: cancel-after-claim writes queue_claimed + the marked user row
        // and answers `too_late` — never a second user row for the qid.
        let refused_cancel = [
            added("q_n", "mine"),
            claimed("q_n", 1, "c_n"),
            steer_user("q_n", "mine", 1, "c_n"),
        ];
        let refused_rows = rows(&refused_cancel);
        let user_rows = refused_rows
            .iter()
            .filter(|event| event.kind() == Some("user") && event.get("steer_qid").is_some())
            .count();
        assert_eq!(
            user_rows, 1,
            "a refused cancel never writes a second user row"
        );
        let refused_ledger = SteeringLedger::from_journal_events(&refused_rows);
        assert!(
            refused_ledger.issues().is_empty(),
            "{:?}",
            refused_ledger.issues()
        );
        assert_eq!(
            refused_ledger.validate_cancel("q_n").unwrap_err().reason,
            "too_late",
            "the RPC outcome for the refused cancel"
        );

        // NEGATIVE: R-D6 "never both" — two `queue_injected{state:promoted}` rows
        // for one qid would deliver twice; the reducer records it as a
        // contradiction instead of promoting a second time.
        let double_promote = [
            added("q_d", "twice"),
            (
                "queue_updated",
                json!({"qid":"q_d","text":"twice","state":"injecting","seam":"idle"}),
            ),
            (
                "queue_injected",
                json!({"qid":"q_d","text":"twice","state":"promoted"}),
            ),
            (
                "queue_injected",
                json!({"qid":"q_d","text":"twice","state":"promoted"}),
            ),
        ];
        let double_ledger = reduce(&double_promote);
        assert!(
            double_ledger
                .issues()
                .iter()
                .any(|issue| issue.kind == ISSUE_INVALID_TRANSITION),
            "a second promotion is a contradiction, never a silent redelivery: {:?}",
            double_ledger.issues()
        );
        assert_eq!(
            double_ledger.get("q_d").unwrap().state,
            SteeringState::Promoted
        );

        if let Some(dir) = fixture_dir() {
            emit_fixture(
                &dir,
                "inject",
                &rows(&inject),
                json!({"state": "Delivered"}),
            );
            emit_fixture(
                &dir,
                "cancel",
                &rows(&cancel),
                json!({"state": "Cancelled"}),
            );
            emit_fixture(&dir, "expire", &rows(&expire), json!({"state": "Expired"}));
            emit_fixture(
                &dir,
                "promote",
                &rows(&promote),
                json!({"state": "Promoted"}),
            );
            emit_fixture(
                &dir,
                "cancel-after-claim-refused",
                &refused_rows,
                json!({"state": "Delivered", "rpc_outcome": "too_late", "user_rows": 1}),
            );
            emit_fixture(
                &dir,
                "double-promote-refused",
                &rows(&double_promote),
                json!({"state": "Promoted", "issue": "invalid_transition"}),
            );
        }
    }

    // 8 --------------------------------------------------------------------
    #[test]
    fn validation_enqueue_refuses_empty_oversized_and_full_with_nothing_armed() {
        let live = reduce(&[added("q1", "a")]);
        assert_eq!(live.validate_enqueue(0).unwrap_err().reason, "empty_text");
        assert_eq!(
            live.validate_enqueue(0).unwrap_err().detail,
            "text_empty_or_blank"
        );
        assert!(
            live.validate_enqueue(TEXT_MAX_BYTES).is_ok(),
            "exactly the bound is accepted (the oracle refuses only above it)"
        );
        assert_eq!(
            live.validate_enqueue(TEXT_MAX_BYTES + 1)
                .unwrap_err()
                .reason,
            "text_too_large"
        );
        assert_eq!(
            live.validate_enqueue(TEXT_MAX_BYTES + 1)
                .unwrap_err()
                .detail,
            "text_over_bound"
        );
        assert_eq!(
            live.validate_enqueue_text("a\0b").unwrap_err().reason,
            "invalid_text"
        );

        // 8 live slots: 7 queued plus one durable claim awaiting resolution. The
        // durable ledger counts the claim (oracle: every non-terminal item
        // occupies a live slot), so the ninth enqueue is refused.
        let mut full_rows: Vec<(&'static str, Value)> = Vec::new();
        for index in 0..7 {
            let qid = format!("q{index}");
            full_rows.push((
                "queue_added",
                json!({"qid": qid, "cqid": qid, "text": qid, "state": "queued"}),
            ));
        }
        full_rows.push(added("q_claimed", "claimed"));
        full_rows.push(claimed("q_claimed", 1, "c1"));
        let full = SteeringLedger::from_journal_events(&rows(&full_rows));
        assert_eq!(
            full.validate_enqueue_text("x").unwrap_err().reason,
            "queue_full"
        );
        assert_eq!(
            full.validate_enqueue_text("x").unwrap_err().detail,
            "queue_at_max"
        );

        // Nothing armed: a refusal is pure (`&self`) and accepts nothing.
        assert_eq!(full.items().len(), 8);
        assert_eq!(full.pending_in_acceptance_order().len(), 7);
    }

    // 9 --------------------------------------------------------------------
    #[test]
    fn exactly_one_terminal_path_inject_or_promote_never_both() {
        // EXACTLY ONE, each way: the inject chain and the promote chain each
        // resolve once and neither carries a contradiction. The "never both"
        // double-promotion negative is RED 7 (`steer_v1_fixture_chains_...`),
        // which mutation (4) keeps in exactly one test.
        let one_inject = reduce(&[
            added("q1", "x"),
            claimed("q1", 1, "c1"),
            steer_user("q1", "x", 1, "c1"),
        ]);
        assert!(!one_inject.requires_recovery(), "{:?}", one_inject.issues());
        assert_eq!(
            one_inject.get("q1").unwrap().state,
            SteeringState::Delivered
        );
        let one_promote = reduce(&[
            added("q1", "p"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"p","state":"injecting","seam":"idle"}),
            ),
            (
                "queue_injected",
                json!({"qid":"q1","text":"p","state":"promoted"}),
            ),
        ]);
        assert!(
            !one_promote.requires_recovery(),
            "{:?}",
            one_promote.issues()
        );
        assert_eq!(
            one_promote.get("q1").unwrap().state,
            SteeringState::Promoted
        );
        // A stale delivery revision is the third contradiction class, never a
        // silent retry.
        let stale = reduce(&[
            added("q1", "one"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"two","state":"queued","revision":2}),
            ),
            claimed("q1", 1, "c1"),
        ]);
        assert!(
            stale
                .issues()
                .iter()
                .any(|issue| issue.kind == ISSUE_REVISION_MISMATCH),
            "{:?}",
            stale.issues()
        );
    }

    // 11 -------------------------------------------------------------------
    #[test]
    fn engine_seam_races_reduce_deterministically_to_one_outcome() {
        // The daemon-side races (enqueue vs claim, edit vs claim, cancel vs
        // claim) are the SAME journal orderings the reducer sees; the reducer
        // is single-process deterministic, so each pair of interleavings has
        // exactly ONE allowed end-state, decided by the journal order — never
        // by timing. Mutation (1) replaces this ledger derival with an
        // in-memory queue and desynchronises these results.
        //
        // (a) enqueue vs claim: a claim for a qid that was never added.
        let claim_without_add = reduce(&[claimed("q_ghost", 1, "c1")]);
        assert!(
            claim_without_add
                .issues()
                .iter()
                .any(|issue| issue.kind == "unknown_qid"),
            "{:?}",
            claim_without_add.issues()
        );

        // (b) edit vs claim, ordered EDIT-THEN-CLAIM: the edit is accepted
        // (revision 2) and the claim at the stale revision 1 is a failed CAS —
        // it refuses (revision_mismatch) and NEVER claims, leaving the item
        // pending and still editable. Exactly one outcome, from the journal.
        let edit_first = reduce(&[
            added("q1", "one"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"two","state":"queued","revision":2}),
            ),
            claimed("q1", 1, "c1"),
        ]);
        assert!(
            edit_first
                .issues()
                .iter()
                .any(|issue| issue.kind == ISSUE_REVISION_MISMATCH),
            "{:?}",
            edit_first.issues()
        );
        assert_eq!(edit_first.get("q1").unwrap().state, SteeringState::Pending);
        assert_eq!(edit_first.get("q1").unwrap().revision, 2);
        assert!(edit_first.get("q1").unwrap().claim.is_none());
        assert!(
            edit_first.validate_edit("q1", "user").is_ok(),
            "a refused stale claim never claims; the item stays editable"
        );

        // (c) edit vs claim, ordered CLAIM-THEN-EDIT: the claim wins and the
        // late edit is a contradiction; the item is never re-opened.
        let claim_first = reduce(&[
            added("q1", "one"),
            claimed("q1", 1, "c1"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"late","state":"queued","revision":2}),
            ),
            steer_user("q1", "one", 1, "c1"),
        ]);
        assert!(
            claim_first.get("q1").unwrap().state == SteeringState::Delivered,
            "the delivery is the commit, the late edit is only a contradiction"
        );
        assert_eq!(claim_first.get("q1").unwrap().text, "one");
        assert!(claim_first.requires_recovery());

        // (d) cancel vs claim, ordered CANCEL-THEN-CLAIM: the cancel wins and
        // the claim is refused; exactly one terminal outcome either way.
        let cancel_first = reduce(&[
            added("q1", "one"),
            (
                "queue_cancelled",
                json!({"qid":"q1","text":"one","state":"cancelled","reason":"user"}),
            ),
            claimed("q1", 1, "c1"),
        ]);
        assert_eq!(
            cancel_first.get("q1").unwrap().state,
            SteeringState::Cancelled
        );
        assert!(
            cancel_first
                .issues()
                .iter()
                .any(|issue| issue.kind == ISSUE_INVALID_TRANSITION),
            "{:?}",
            cancel_first.issues()
        );

        // Determinism: the same rows reduce to the same ledger every time.
        let repeat = reduce(&[
            added("q1", "one"),
            claimed("q1", 1, "c1"),
            (
                "queue_updated",
                json!({"qid":"q1","text":"late","state":"queued","revision":2}),
            ),
            steer_user("q1", "one", 1, "c1"),
        ]);
        assert_eq!(repeat, claim_first, "the reducer is order-deterministic");
    }

    // 12 -------------------------------------------------------------------
    #[test]
    fn refusal_vocabulary_is_closed_and_token_shaped() {
        let is_token = |value: &str| {
            !value.is_empty()
                && value.as_bytes()[0].is_ascii_lowercase()
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        };
        for reason in REFUSAL_REASONS {
            assert!(is_token(reason), "{reason} is not a snake_case token");
            assert_eq!(
                REFUSAL_REASONS
                    .iter()
                    .filter(|item| **item == *reason)
                    .count(),
                1,
                "{reason} is duplicated"
            );
        }
        for detail in REFUSAL_DETAILS {
            assert!(is_token(detail), "{detail} is not a snake_case token");
            assert_eq!(
                REFUSAL_DETAILS
                    .iter()
                    .filter(|item| **item == *detail)
                    .count(),
                1,
                "{detail} is duplicated"
            );
        }
        // The frozen oracle bounds are reproduced, not re-invented.
        assert_eq!(QUEUE_MAX_DEFAULT, crate::steering::MAX_STEERING_ITEMS);
        assert_eq!(TEXT_MAX_BYTES, 64 * 1024);
    }
}
