//! Enum wire representation and the closed-vs-open contract.
//!
//! Enums that are part of a storage/retention contract (`ProviderArtifactRaw`,
//! `ProviderTerminalStatus`) are closed: an unknown tag errors so a client never
//! silently misreads a newer daemon's variant. Small discriminant enums are
//! encoded as snake_case strings so additive reads stay readable.

use kepik_types::*;
use serde_json::json;

#[test]
fn gate_kind_is_a_snake_case_string() {
    assert_eq!(
        serde_json::to_value(GateKind::Approval).unwrap(),
        json!("approval")
    );
    assert_eq!(serde_json::to_value(GateKind::Ask).unwrap(), json!("ask"));
    assert_eq!(
        serde_json::from_value::<GateKind>(json!("approval")).unwrap(),
        GateKind::Approval
    );
    assert!(serde_json::from_value::<GateKind>(json!("future_gate")).is_err());
}

#[test]
fn lifecycle_variants_have_exact_wire_strings() {
    for (variant, wire) in [
        (ProviderArtifactLifecycle::Observed, "observed"),
        (ProviderArtifactLifecycle::Committed, "committed"),
        (ProviderArtifactLifecycle::Error, "error"),
        (ProviderArtifactLifecycle::Cancelled, "cancelled"),
        (ProviderArtifactLifecycle::NotRetained, "not_retained"),
    ] {
        assert_eq!(serde_json::to_value(variant).unwrap(), json!(wire));
        assert_eq!(
            serde_json::from_value::<ProviderArtifactLifecycle>(json!(wire)).unwrap(),
            variant
        );
    }
}

#[test]
fn replay_disposition_variants_have_exact_wire_strings() {
    for (variant, wire) in [
        (ProviderArtifactReplayDisposition::Exact, "exact"),
        (ProviderArtifactReplayDisposition::BestEffort, "best_effort"),
        (ProviderArtifactReplayDisposition::Never, "never"),
    ] {
        assert_eq!(serde_json::to_value(variant).unwrap(), json!(wire));
        assert_eq!(
            serde_json::from_value::<ProviderArtifactReplayDisposition>(json!(wire)).unwrap(),
            variant
        );
    }
}

#[test]
fn raw_encoding_variants_have_exact_wire_strings() {
    assert_eq!(
        serde_json::to_value(ProviderArtifactRawEncoding::Utf8).unwrap(),
        json!("utf8")
    );
    assert_eq!(
        serde_json::to_value(ProviderArtifactRawEncoding::Base64).unwrap(),
        json!("base64")
    );
}

#[test]
fn raw_storage_tag_discriminates_protected_vs_bounded() {
    let protected: ProviderArtifactRaw = serde_json::from_value(json!({
        "storage": "protected_ref",
        "reference": "artifact://session/1",
        "digest": "sha256:opaque",
        "byte_len": 90_000
    }))
    .unwrap();
    assert!(matches!(
        protected,
        ProviderArtifactRaw::ProtectedRef { .. }
    ));

    let bounded: ProviderArtifactRaw = serde_json::from_value(json!({
        "storage": "bounded_raw",
        "encoding": "utf8",
        "data": "opaque",
        "byte_len": 6,
        "digest": "sha256:abc"
    }))
    .unwrap();
    assert!(matches!(bounded, ProviderArtifactRaw::BoundedRaw { .. }));

    // The tag is required; a bare object has no safe default.
    assert!(serde_json::from_value::<ProviderArtifactRaw>(json!({
        "reference": "artifact://x", "digest": "sha256:x", "byte_len": 1
    }))
    .is_err());
}

#[test]
fn terminal_status_tag_discriminates_all_variants() {
    let completed: ProviderTerminalStatus =
        serde_json::from_value(json!({"status": "completed", "finish": {"reason": "stop"}}))
            .unwrap();
    assert!(matches!(
        completed,
        ProviderTerminalStatus::Completed { .. }
    ));

    let incomplete: ProviderTerminalStatus =
        serde_json::from_value(json!({"status": "incomplete", "incomplete": {"reason": "eof"}}))
            .unwrap();
    assert!(matches!(
        incomplete,
        ProviderTerminalStatus::Incomplete { .. }
    ));

    let error: ProviderTerminalStatus = serde_json::from_value(
        json!({"status": "error", "error": {"class": "net", "message": "x"}}),
    )
    .unwrap();
    assert!(matches!(error, ProviderTerminalStatus::Error { .. }));

    let cancelled: ProviderTerminalStatus =
        serde_json::from_value(json!({"status": "cancelled", "cancellation": {"reason": "user"}}))
            .unwrap();
    assert!(matches!(
        cancelled,
        ProviderTerminalStatus::Cancelled { .. }
    ));
}

#[test]
fn integer_sizes_preserve_wide_sequences() {
    // journal_n / event_n / byte_len must survive full u64 range, and the
    // schema_version tag must stay a u16-sized value, not be widened.
    let event: WireEvent = serde_json::from_value(json!({
        "session_id": "s",
        "event": "text",
        "journal_n": 18_446_744_073_709_551_615u64,
        "event_n": 18_446_744_073_709_551_615u64,
        "payload": {"text": "hi"}
    }))
    .unwrap();
    assert_eq!(event.journal_n, Some(u64::MAX));
    assert_eq!(event.event_n, Some(u64::MAX));
    let encoded = serde_json::to_value(event).unwrap();
    assert_eq!(encoded["journal_n"], json!(u64::MAX));

    let artifact: ProviderArtifact = serde_json::from_value(json!({
        "schema_version": 65_535u64,
        "identity": {
            "artifact_id": "a", "provider": "p", "route": "r", "model": "m"
        },
        "lifecycle": "observed",
        "replay": "exact",
        "digest": "sha256:d"
    }))
    .unwrap();
    assert_eq!(artifact.schema_version, u16::MAX);
}

#[test]
fn opaque_ids_preserve_json_type_across_round_trip() {
    // Correlation IDs are opaque: a string, number, or object must come back
    // with the same JSON type, never stringified.
    for id in [json!(7), json!("legacy-7"), json!({"n": 1})] {
        let request: RpcRequest =
            serde_json::from_value(json!({"id": id, "method": "ping", "params": {}})).unwrap();
        let response = RpcResponse::ok(&request, json!({}));
        let encoded = serde_json::to_value(response).unwrap();
        assert_eq!(encoded["req_id"], id, "opaque id changed JSON type");
    }
}
