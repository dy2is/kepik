//! Serialize → deserialize → serialize stability for every public wire type.
//!
//! These are the exact-bytes guarantees the daemon and terminal client rely on:
//! a value survives one wire hop and re-serializes to byte-identical JSON, so a
//! client can re-encode what it decoded without perturbing a fingerprint,
//! digest, or stable event identity.

use kepik_types::*;
use serde_json::{json, Map, Value};

fn btree() -> std::collections::BTreeMap<String, Value> {
    std::collections::BTreeMap::new()
}

fn assert_stable<T>(value: &T)
where
    T: serde::Serialize + for<'de> serde::Deserialize<'de> + std::fmt::Debug,
{
    let first = serde_json::to_string(value).unwrap();
    let decoded = serde_json::from_str::<T>(&first).unwrap();
    let second = serde_json::to_string(&decoded).unwrap();
    assert_eq!(first, second, "re-encoding changed the wire bytes");
}

#[test]
fn rpc_error_round_trips_exact_bytes() {
    assert_stable(&RpcError {
        code: "invalid_request".into(),
        message: "method missing".into(),
        data: Some(json!({"detail": 1})),
    });
}

#[test]
fn daemon_version_round_trips_exact_bytes() {
    assert_stable(&DaemonVersion {
        protocol: PROTOCOL.into(),
        schema_version: SCHEMA_VERSION,
        running_version: "0.6.0".into(),
        repo_version: "0.6.0".into(),
        features: vec!["queue".into(), "artifact".into()],
        stale: false,
        running: true,
        busy_detail: Some("attached".into()),
    });
}

#[test]
fn session_summary_round_trips_exact_bytes() {
    assert_stable(&SessionSummary {
        session_id: "s1".into(),
        cwd: "/tmp".into(),
        title: "title".into(),
        model: "gpt-6.2-sol".into(),
        owner: Some("alice".into()),
        view_only: false,
        running: true,
        last_event_n: 42,
    });
}

#[test]
fn session_snapshot_round_trips_exact_bytes() {
    assert_stable(&SessionSnapshot {
        session: SessionSummary {
            session_id: "s1".into(),
            cwd: "/tmp".into(),
            title: "title".into(),
            model: "gpt-6.2-sol".into(),
            owner: None,
            view_only: false,
            running: false,
            last_event_n: 0,
        },
        recovery_required: false,
        replay: vec![WireEvent::new("s1", 1, "text", json!({"text": "hi"}))],
        live_tail: vec![],
        queue: vec![json!({"qid": "q-1"})],
        pending_gates: vec![],
        attached_clients: 1,
        attach_revision: 7,
        recovery: None,
        context: Some(json!({"request_id": "r1"})),
    });
}

#[test]
fn pending_gate_round_trips_exact_bytes() {
    assert_stable(&PendingGate {
        gate_id: "ap-1".into(),
        session_id: "s1".into(),
        kind: GateKind::Ask,
        description: "approve this".into(),
        call_id: Some("call-1".into()),
        fingerprint: Some("fp".into()),
        preview: Some("diff".into()),
        options: vec!["yes".into(), "no".into()],
        multiple: true,
    });
}

#[test]
fn provider_artifact_identity_round_trips_exact_bytes() {
    assert_stable(&ProviderArtifactIdentity {
        artifact_id: "a-1".into(),
        provider: "openai".into(),
        route: "responses".into(),
        model: "m".into(),
        request_id: Some("req-1".into()),
        response_id: None,
        extra: btree(),
    });
}

#[test]
fn provider_artifact_binding_round_trips_exact_bytes() {
    assert_stable(&ProviderArtifactBinding {
        prefix_digest: "sha256:p".into(),
        model_family: "openai".into(),
        tool_schema_digest: Some("sha256:t".into()),
        call_id: Some("call-1".into()),
        block_ordinal: Some(2),
        binding_digest: Some("sha256:b".into()),
        mismatch: Some(ProviderArtifactBindingMismatch {
            field: "prefix_digest".into(),
            expected_digest: "sha256:e".into(),
            observed_digest: "sha256:o".into(),
            detail: None,
            extra: btree(),
        }),
        extra: btree(),
    });
}

#[test]
fn provider_artifact_bounded_raw_round_trips_exact_bytes() {
    assert_stable(&ProviderArtifactRaw::BoundedRaw {
        encoding: ProviderArtifactRawEncoding::Base64,
        data: "QUJD".into(),
        byte_len: 3,
        digest: "sha256:abc".into(),
        extra: btree(),
    });
}

#[test]
fn provider_artifact_protected_ref_round_trips_exact_bytes() {
    assert_stable(&ProviderArtifactRaw::ProtectedRef {
        reference: "artifact://session/1".into(),
        digest: "sha256:opaque".into(),
        byte_len: 90_000,
        extra: btree(),
    });
}

