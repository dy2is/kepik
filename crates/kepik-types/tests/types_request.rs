//! RpcRequest wire-shape specifics: params can be carried as an explicit
//! object or flattened into top-level fields. The contract is that an explicit
//! `params` object is never corrupted by a same-named top-level field, and
//! that a params value named `method`/`req_id`/`id`/`params` cannot shadow a
//! real structural field.

use kepik_types::*;
use serde_json::json;

#[test]
fn explicit_params_object_wins_over_a_same_named_top_level_field() {
    // A client that sends both a standard `params` object and a top-level
    // convenience field with the same key must not have its explicit object
    // silently overwritten. The `params` key is the standard container; a
    // collision is a client bug, not a reason to corrupt the container.
    let request: RpcRequest = serde_json::from_value(json!({
        "req_id": 1,
        "method": "chat",
        "params": {"text": "from-params"},
        "text": "from-top-level"
    }))
    .unwrap();
    assert_eq!(request.params["text"], "from-params");
}

#[test]
fn params_value_named_method_cannot_shadow_the_structural_method() {
    let request: RpcRequest = serde_json::from_value(json!({
        "req_id": 1,
        "method": "replay",
        "params": {"method": "chat"}
    }))
    .unwrap();
    assert_eq!(request.method, "replay");
}

#[test]
fn params_value_named_req_id_cannot_shadow_the_correlation_field() {
    let request: RpcRequest = serde_json::from_value(json!({
        "req_id": 9,
        "method": "ping",
        "params": {"req_id": "bogus"}
    }))
    .unwrap();
    assert_eq!(request.req_id, Some(json!(9)));
}

#[test]
fn params_value_named_params_cannot_shadow_itself() {
    let request: RpcRequest = serde_json::from_value(json!({
        "req_id": 1,
        "method": "chat",
        "params": {"params": "opaque"}
    }))
    .unwrap();
    // The `params` key inside the params object is data, not a re-container.
    assert_eq!(request.params["params"], "opaque");
}
