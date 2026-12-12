use kepik_core::journal::JournalEvent;
use kepik_core::steering::{
    SeamClaimRequest, SteeringClaimPort, SteeringDelivery, SteeringItem, SteeringQueue,
    MAX_STEERING_ITEMS,
};
use kepik_core::steering_ledger::{SteeringLedger, SteeringState};
use kepik_core::steering_validation::{steering_boot_action, BootAction, TEXT_MAX_BYTES};
use serde_json::{json, Value};

fn item(qid: &str, cqid: &str, text: &str) -> SteeringItem {
    SteeringItem {
        qid: qid.into(),
        cqid: cqid.into(),
        text: text.into(),
        has_media: false,
        queued_ts: 1,
        queued_by: "client".into(),
        origin_client: None,
        origin_session: None,
    }
}

fn seam() -> SeamClaimRequest {
    SeamClaimRequest {
        turn_id: "turn".into(),
        seam: "A".into(),
    }
}

fn events(rows: &[(&str, Value)]) -> Vec<JournalEvent> {
    rows.iter()
        .enumerate()
        .map(|(index, (kind, fields))| {
            let mut fields = fields.as_object().unwrap().clone();
            fields.insert("kind".into(), json!(kind));
            fields.insert("n".into(), json!(index + 1));
            JournalEvent { fields }
        })
        .collect()
}

fn added(qid: &str, cqid: &str, text: &str) -> (&'static str, Value) {
    (
        "queue_added",
        json!({"qid":qid,"cqid":cqid,"text":text,"state":"queued","revision":1}),
    )
}

fn claimed(qid: &str, revision: u64) -> (&'static str, Value) {
    (
        "queue_claimed",
        json!({"qid":qid,"claim_id":"claim","revision":revision,"turn_id":"turn","seam":"A"}),
    )
}

fn delivered_user(qid: &str, revision: u64, text: &str) -> (&'static str, Value) {
    (
        "user",
        json!({"steer_qid":qid,"steer_claim_id":"claim","steer_revision":revision,"turn_id":"turn","text":text}),
    )
}

#[tokio::test]
async fn replay_of_submission_id_cannot_change_text_or_deliver_twice() {
    let queue = SteeringQueue::default();
    queue
        .enqueue(item("first", "submission", "original"))
        .unwrap();
    queue
        .enqueue(item("first", "other", "replacement"))
        .unwrap();
    queue
        .enqueue(item("retry", "submission", "replacement"))
        .unwrap();
    assert_eq!(queue.len(), 1);
    let grant = queue.claim_next(seam()).await.unwrap().unwrap();
    assert_eq!(
        (grant.qid.as_str(), grant.text.as_str()),
        ("first", "original")
    );
    queue
        .enqueue(item("during", "submission", "replacement"))
        .unwrap();
    queue
        .delivered(SteeringDelivery {
            qid: grant.qid,
            claim_id: grant.claim_id,
            revision: grant.revision,
            turn_id: "turn".into(),
            seam: "A".into(),
            user_n: Some(3),
        })
        .await
        .unwrap();
    queue
        .enqueue(item("after", "submission", "replacement"))
        .unwrap();
    assert!(queue.claim_next(seam()).await.unwrap().is_none());
}

#[test]
fn local_text_validation_counts_utf8_bytes_and_preserves_layout() {
    let queue = SteeringQueue::default();
    for text in ["", " \t\r\n\u{2003}", "a\0b", "a\x1bb", "a\u{0085}b"] {
        assert!(queue.enqueue(item("q", "s", text)).is_err(), "{text:?}");
        assert!(queue.is_empty());
    }
    assert!(queue
        .enqueue(item("q", "s", &"é".repeat(TEXT_MAX_BYTES / 2 + 1)))
        .is_err());
    let exact = "é".repeat(TEXT_MAX_BYTES / 2);
    queue.enqueue(item("q", "s", &exact)).unwrap();
    queue
        .enqueue(item("r", "t", "  line 1\r\n\tline 2\n"))
        .unwrap();
    assert_eq!(
        queue
            .claim_all()
            .into_iter()
            .map(|item| item.text)
            .collect::<Vec<_>>(),
        [exact, "  line 1\r\n\tline 2\n".into()]
    );
}

#[tokio::test]
async fn unresolved_bulk_drain_blocks_newer_items_until_restore() {
    let queue = SteeringQueue::default();
    queue.enqueue(item("old", "one", "original")).unwrap();
    let mut drained = queue.claim_all();
    queue.enqueue(item("new", "two", "newer")).unwrap();
    assert!(!queue.has_pending().await.unwrap());
    assert!(queue.claim_next(seam()).await.unwrap().is_none());
    assert!(queue.claim_all().is_empty());
    drained[0].text = "changed".into();
    queue.restore_front(drained);
    let grant = queue.claim_next(seam()).await.unwrap().unwrap();
    assert_eq!(
        (grant.qid.as_str(), grant.text.as_str()),
        ("old", "original")
    );
}

