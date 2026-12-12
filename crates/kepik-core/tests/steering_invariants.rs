use kepik_core::journal::JournalEvent;
use kepik_core::steering::{
    SeamClaimRequest, SteeringClaimPort, SteeringDelivery, SteeringItem, SteeringQueue,
};
use kepik_core::steering_ledger::{SteeringClaim, SteeringLedger, SteeringState};
use kepik_core::steering_validation::{check_delivery, steering_boot_action, BootAction};
use serde_json::{json, Value};

fn item(qid: &str) -> SteeringItem {
    SteeringItem {
        qid: qid.into(),
        cqid: qid.into(),
        text: qid.into(),
        has_media: false,
        queued_ts: 1,
        queued_by: "user".into(),
        origin_client: None,
        origin_session: None,
    }
}

fn seam() -> SeamClaimRequest {
    SeamClaimRequest {
        turn_id: "t1".into(),
        seam: "A".into(),
    }
}

fn events(rows: Vec<(&str, u64, Value)>) -> Vec<JournalEvent> {
    rows.into_iter()
        .map(|(kind, n, mut fields)| {
            fields["kind"] = json!(kind);
            fields["n"] = json!(n);
            JournalEvent {
                fields: fields.as_object().unwrap().clone(),
            }
        })
        .collect()
}

fn added(qid: &str) -> Value {
    json!({"qid": qid, "text": qid, "state": "queued"})
}
fn claim(qid: &str) -> Value {
    json!({"qid": qid, "claim_id": "c1", "revision": 1, "turn_id": "t1", "seam": "A"})
}

#[tokio::test]
async fn restore_cannot_create_a_second_claim_for_an_outstanding_item() {
    let queue = SteeringQueue::default();
    queue.enqueue(item("q1")).unwrap();
    let grant = queue.claim_next(seam()).await.unwrap().unwrap();
    queue.restore_front([item("q1")]);
    assert!(queue.claim_next(seam()).await.unwrap().is_none());
    queue.claim_failed(grant).await.unwrap();
    assert_eq!(queue.len(), 1);
}

#[tokio::test]
async fn unresolved_head_blocks_the_next_claim() {
    let queue = SteeringQueue::default();
    queue.enqueue(item("q1")).unwrap();
    queue.enqueue(item("q2")).unwrap();
    queue.claim_next(seam()).await.unwrap().unwrap();
    assert!(!queue.has_pending().await.unwrap());
    assert!(queue.claim_next(seam()).await.unwrap().is_none());
    assert!(
        queue.claim_all().is_empty(),
        "bulk claim cannot bypass the claimed head"
    );
}

#[tokio::test]
async fn contradictory_delivery_does_not_consume_the_local_grant() {
    let queue = SteeringQueue::default();
    queue.enqueue(item("q1")).unwrap();
    let grant = queue.claim_next(seam()).await.unwrap().unwrap();
    let delivery = SteeringDelivery {
        qid: "other".into(),
        claim_id: grant.claim_id.clone(),
        revision: grant.revision,
        turn_id: "t1".into(),
        seam: "A".into(),
        user_n: Some(3),
    };
    assert!(queue.delivered(delivery).await.is_err());
    queue.claim_failed(grant).await.unwrap();
    assert_eq!(queue.len(), 1);
}

#[test]
fn sequence_regression_is_recovery_not_a_valid_edit() {
    let rows = events(vec![
        ("queue_added", 5, added("q1")),
        (
            "queue_updated",
            4,
            json!({"qid":"q1", "text":"late", "state":"queued", "revision":2}),
        ),
    ]);
    assert!(SteeringLedger::from_journal_events(&rows).requires_recovery());
    assert_eq!(steering_boot_action(&rows, false), BootAction::StartNothing);
}

#[test]
fn claim_identity_cannot_authorize_two_items() {
    let rows = events(vec![
        ("queue_added", 1, added("q1")),
        ("queue_added", 2, added("q2")),
        ("queue_claimed", 3, claim("q1")),
        ("queue_claimed", 4, claim("q2")),
    ]);
    let ledger = SteeringLedger::from_journal_events(&rows);
    assert!(ledger.get("q2").unwrap().claim.is_none());
    assert!(ledger.requires_recovery());
}

#[test]
fn daemon_ack_without_user_does_not_resolve_a_durable_claim() {
    let rows = events(vec![
        ("queue_added", 1, added("q1")),
        ("queue_claimed", 2, claim("q1")),
        (
            "queue_injected",
            3,
            json!({"qid":"q1", "state":"injected", "claim_id":"c1", "revision":1}),
        ),
    ]);
    let ledger = SteeringLedger::from_journal_events(&rows);
    assert!(ledger.requires_recovery());
    assert_eq!(
        ledger.get("q1").unwrap().state,
        SteeringState::UncertainClaim
    );
}

#[test]
fn missing_claim_metadata_cannot_silently_resolve_a_durable_claim() {
    let rows = events(vec![
        ("queue_added", 1, added("q1")),
        ("queue_claimed", 2, claim("q1")),
        ("user", 3, json!({"steer_qid":"q1", "text":"q1"})),
    ]);
    let ledger = SteeringLedger::from_journal_events(&rows);
    assert!(ledger.requires_recovery());
    assert_eq!(
        ledger.get("q1").unwrap().state,
        SteeringState::Delivered,
        "durable model-visible evidence must still prevent redelivery"
    );
}

#[test]
fn delivery_validation_binds_turn_seam_and_journal_order() {
    let claim = SteeringClaim {
        claim_id: "c1".into(),
        revision: 1,
        turn_id: Some("t1".into()),
        seam: Some("A".into()),
        n: Some(5),
    };
    let matching = SteeringDelivery {
        qid: "q1".into(),
        claim_id: "c1".into(),
        revision: 1,
        turn_id: "t1".into(),
        seam: "A".into(),
        user_n: Some(6),
    };
    assert!(check_delivery(&claim, &matching).is_ok());
    for invalid in [
        SteeringDelivery {
            turn_id: "other".into(),
            ..matching.clone()
        },
        SteeringDelivery {
            seam: "C".into(),
            ..matching.clone()
        },
        SteeringDelivery {
            user_n: Some(5),
            ..matching.clone()
        },
    ] {
        assert!(check_delivery(&claim, &invalid).is_err(), "{invalid:?}");
    }
}
