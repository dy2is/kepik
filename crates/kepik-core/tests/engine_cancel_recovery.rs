//! Recovery must distinguish a settled observation from a cancelled effect.
use kepik_core::{
    recover_events, recover_native_events, Journal, NativeJournal, RecoveryDisposition,
};
use serde_json::json;
use tempfile::tempdir;

#[test]
fn engine_cancel_recovery_classifies_receipt_prefixes_on_both_backends() {
    for (status, expected) in [
        ("slate", RecoveryDisposition::Interrupted),
        ("succeeded", RecoveryDisposition::Interrupted),
        ("aborted", RecoveryDisposition::Interrupted),
        ("uncertain", RecoveryDisposition::Uncertain),
        ("future_status", RecoveryDisposition::Uncertain),
    ] {
        let home = tempdir().unwrap();
        let mut flat = Journal::new(home.path(), "flat").unwrap();
        let mut native = NativeJournal::create(home.path().join("native/events.jsonl")).unwrap();
        let rows = [
            ("turn_start", json!({"turn_id":"t"})),
            ("user", json!({"turn_id":"t","text":"inspect"})),
            ("provider_request", json!({"turn_id":"t","request_id":"r"})),
            ("provider_done", json!({"turn_id":"t","request_id":"r"})),
            (
                "assistant",
                json!({"turn_id":"t","request_id":"r","tool_calls":[{"id":"c","name":"read","arguments":{"path":"a.txt"}}]}),
            ),
            ("action", json!({"turn_id":"t","call_id":"c","name":"read"})),
            (
                "tool_result",
                json!({"turn_id":"t","call_id":"c","name":"read","status":status,"executed":false}),
            ),
            (
                "turn_end",
                json!({"turn_id":"t","reason":"interrupted","status":"cancelled"}),
            ),
        ];
        for (index, (kind, fields)) in rows.into_iter().enumerate() {
            flat.emit(kind, fields.clone()).unwrap();
            native
                .append(kind, fields.as_object().unwrap().clone())
                .unwrap();
            let flat_events = flat.read_all().unwrap();
            let flat_summary = recover_events(&flat_events).unwrap();
            let native_summary = recover_native_events(native.events()).unwrap();
            assert_eq!(flat_summary, native_summary, "{status}, prefix {index}");
            if index == 5 {
                assert_eq!(flat_summary.disposition, RecoveryDisposition::Uncertain);
                assert!(flat_summary.requires_operator_review());
                assert_eq!(flat_summary.pending_call_ids, vec!["c"]);
            }
            if index == 6 && expected == RecoveryDisposition::Interrupted {
                assert_eq!(flat_summary.disposition, RecoveryDisposition::Resumable);
                assert!(flat_summary.can_resume_without_repeating_effects());
                assert_eq!(flat_summary.completed_call_ids, vec!["c"]);
            }
            if index == 7 {
                assert_eq!(flat_summary.disposition, expected, "{status}");
                assert_eq!(
                    flat_summary.requires_operator_review(),
                    expected == RecoveryDisposition::Uncertain
                );
                assert!(!flat_summary.can_resume_without_repeating_effects());
            }
        }
    }
}

