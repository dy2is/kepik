use serde_json::Value;
use std::collections::HashSet;

const CASES: &str = include_str!("fixtures/engine/differential_cases.json");

#[test]
fn engine_trace_manifest_has_exact_unique_and_consistent_contracts() {
    let manifest: Value = serde_json::from_str(CASES).unwrap();
    assert_eq!(manifest["schema"], "kepik.compat.engine/1");
    let cases = manifest["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 13);
    let mut ids = HashSet::new();
    assert!(cases.iter().all(|case| case["id"]
        .as_str()
        .unwrap()
        .chars()
        .all(|ch| ch.is_ascii_lowercase() || ch == '_')));
    for case in cases {
        assert!(
            ids.insert(case["id"].as_str().unwrap()),
            "duplicate case id"
        );
        let trace = case["journal_kinds"].as_array().unwrap();
        assert_eq!(trace.first().unwrap(), "turn_start");
        let mut position = 0;
        for kind in case["required_kinds"].as_array().unwrap() {
            let offset = trace[position..]
                .iter()
                .position(|actual| actual == kind)
                .expect("required kinds must be an ordered subsequence of the exact trace");
            position += offset + 1;
        }
        if case["id"] == "resume_facts" {
            assert!(!trace.iter().any(|kind| kind == "turn_end"));
            assert_eq!(case["terminal"], "uncertain");
        } else {
            assert_eq!(trace.last().unwrap(), "turn_end");
            assert_eq!(trace.iter().filter(|kind| *kind == "turn_end").count(), 1);
        }
    }
    assert!(!CASES.contains("api_key"));
    assert!(!CASES.contains("sk-"));
}
