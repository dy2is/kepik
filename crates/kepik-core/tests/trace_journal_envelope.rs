use kepik_core::journal::Journal;
use serde_json::{json, Value};
use tempfile::tempdir;

#[test]
fn trace_journal_preserves_additive_fields_and_stable_dense_order() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "trace-envelope").unwrap();

    journal
        .emit(
            "turn_start",
            json!({"turn_id": "t", "future_turn_flag": true}),
        )
        .unwrap();
    journal
        .emit(
            "user",
            json!({"text": "inspect", "future_user_note": "kept"}),
        )
        .unwrap();
    journal
        .emit(
            "provider_request",
            json!({"request_id": "r", "future_provider_metric": {"p95_ms": 12}}),
        )
        .unwrap();
    journal
        .emit("provider_done", json!({"request_id": "r"}))
        .unwrap();
    journal
        .emit(
            "assistant",
            json!({"text": "done", "future_assistant_note": [1, 2]}),
        )
        .unwrap();
    journal
        .emit(
            "turn_end",
            json!({"reason": "done", "future_terminal_note": "kept"}),
        )
        .unwrap();

    let reopened = Journal::open_existing(home.path(), "trace-envelope")
        .unwrap()
        .read_all()
        .unwrap();

    let kinds = reopened
        .iter()
        .map(|event| event.kind().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            "turn_start",
            "user",
            "provider_request",
            "provider_done",
            "assistant",
            "turn_end"
        ]
    );
    assert_eq!(
        reopened
            .iter()
            .map(|event| event.n().unwrap())
            .collect::<Vec<_>>(),
        (0..6).collect::<Vec<_>>()
    );
    assert!(reopened.iter().all(|event| event.get("ts").is_some()));
    assert_eq!(
        reopened[1].get("future_user_note"),
        Some(&Value::String("kept".into()))
    );
    assert_eq!(
        reopened[2].get("future_provider_metric"),
        Some(&json!({"p95_ms": 12}))
    );
    assert_eq!(
        reopened[4].get("future_assistant_note"),
        Some(&json!([1, 2]))
    );
    assert_eq!(
        reopened[5].get("future_terminal_note"),
        Some(&Value::String("kept".into()))
    );
}
