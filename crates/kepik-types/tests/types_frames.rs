//! Versioned-frame handling: the wire has been flattened over time while
//! remaining backward-readable. These tests pin the exact contract the daemon
//! and terminal client share, including the legacy `type`-wrapped frames and
//! the flat Python error envelope.

use kepik_types::*;
use serde_json::json;

#[test]
fn native_response_frame_is_flat_and_unwrapped() {
    let request = RpcRequest::new(1, "version", json!({}));
    let frame = ServerFrame::response(RpcResponse::ok(&request, json!({"ok": true})));
    let encoded = serde_json::to_value(frame).unwrap();
    assert!(encoded.get("type").is_none());
    assert_eq!(encoded["result"]["ok"], true);
}

#[test]
fn native_event_frame_is_flat_and_unwrapped() {
    let frame = ServerFrame::Event {
        event: WireEvent::live("s1", 3, "text", json!({"text": "hello"})),
    };
    let encoded = serde_json::to_value(frame).unwrap();
    assert!(encoded.get("type").is_none());
    assert_eq!(encoded["event"], "text");
    assert_eq!(encoded["session"], "s1");
    assert_eq!(encoded["text"], "hello");
    assert!(encoded.get("payload").is_none());
}

#[test]
fn legacy_tagged_event_frame_remains_readable() {
    let frame: ServerFrame = serde_json::from_value(json!({
        "type": "event",
        "event": {
            "session_id": "s1",
            "event": "text",
            "payload": {"text": "hello"}
        }
    }))
    .unwrap();
    let ServerFrame::Event { event } = frame else {
        panic!("legacy tagged event must parse as a streamed event");
    };
    assert_eq!(event.session_id, "s1");
    assert_eq!(event.event, "text");
}

#[test]
fn legacy_tagged_error_frame_remains_readable_as_error() {
    // The TUI daemon client treats `Error` and `Event` the same for streamed
    // frames, but the variant must be preserved so an error is not misread as
    // a normal event by a consumer that distinguishes them.
    let frame: ServerFrame = serde_json::from_value(json!({
        "type": "error",
        "event": {
            "event": "error",
            "session": "session",
            "wire_revision": 3,
            "payload": {"error": "stream failed"}
        }
    }))
    .unwrap();
    let ServerFrame::Error { event } = frame else {
        panic!("legacy tagged error must parse as an error frame");
    };
    assert_eq!(event.event, "error");
    assert_eq!(event.wire_revision, Some(3));
    assert_eq!(event.payload["error"], "stream failed");
}

#[test]
fn flat_uncorrelated_error_is_an_event_not_a_response() {
    let frame: ServerFrame = serde_json::from_value(json!({
        "event": "error",
        "error": "turn failed"
    }))
    .unwrap();
    assert!(
        matches!(frame, ServerFrame::Event { event } if event.event == "error" && event.payload["error"] == "turn failed")
    );
}

#[test]
fn correlated_flat_python_error_normalizes_to_a_response() {
    let frame: ServerFrame = serde_json::from_value(json!({
        "event": "error",
        "error": "cannot open session",
        "req_id": 7,
        "id": 7
    }))
    .unwrap();
    let ServerFrame::Response { response } = frame else {
        panic!("correlated Python error must be a response");
    };
    assert_eq!(response.req_id, Some(json!(7)));
    assert_eq!(response.id, Some(json!(7)));
    assert_eq!(response.result, None);
    let error = response.error.unwrap();
    assert_eq!(error.code, "python_daemon_error");
    assert_eq!(error.message, "cannot open session");
}

#[test]
fn wire_revision_is_preserved_and_absent_in_old_frames() {
    let modern: WireEvent = serde_json::from_value(json!({
        "session": "s",
        "event": "text",
        "wire_revision": 9,
        "payload": {"text": "hi"}
    }))
    .unwrap();
    assert_eq!(modern.wire_revision, Some(9));

    let legacy: WireEvent = serde_json::from_value(json!({
        "session": "s",
        "event": "text",
        "payload": {"text": "hi"}
    }))
    .unwrap();
    assert_eq!(legacy.wire_revision, None);

    // `new` and `live` constructors stamp the current revision.
    assert_eq!(
        WireEvent::new("s", 1, "text", json!({})).wire_revision,
        Some(1)
    );
    assert_eq!(
        WireEvent::live("s", 1, "text", json!({})).wire_revision,
        Some(1)
    );
}

#[test]
fn session_alias_and_event_id_alias_are_accepted_on_the_wire() {
    // `session` (flat daemon) and `session_id` (legacy tagged) both decode;
    // `event_id` and `server_event_id` both decode.
    for source in [
        json!({"session": "s", "event": "text", "event_id": "e-1", "payload": {"text": "hi"}}),
        json!({"session_id": "s", "event": "text", "server_event_id": "e-1", "payload": {"text": "hi"}}),
    ] {
        let event: WireEvent = serde_json::from_value(source).unwrap();
        assert_eq!(event.session_id, "s");
        assert_eq!(event.server_event_id.as_deref(), Some("e-1"));
    }
}

#[test]
fn server_frame_dispatch_does_not_leak_the_type_discriminant() {
    // The `type` field is a transport discriminant, not event content; a
    // tagged event must not carry `type` into its extra map after decode.
    let frame: ServerFrame = serde_json::from_value(json!({
        "type": "event",
        "event": {"session_id": "s", "event": "text", "payload": {"text": "hi"}}
    }))
    .unwrap();
    let ServerFrame::Event { event } = frame else {
        panic!("expected event");
    };
    assert!(!event.extra.contains_key("type"));
    assert!(event.payload.get("type").is_none());
}

#[test]
fn rpc_request_round_trip_is_stable_for_the_native_shape() {
    let request: RpcRequest = serde_json::from_value(json!({
        "req_id": 1,
        "method": "chat",
        "params": {"session": "s1", "text": "hello"}
    }))
    .unwrap();
    let encoded = serde_json::to_value(request).unwrap();
    // Re-encoding flattens params into top-level fields (native shape).
    assert_eq!(encoded["req_id"], 1);
    assert_eq!(encoded["method"], "chat");
    assert_eq!(encoded["session"], "s1");
    assert_eq!(encoded["text"], "hello");
    assert!(encoded.get("params").is_none());
}

#[test]
fn rpc_request_accepts_top_level_arguments_without_a_params_key() {
    let request: RpcRequest = serde_json::from_value(json!({
        "method": "attach",
        "session": "s1",
        "since_event_n": 9
    }))
    .unwrap();
    assert_eq!(request.params["session"], "s1");
    assert_eq!(request.params["since_event_n"], 9);
}

#[test]
fn rpc_request_keeps_null_req_id_from_winning_over_a_real_id() {
    let request: RpcRequest = serde_json::from_value(json!({
        "req_id": null,
        "id": "legacy-7",
        "method": "attach",
        "session": "s1"
    }))
    .unwrap();
    assert_eq!(request.correlation_id(), Some(&json!("legacy-7")));
}
