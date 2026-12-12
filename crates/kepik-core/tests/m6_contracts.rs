use kepik_core::tools::model::ToolIntent;
use kepik_core::tools::registry::{builtin_descriptor, read_tool_schema};
use kepik_core::tools::{builtin_descriptors, ToolDescriptor, ToolEffect};
use kepik_core::{ToolCallEnvelope, ToolResult, ToolStatus};
use serde_json::{json, Map, Value};

fn validate(descriptor: &ToolDescriptor, value: &Value) -> Result<(), String> {
    descriptor.validate_arguments(value)
}

fn envelope(name: &str, arguments: Value) -> ToolCallEnvelope {
    ToolCallEnvelope {
        protocol: "kepik.tool.v1".into(),
        call_id: "call-7".into(),
        session_id: "session-3".into(),
        tool: name.into(),
        arguments,
        turn_start_event: Some(42),
        deadline_ms: Some(5_000),
        parent_call_id: None,
        extra: Map::new(),
    }
}

#[test]
fn descriptors_are_deterministic_and_closed_world() {
    let first = builtin_descriptors(false);
    let second = builtin_descriptors(false);
    assert_eq!(first, second);
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );

    let names = first
        .iter()
        .map(|descriptor| descriptor.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        ["read", "glob", "grep", "list_dir", "edit", "write", "exec", "proc", "fetch"]
    );
    assert!(first.iter().all(|descriptor| {
        descriptor.input_schema["type"] == "object"
            && descriptor.input_schema["additionalProperties"] == false
            && descriptor.output_schema["type"] == "object"
            && descriptor.output_schema["additionalProperties"] == false
    }));
}

#[test]
fn read_descriptor_is_the_provider_schema_source() {
    let read = builtin_descriptor("read").expect("read is registered");
    let advertised = read_tool_schema();
    assert_eq!(advertised.name, "read");
    assert_eq!(advertised.description, read.description);
    assert_eq!(advertised.input_schema, read.input_schema);
    assert_eq!(
        advertised.input_schema["properties"]["limit"]["maximum"],
        20_000
    );
    assert_eq!(advertised.input_schema["additionalProperties"], false);
}

#[test]
fn strict_input_schemas_reject_unknown_fields_and_out_of_bounds_values() {
    let read = builtin_descriptor("read").unwrap();
    assert!(validate(&read, &json!({"path":"src/lib.rs","limit":20000})).is_ok());
    assert!(validate(&read, &json!({"path":"src/lib.rs","limit":20001})).is_err());
    assert!(validate(&read, &json!({"path":"src/lib.rs","limit":0})).is_err());
    assert!(validate(&read, &json!({"path":"","limit":1})).is_err());
    assert!(validate(&read, &json!({"path":"src/lib.rs","surprise":true})).is_err());
    assert!(kepik_core::tools::registry::validate_builtin_arguments(
        "unknown_tool",
        &json!({"path":"src/lib.rs"})
    )
    .is_err());

    let exec = builtin_descriptor("exec").unwrap();
    assert!(validate(
        &exec,
        &json!({"cmd":"true","timeout_ms":300000,"cited_paths":["src/lib.rs"]})
    )
    .is_ok());
    assert!(validate(&exec, &json!({"cmd":"true","timeout_ms":300001})).is_err());
    assert!(validate(&exec, &json!({"cmd":"true","cited_paths":vec!["x"; 33]})).is_err());

    let proc = builtin_descriptor("proc").unwrap();
    assert!(validate(
        &proc,
        &json!({"handle":"p:1","op":"logs","max_chars":100000})
    )
    .is_ok());
    assert!(validate(
        &proc,
        &json!({"handle":"p:1","op":"logs","max_chars":100001})
    )
    .is_err());
}

#[test]
fn intent_round_trip_is_canonical_and_result_matches_output_contract() {
    let call = envelope(
        "read",
        json!({"limit": 10, "_kepik_repeat_reason": "retry", "path": "src/lib.rs"}),
    );
    let intent = call.intent();
    assert_eq!(intent.arguments, json!({"limit":10,"path":"src/lib.rs"}));
    assert!(intent.has_valid_fingerprint());

    let encoded = serde_json::to_value(&intent).unwrap();
    assert_eq!(
        serde_json::from_value::<ToolIntent>(encoded.clone()).unwrap(),
        intent
    );
    let mut unknown = encoded.as_object().unwrap().clone();
    unknown.insert("unknown".into(), Value::Bool(true));
    assert!(serde_json::from_value::<ToolIntent>(Value::Object(unknown)).is_err());

    let result = intent.result(ToolStatus::Succeeded, true, "ok");
    let read_descriptor = builtin_descriptor("read").unwrap();
    assert!(read_descriptor.validate_result(&result).is_ok());
    assert_eq!(result.protocol, "kepik.tool-result.v1");
    assert_eq!(result.call_id, intent.call_id);
    assert_eq!(result.name, intent.tool);
}

#[test]
fn every_effectful_descriptor_stays_unavailable_while_m6_is_open() {
    for requested in [false, true] {
        for descriptor in builtin_descriptors(requested) {
            if descriptor.effect != ToolEffect::ReadOnly {
                assert!(
                    !descriptor.available,
                    "{} became available while M6 is open",
                    descriptor.name
                );
                assert!(
                    descriptor.reason.is_some(),
                    "{} lacks quarantine reason",
                    descriptor.name
                );
            }
        }
    }
}

#[test]
fn tool_result_round_trip_preserves_canonical_fields() {
    let call = envelope("edit", json!({"path":"a","old_str":"x","new_str":"y"}));
    let result = ToolResult::new(&call, ToolStatus::Denied, false, "denied".into());
    let encoded = serde_json::to_value(&result).unwrap();
    assert_eq!(encoded["protocol"], "kepik.tool-result.v1");
    assert_eq!(encoded["tool"], "edit");
    assert_eq!(
        serde_json::from_value::<ToolResult>(encoded).unwrap(),
        result
    );
}