#[test]
fn restoring_a_drained_queue_cannot_bypass_capacity_or_admit_new_items() {
    let queue = SteeringQueue::default();
    for index in 0..MAX_STEERING_ITEMS {
        let id = index.to_string();
        queue.enqueue(item(&id, &id, "original")).unwrap();
    }
    let drained = queue.claim_all();
    assert!(queue.enqueue(item("new", "new", "new")).is_err());
    queue.restore_front(drained);
    queue.restore_front([item("unknown", "unknown", "unknown")]);
    assert!(queue.enqueue(item("overflow", "overflow", "new")).is_err());
    let qids: Vec<_> = queue.claim_all().into_iter().map(|item| item.qid).collect();
    assert_eq!(qids, ["0", "1", "2", "3", "4", "5", "6", "7"]);
}

#[test]
fn duplicate_submission_in_journal_never_creates_a_second_pending_item() {
    let rows = events(&[
        added("z", "one", "original"),
        ("queue_cancelled", json!({"qid":"z","revision":1})),
        added("a", "one", "retry"),
        added("b", "two", "another"),
    ]);
    let ledger = SteeringLedger::from_journal_events(&rows);
    assert_eq!(ledger.items().len(), 2);
    assert_eq!(ledger.items()[0].state, SteeringState::Cancelled);
    assert_eq!(ledger.pending_in_acceptance_order()[0].qid, "b");
    assert!(ledger.requires_recovery());
    assert_eq!(steering_boot_action(&rows, true), BootAction::StartNothing);
}

#[test]
fn edit_cancel_and_claim_preserve_acceptance_order_and_the_winning_revision() {
    let rows = events(&[
        added("z", "one", "original"),
        added("x", "two", "remove"),
        added("b", "three", "later"),
        added("a", "four", "last"),
        (
            "queue_updated",
            json!({"qid":"z","state":"queued","revision":2,"text":"edited"}),
        ),
        ("queue_cancelled", json!({"qid":"x","revision":1})),
        claimed("z", 2),
    ]);
    let ledger = SteeringLedger::from_journal_events(&rows);
    assert_eq!(
        ledger.get("z").unwrap().state,
        SteeringState::UncertainClaim
    );
    assert_eq!(
        ledger.validate_edit("z", "client").unwrap_err().detail,
        "already_injecting"
    );
    assert_eq!(
        ledger.validate_cancel("z").unwrap_err().detail,
        "already_injecting"
    );
    assert_eq!(
        ledger.validate_cancel("x").unwrap_err().detail,
        "already_cancelled"
    );
    let result = delivered_user("z", 2, "edited");
    let mut rows = rows;
    let mut user = events(&[result]).pop().unwrap();
    user.fields.insert("n".into(), json!(rows.len() + 1));
    rows.push(user);
    let ledger = SteeringLedger::from_journal_events(&rows);
    assert!(!ledger.requires_recovery(), "{:?}", ledger.issues());
    let snapshot: Vec<_> = ledger
        .items()
        .iter()
        .map(|item| {
            (
                item.qid.as_str(),
                item.state.wire_state(),
                item.revision,
                item.text.as_str(),
            )
        })
        .collect();
    assert_eq!(
        snapshot,
        [
            ("z", "injected", 2, "edited"),
            ("x", "cancelled", 1, "remove"),
            ("b", "queued", 1, "later"),
            ("a", "queued", 1, "last")
        ]
    );
    assert_eq!(
        ledger
            .pending_in_acceptance_order()
            .iter()
            .map(|item| item.qid.as_str())
            .collect::<Vec<_>>(),
        ["b", "a"]
    );
}

#[test]
fn malformed_and_out_of_order_revisions_never_overwrite_the_accepted_edit() {
    for bad_revision in [
        json!(null),
        json!("3"),
        json!(-1),
        json!(1),
        json!(2),
        json!(4),
    ] {
        let rows = events(&[
            added("q", "s", "original"),
            (
                "queue_updated",
                json!({"qid":"q","state":"queued","revision":2,"text":"winning edit"}),
            ),
            (
                "queue_updated",
                json!({"qid":"q","state":"queued","revision":bad_revision,"text":"bad edit"}),
            ),
            ("queue_cancelled", json!({"qid":"q","revision":1})),
            claimed("q", 2),
            delivered_user("q", 2, "winning edit"),
        ]);
        let ledger = SteeringLedger::from_journal_events(&rows);
        let item = ledger.get("q").unwrap();
        assert_eq!(item.revision, 2, "{bad_revision}: {:?}", ledger.issues());
        assert_eq!(item.text, "winning edit");
        assert_eq!(item.state, SteeringState::Delivered);
        assert_eq!(item.claim.as_ref().unwrap().revision, 2);
        assert_eq!(
            ledger
                .issues()
                .iter()
                .map(|issue| issue.n)
                .collect::<Vec<_>>(),
            [Some(3), Some(4)]
        );
    }
}

#[test]
fn stale_audit_cannot_make_a_delivery_chain_clean() {
    let rows = events(&[
        added("q", "s", "original"),
        claimed("q", 1),
        delivered_user("q", 1, "original"),
        (
            "steer",
            json!({"op":"inject","qid":"q","claim_id":"claim","revision":2,"turn_id":"turn","seam":"A"}),
        ),
    ]);
    let ledger = SteeringLedger::from_journal_events(&rows);
    assert_eq!(ledger.get("q").unwrap().state, SteeringState::Delivered);
    assert_eq!(ledger.issues()[0].kind, "revision_mismatch");
    assert_eq!(ledger.issues()[0].n, Some(4));
    assert_eq!(steering_boot_action(&rows, true), BootAction::StartNothing);
}