#[test]
fn context_usage_round_trips_exact_bytes() {
    assert_stable(&ContextUsage {
        input_tokens: 100,
        cache_read_input_tokens: Some(20),
        cache_creation_input_tokens: None,
        output_tokens: Some(30),
    });
}

#[test]
fn normalized_usage_round_trips_exact_bytes() {
    assert_stable(&NormalizedUsage {
        input_tokens: Some(100),
        output_tokens: Some(30),
        reasoning_tokens: Some(10),
        thought_tokens: None,
        cache_read_tokens: Some(20),
        cache_write_tokens: None,
        cache_creation_tokens: None,
        total_tokens: Some(130),
        extra: btree(),
    });
}

#[test]
fn every_terminal_status_variant_round_trips_exact_bytes() {
    for status in [
        ProviderTerminalStatus::Completed {
            finish: ProviderFinishStatus {
                reason: "stop".into(),
                provider_reason: Some("completed".into()),
                extra: btree(),
            },
            extra: btree(),
        },
        ProviderTerminalStatus::Incomplete {
            incomplete: ProviderIncompleteStatus {
                reason: "stream_ended".into(),
                detail: Some("eof".into()),
                extra: btree(),
            },
            extra: btree(),
        },
        ProviderTerminalStatus::Error {
            error: ProviderErrorStatus {
                class: "network".into(),
                message: "timeout".into(),
                code: Some("ETIMEDOUT".into()),
                request_id: Some("req-1".into()),
                retryable: Some(true),
                extra: btree(),
            },
            extra: btree(),
        },
        ProviderTerminalStatus::Cancelled {
            cancellation: ProviderCancellationStatus {
                reason: "user".into(),
                extra: btree(),
            },
            extra: btree(),
        },
    ] {
        assert_stable(&status);
    }
}

#[test]
fn full_provider_artifact_round_trips_exact_bytes() {
    assert_stable(&ProviderArtifact {
        schema_version: PROVIDER_ARTIFACT_SCHEMA_VERSION,
        identity: ProviderArtifactIdentity {
            artifact_id: "a-1".into(),
            provider: "openai".into(),
            route: "responses".into(),
            model: "m".into(),
            request_id: Some("req-1".into()),
            response_id: Some("resp-1".into()),
            extra: btree(),
        },
        lifecycle: ProviderArtifactLifecycle::Committed,
        replay: ProviderArtifactReplayDisposition::Exact,
        digest: "sha256:abc".into(),
        binding: None,
        raw: None,
        usage: Some(NormalizedUsage {
            input_tokens: Some(1),
            output_tokens: Some(1),
            reasoning_tokens: None,
            thought_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            cache_creation_tokens: None,
            total_tokens: Some(2),
            extra: btree(),
        }),
        terminal: Some(ProviderTerminalStatus::Completed {
            finish: ProviderFinishStatus {
                reason: "stop".into(),
                provider_reason: None,
                extra: btree(),
            },
            extra: btree(),
        }),
        extra: btree(),
    });
}

#[test]
fn wire_event_live_and_new_round_trip_exact_bytes() {
    // Payload-only events (the normal daemon shape) re-encode byte-identically,
    // including a payload-carried turn_id that is also typed metadata.
    let mut new_event =
        WireEvent::new("s1", 5, "assistant", json!({"turn_id": "t1", "text": "hi"}));
    new_event.origin_session = Some("origin".into());
    new_event.handle = Some("handle".into());
    assert_stable(&new_event);

    let live = WireEvent::live(
        "s1",
        9,
        "tool",
        json!({"call_id": "c1", "tool": "read", "arguments": {"path": "a"}}),
    );
    assert_stable(&live);
}

#[test]
fn flat_event_unknown_keys_survive_as_payload_data() {
    // A flat event has no envelope/payload split, so envelope-unknown keys
    // decode as payload data. The preservation guarantee is that no data is
    // dropped, even though the key is reclassified.
    let mut live = WireEvent::live("s1", 9, "tool", json!({"call_id": "c1"}));
    live.extra = Map::from_iter([("future_field".into(), json!({"kept": true}))]);
    let encoded = serde_json::to_string(&live).unwrap();
    let decoded: WireEvent = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded.payload["future_field"]["kept"], true);
    assert_eq!(decoded.payload["call_id"], "c1");
}

#[test]
fn rpc_response_ok_and_failure_round_trip_exact_bytes() {
    let request = RpcRequest::new(7, "version", json!({}));
    assert_stable(&RpcResponse::ok(&request, json!({"protocol": PROTOCOL})));
    assert_stable(&RpcResponse::failure(&request, "E", "boom"));
}
