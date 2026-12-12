//! Additive forward-compat: a newer daemon may add fields, and an older client
//! must not discard them. The contract is per-type:
//!
//! - **Open-world** (`WireEvent`, `RpcResponse`, `ProviderArtifact` and its
//!   nested status/binding structs): unknown fields are preserved through
//!   `extra` and re-emitted.
//! - **Forward-tolerant** (`SessionSnapshot`, `PendingGate`, `DaemonVersion`):
//!   unknown fields are ignored on decode (they do not error), but are not
//!   re-emitted. These structs are server-produced answers, not pass-through
//!   envelopes.
//! - **Closed**: an unknown key that shadows a known field in a tagged union
//!   must fail loudly rather than be silently misread.

use kepik_types::*;
use serde_json::{json, Value};

#[test]
fn rpc_response_unknown_fields_are_preserved_in_extra() {
    let response: RpcResponse = serde_json::from_value(json!({
        "req_id": 1,
        "result": {"ok": true},
        "future_response": {"kept": true}
    }))
    .unwrap();
    assert_eq!(response.extra["future_response"]["kept"], true);
    let encoded = serde_json::to_value(response).unwrap();
    assert_eq!(encoded["future_response"]["kept"], true);
}

#[test]
fn wire_event_unknown_payload_and_envelope_fields_are_preserved() {
    // With an explicit `payload`, sibling unknown keys belong to the envelope.
    let event: WireEvent = serde_json::from_value(json!({
        "session_id": "s",
        "event": "future_event",
        "payload": {"value": 1},
        "future_envelope": {"kept": true}
    }))
    .unwrap();
    assert_eq!(event.extra["future_envelope"]["kept"], true);
    let encoded = serde_json::to_value(event).unwrap();
    assert_eq!(encoded["future_envelope"]["kept"], true);
}

#[test]
fn wire_event_without_payload_treats_unknown_fields_as_payload() {
    // No `payload` key: everything besides the typed columns is the payload,
    // mirroring the maintained flat daemon format.
    let event: WireEvent = serde_json::from_value(json!({
        "session_id": "s",
        "event": "text",
        "text": "hello",
        "future_text": {"kept": true}
    }))
    .unwrap();
    assert_eq!(event.payload["text"], "hello");
    assert_eq!(event.payload["future_text"]["kept"], true);
    assert!(event.extra.is_empty());
}

#[test]
fn provider_artifact_unknown_fields_are_preserved_across_every_nested_level() {
    let artifact: ProviderArtifact = serde_json::from_value(json!({
        "schema_version": PROVIDER_ARTIFACT_SCHEMA_VERSION,
        "identity": {
            "artifact_id": "a-1",
            "provider": "openai",
            "route": "responses",
            "model": "m",
            "future_identity": {"kept": 1}
        },
        "lifecycle": "committed",
        "replay": "exact",
        "digest": "sha256:abc",
        "binding": {
            "prefix_digest": "sha256:p",
            "model_family": "openai",
            "future_binding": {"kept": 2}
        },
        "terminal": {
            "status": "completed",
            "finish": {"reason": "stop", "future_finish": {"kept": 3}},
            "future_terminal": {"kept": 4}
        },
        "future_envelope": {"kept": 5}
    }))
    .unwrap();

    let binding = artifact.binding.as_ref().unwrap();
    assert_eq!(binding.extra["future_binding"]["kept"], 2);
    let terminal = artifact.terminal.as_ref().unwrap();
    let ProviderTerminalStatus::Completed { finish, extra } = terminal else {
        panic!("expected completed");
    };
    assert_eq!(finish.extra["future_finish"]["kept"], 3);
    assert_eq!(extra["future_terminal"]["kept"], 4);
    assert_eq!(artifact.extra["future_envelope"]["kept"], 5);

    let encoded = serde_json::to_string(&artifact).unwrap();
    assert!(encoded.contains("future_identity"));
    assert!(encoded.contains("future_binding"));
    assert!(encoded.contains("future_finish"));
    assert!(encoded.contains("future_terminal"));
    assert!(encoded.contains("future_envelope"));
}

#[test]
fn server_produced_answers_ignore_unknown_fields_without_error() {
    // Forward-tolerant: decode must not fail, but these types are not
    // pass-through envelopes and may drop the unknown key on re-encode.
    let _: DaemonVersion = serde_json::from_value(json!({
        "protocol": "kern/1",
        "schema_version": 1,
        "running_version": "0.6.0",
        "repo_version": "0.6.0",
        "features": [],
        "stale": false,
        "running": true,
        "future_daemon": {"kept": true}
    }))
    .unwrap();

    let snapshot: SessionSnapshot = serde_json::from_value(json!({
        "session": {
            "session_id": "s",
            "cwd": "/tmp",
            "title": "t",
            "model": "m",
            "view_only": false,
            "running": false,
            "last_event_n": 0,
            "future_summary": {"kept": true}
        },
        "replay": [],
        "queue": [],
        "pending_gates": [],
        "attach_revision": 0,
        "future_snapshot": {"kept": true}
    }))
    .unwrap();
    assert_eq!(snapshot.session.session_id, "s");

    let _: PendingGate = serde_json::from_value(json!({
        "gate_id": "g",
        "session_id": "s",
        "gate_kind": "approval",
        "description": "d",
        "future_gate": {"kept": true}
    }))
    .unwrap();
}

#[test]
fn unknown_tagged_union_variant_fails_loudly() {
    // A newer daemon must not introduce a storage tag that an older client
    // silently misinterprets; the enum is closed and unknown tags error.
    assert!(serde_json::from_value::<ProviderArtifactRaw>(json!({
        "storage": "future_storage",
        "reference": "artifact://x",
        "digest": "sha256:x",
        "byte_len": 1
    }))
    .is_err());

    assert!(serde_json::from_value::<ProviderTerminalStatus>(json!({
        "status": "future_status",
        "finish": {"reason": "stop"}
    }))
    .is_err());

    assert!(
        serde_json::from_value::<ProviderArtifactLifecycle>(json!("future_lifecycle")).is_err()
    );
}

#[test]
fn bounded_raw_size_guard_fires_on_decode_not_only_construction() {
    let oversized = json!({
        "storage": "bounded_raw",
        "encoding": "utf8",
        "data": "x".repeat(MAX_PROVIDER_ARTIFACT_RAW_BYTES + 1),
        "byte_len": (MAX_PROVIDER_ARTIFACT_RAW_BYTES + 1),
        "digest": "sha256:too-large"
    });
    assert!(serde_json::from_value::<ProviderArtifactRaw>(oversized).is_err());
}

#[test]
fn null_correlation_fields_never_become_opaque_ids() {
    let response: RpcResponse = serde_json::from_value(json!({
        "req_id": null,
        "id": null,
        "result": null
    }))
    .unwrap();
    assert_eq!(response.req_id, None);
    assert_eq!(response.id, None);
    let encoded = serde_json::to_value(response).unwrap();
    assert_eq!(encoded["req_id"], Value::Null);
    assert_eq!(encoded["id"], Value::Null);
}