#[test]
fn engine_mutation_recovery_requires_linked_receipts_on_both_backends() {
    for (case, tool) in [
        ("valid", "write"),
        ("valid", "edit"),
        ("no action", "write"),
        ("no start", "edit"),
        ("no result", "write"),
        ("late start", "edit"),
        ("duplicate start", "write"),
        ("foreign terminal", "edit"),
        ("wrong action link", "write"),
        ("wrong start hash", "edit"),
        ("wrong start tool", "edit"),
        ("wrong effect", "write"),
        ("wrong attempt", "edit"),
        ("unknown status", "write"),
        ("mutation failed", "edit"),
        ("missing executed", "write"),
        ("timeout", "write"),
        ("timeout after start", "edit"),
        ("denied", "edit"),
        ("not executed", "write"),
        ("legacy refusal", "write"),
    ] {
        let home = tempdir().unwrap();
        let mut flat = Journal::new(home.path(), "flat").unwrap();
        let mut native = NativeJournal::create(home.path().join("native/events.jsonl")).unwrap();
        let mut append = |kind, fields: serde_json::Value| {
            flat.emit(kind, fields.clone()).unwrap();
            native
                .append(kind, fields.as_object().unwrap().clone())
                .unwrap();
        };
        append("turn_start", json!({"turn_id":"t"}));
        append(
            "assistant",
            json!({"tool_calls":[{"id":"c","name":tool,"arguments":{}}]}),
        );
        let mut start = json!({
            "call_id":"c","tool":tool,"args_hash":"sha256:a","effect_id":"effect:sha256:a",
            "attempt":1,"action_id":"ev:2","executed":true
        });
        let mut result = json!({
            "call_id":"c","tool":tool,"effect_id":"effect:sha256:a","attempt":1,
            "action_id":"ev:2","executed":true,"status":"succeeded"
        });
        match case {
            "wrong action link" => result["action_id"] = json!("ev:0"),
            "wrong start hash" => start["args_hash"] = json!("sha256:b"),
            "wrong start tool" => start["tool"] = json!("read"),
            "wrong effect" => result["effect_id"] = json!("effect:sha256:b"),
            "wrong attempt" => start["attempt"] = json!(2),
            "unknown status" => result["status"] = json!("future_status"),
            "mutation failed" => result["status"] = json!("failed"),
            "missing executed" => {
                result.as_object_mut().unwrap().remove("executed");
            }
            "timeout" | "timeout after start" | "denied" | "not executed" => {
                result["executed"] = json!(false);
                result["status"] = json!(if case == "not executed" {
                    "not_executed"
                } else {
                    "denied"
                });
                if case.starts_with("timeout") {
                    result["meta"] = json!({"outcome":"approval_timeout"});
                }
            }
            "legacy refusal" => {
                result = json!({"call_id":"c","name":tool,"executed":false,"status":"rejected"});
            }
            _ => {}
        }
        if !matches!(case, "legacy refusal" | "no action") {
            append(
                "action",
                json!({
                    "protocol":"kepik.receipt.v1","call_id":"c","tool":tool,"args_hash":"sha256:a",
                    "effect_id":"effect:sha256:a","attempt":1,"executed":false
                }),
            );
        }
        if !matches!(
            case,
            "legacy refusal"
                | "no action"
                | "no start"
                | "late start"
                | "timeout"
                | "denied"
                | "not executed"
        ) {
            append("effect_started", start.clone());
        }
        if case != "no result" {
            append("tool_result", result);
        }
        if case == "foreign terminal" {
            append(
                "tool_result",
                json!({"call_id":"other","tool":"read","action_id":"ev:2","status":"succeeded"}),
            );
        }
        if matches!(case, "late start" | "duplicate start") {
            append("effect_started", start);
        }
        append("turn_end", json!({"reason":"done"}));
        let recovery = recover_events(&flat.read_all().unwrap()).unwrap();
        assert_eq!(
            recovery,
            recover_native_events(native.events()).unwrap(),
            "{case}"
        );
        let confirmed = matches!(
            case,
            "valid" | "timeout" | "denied" | "not executed" | "legacy refusal"
        );
        assert_eq!(recovery.requires_operator_review(), !confirmed, "{case}");
        if confirmed {
            assert_eq!(
                recovery.disposition,
                RecoveryDisposition::Completed,
                "{case}"
            );
            if case != "legacy refusal" {
                assert_eq!(recovery.completed_call_ids, vec!["c"], "{case}");
            }
        } else {
            assert_eq!(
                recovery.disposition,
                RecoveryDisposition::Uncertain,
                "{case}"
            );
            assert!(!recovery.can_resume_without_repeating_effects(), "{case}");
            assert!(recovery.completed_call_ids.is_empty(), "{case}");
        }
    }
}
