//! An operator acknowledgement closes recovery; it is not a mutation receipt.

use std::sync::{Arc, Mutex};

use kepik_core::journal::Journal;
use kepik_core::tools::{ReceiptLedger, ToolErrorKind};
use kepik_core::{ToolCallEnvelope, ToolResult, ToolStatus};
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, WireEvent};
use serde_json::{json, Value};
use tempfile::tempdir;

async fn rpc(daemon: &Daemon, method: &str, params: Value) -> Value {
    let response = daemon
        .handle_request(RpcRequest::new(method, method, params))
        .await;
    response
        .result
        .unwrap_or_else(|| panic!("{method} failed: {:?}", response.error))
}

#[tokio::test]
async fn acknowledged_history_does_not_present_an_unverified_write_as_success() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config.provider_base_url.clear();
    config.provider_api_key.clear();
    let daemon = Daemon::new(config).unwrap();
    let created = rpc(&daemon, "new", json!({"cwd": workspace.path()})).await;
    let session = created["session"]["session_id"].as_str().unwrap();
    let params = json!({"session_id": session});

    const CONTROL: &str = "complete-write";
    const INCOMPLETE: &str = "missing-start-write";
    const UNCERTAIN: &str = "uncertain-write";
    const CONTROL_TEXT: &str = "Wrote control.txt";
    const INCOMPLETE_TEXT: &str = "Wrote incomplete.txt";
    {
        let mut journal = Journal::open_existing(state.path(), session).unwrap();
        journal
            .emit("turn_start", json!({"turn_id":"synthetic-turn"}))
            .unwrap();
        journal
            .emit(
                "user",
                json!({"turn_id":"synthetic-turn", "text":"Write two sample files."}),
            )
            .unwrap();
        let journal = Arc::new(Mutex::new(journal));
        let ledger = ReceiptLedger::new(journal.clone());
        for (id, path, text, has_start, status) in [
            (
                CONTROL,
                "control.txt",
                CONTROL_TEXT,
                true,
                ToolStatus::Succeeded,
            ),
            (
                INCOMPLETE,
                "incomplete.txt",
                INCOMPLETE_TEXT,
                false,
                ToolStatus::Succeeded,
            ),
            (
                UNCERTAIN,
                "uncertain.txt",
                "Provider fixture: publication not confirmed",
                true,
                ToolStatus::Uncertain,
            ),
        ] {
            let call = ToolCallEnvelope {
                protocol: "kepik.tool.v1".into(),
                call_id: id.into(),
                session_id: session.into(),
                tool: "write".into(),
                arguments: json!({"path": path, "content": "sample"}),
                turn_start_event: None,
                deadline_ms: None,
                parent_call_id: None,
                extra: Default::default(),
            };
            let action = ledger.action(&call, "approved").unwrap();
            if has_start {
                ledger.effect_started(&call, &action).unwrap();
            }
            // Only journal records are written, not the files they describe.
            let uncertain = status == ToolStatus::Uncertain;
            let mut result = ToolResult::new(&call, status, true, text.into());
            if uncertain {
                result.error_kind = Some(ToolErrorKind::Uncertain);
            }
            result.meta = json!({"diff":text});
            let receipt = ledger.result(&result, &action).unwrap();
            if !has_start {
                journal
                    .lock()
                    .unwrap()
                    .emit(
                        "stream_result",
                        json!({
                            "event":"result", "event_n":50, "turn_id":"synthetic-turn",
                            "payload":{
                                "call_id":id, "tool":"write", "receipt_id":receipt,
                                "status":"succeeded", "executed":true, "text":text,
                                "meta":{"diff":text}
                            }
                        }),
                    )
                    .unwrap();
            }
        }
    }

    let before = rpc(&daemon, "attach", params.clone()).await;
    assert_eq!(before["recovery_required"], true);
    assert_eq!(before["recovery"]["completed_call_ids"], json!([CONTROL]));
    assert_eq!(
        before["recovery"]["pending_call_ids"],
        json!([INCOMPLETE, UNCERTAIN])
    );
    let spool: Vec<WireEvent> = serde_json::from_value(before["live_tail"].clone()).unwrap();
    let spooled_claim = spool
        .iter()
        .find(|row| row.event == "result" && row.payload["call_id"] == INCOMPLETE)
        .unwrap();
    assert_unverified(&spooled_claim.payload);

    // B2: both in-doubt writes need an explicit decision; silence is refused
    // and writes nothing. "unknown" records the decision without claiming an
    // outcome.
    let silent = daemon
        .handle_request(RpcRequest::new("recover-silent", "recover", params.clone()))
        .await
        .error
        .expect("undecided in-doubt writes must block acknowledgement");
    assert!(silent.message.contains(INCOMPLETE), "{silent:?}");
    assert!(silent.message.contains(UNCERTAIN), "{silent:?}");
    assert!(
        silent.message.contains("applied | not_applied | unknown"),
        "{silent:?}"
    );
    let acknowledgement = rpc(
        &daemon,
        "recover",
        json!({
            "session_id": session,
            "settlements": {INCOMPLETE: "unknown", UNCERTAIN: "unknown"},
        }),
    )
    .await;
    assert_eq!(acknowledgement["acknowledged"], true);
    assert_eq!(acknowledgement["closed_open_turn"], true);
    assert_eq!(acknowledgement["recovery_required"], false);
    assert_eq!(workspace.path().read_dir().unwrap().count(), 0);

    let after = rpc(&daemon, "attach", params.clone()).await;
    assert_eq!(after["recovery_required"], false);
    assert_eq!(after["recovery"]["disposition"], "interrupted");
    assert_eq!(after["recovery"]["completed_call_ids"], json!([CONTROL]));

    let replay: Vec<WireEvent> = serde_json::from_value(after["replay"].clone()).unwrap();
    let result = |call_id: &str| {
        assert!(replay
            .iter()
            .any(|row| row.event == "action" && row.payload["call_id"] == call_id));
        replay
            .iter()
            .find(|row| row.event == "tool_result" && row.payload["call_id"] == call_id)
            .unwrap_or_else(|| panic!("attach must explain the outcome for {call_id}"))
    };
    let control_row = result(CONTROL);
    let control = &control_row.payload;
    assert_eq!(control["status"], "succeeded");
    assert_eq!(control["executed"], true);
    assert_eq!(control["text"], CONTROL_TEXT);
    assert_eq!(control["meta"]["diff"], CONTROL_TEXT);
    assert_unverified(&result(INCOMPLETE).payload);
    assert_unverified(&result(UNCERTAIN).payload);

    // A result-only suffix cannot verify its own prerequisites. Projection must
    // classify against the prefix before cutting off the action and start.
    let cursor = control_row.journal_n.unwrap() - 1;
    let suffix = rpc(
        &daemon,
        "attach",
        json!({"session_id":session,"since_event_n":cursor}),
    )
    .await;
    let suffix: Vec<WireEvent> = serde_json::from_value(suffix["replay"].clone()).unwrap();
    assert!(suffix
        .iter()
        .any(|row| row.journal_n == control_row.journal_n && row.payload["status"] == "succeeded"));
    let projected = suffix
        .iter()
        .find(|row| row.event == "tool_result" && row.payload["call_id"] == INCOMPLETE)
        .unwrap();
    assert_unverified(&projected.payload);

    let raw = rpc(&daemon, "history", params).await;
    let raw = raw["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "tool_result" && row["call_id"] == INCOMPLETE)
        .unwrap();
    assert_eq!(raw["status"], "succeeded");
    assert_eq!(raw["text"], INCOMPLETE_TEXT);
    assert_eq!(raw["executed"], true);
}

fn assert_unverified(payload: &Value) {
    assert_eq!(payload["status"], "uncertain");
    assert_eq!(payload["error_kind"], "uncertain");
    if payload.get("settled_by").and_then(Value::as_str) == Some("operator") {
        // The operator's "unknown" is a durable, attributed decision: still
        // uncertain, never presented as an outcome.
        let text = payload["text"].as_str().unwrap();
        assert!(text.contains("operator could not determine"), "{text}");
        assert!(!text.contains("Wrote incomplete.txt"));
        return;
    }
    assert!(payload.get("executed").is_none());
    assert!(payload.get("meta").is_none());
    let text = payload["text"].as_str().unwrap();
    assert!(text.starts_with(
        "Mutation outcome unverified: the recorded receipts do not establish what happened."
    ));
    assert!(!text.contains("Wrote incomplete.txt"));
}
