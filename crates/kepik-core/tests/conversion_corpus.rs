//! One-way conversion contracts. These never activate a runtime or touch home.
use kepik_core::journal::JournalEvent;
use kepik_core::{
    recover_events, recover_native_events, stage_legacy_session, verify_native_session,
    NativeJournal,
};
use serde_json::{Map, Value};
use std::fs;
use tempfile::tempdir;

const MIXED: &[u8] = include_bytes!("fixtures/journal/mixed_open.jsonl");
const COMPLETED: &[u8] = include_bytes!("fixtures/journal/completed.jsonl");

fn source_events(bytes: &[u8]) -> Vec<Value> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}

#[test]
fn conversion_preserves_every_field_and_recovery_meaning_in_fixture_corpus() {
    let root = tempdir().unwrap();
    for (name, bytes) in [("mixed", MIXED), ("completed", COMPLETED)] {
        let source = root.path().join(format!("{name}.jsonl"));
        fs::write(&source, bytes).unwrap();
        let destination = root.path().join(name);
        let staged = stage_legacy_session(&source, &destination).unwrap();
        let journal = NativeJournal::open(destination.join("events.jsonl")).unwrap();
        let original = source_events(bytes);
        let snapshot = journal.snapshot();
        let mut metadata = Map::new();
        let mut open_turn = false;
        for event in &original {
            match event["kind"].as_str().unwrap() {
                "meta" => metadata.extend(
                    event
                        .as_object()
                        .unwrap()
                        .iter()
                        .filter(|(key, _)| !matches!(key.as_str(), "kind" | "ts" | "n"))
                        .map(|(key, value)| (key.clone(), value.clone())),
                ),
                "user" => open_turn = true,
                "turn_end" => open_turn = false,
                _ => {}
            }
        }
        assert_eq!(snapshot.metadata, metadata);
        assert_eq!(snapshot.open_turn, open_turn);
        assert_eq!(snapshot.event_count, original.len());
        assert_eq!(journal.events().len(), original.len());
        // This mapping is independent of the converter's helper. Unknown
        // nested fields, tool batch order and signatures cannot be dropped.
        for (position, (native, original)) in journal.events().iter().zip(&original).enumerate() {
            assert_eq!(native.seq, position as u64);
            assert_eq!(native.kind, original["kind"]);
            assert_eq!(native.ts, original["ts"].as_f64().unwrap());
            assert_eq!(native.legacy.as_ref(), Some(original));
            let payload = original
                .as_object()
                .unwrap()
                .iter()
                .filter(|(field, _)| !matches!(field.as_str(), "n" | "ts" | "kind"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<Map<_, _>>();
            assert_eq!(native.payload, payload);
        }
        let original = original
            .into_iter()
            .map(|value| JournalEvent {
                fields: value.as_object().unwrap().clone(),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            recover_native_events(journal.events()).unwrap(),
            recover_events(&original).unwrap()
        );
        assert_eq!(staged.verification.imported_events_match_source, Some(true));
        assert_eq!(fs::read(&source).unwrap(), bytes);
    }
}

#[test]
fn conversion_keeps_torn_source_bytes_and_verification_rejects_a_torn_native_copy() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.jsonl");
    let mut bytes = COMPLETED.to_vec();
    bytes.extend_from_slice(b"{\"kind\":\"unfinished");
    fs::write(&source, &bytes).unwrap();
    let destination = root.path().join("native");
    let staged = stage_legacy_session(&source, &destination).unwrap();
    assert_eq!(staged.manifest.warning_count, 1);
    assert_eq!(staged.manifest.warnings[0].kind, "torn_final_line");
    assert_eq!(staged.manifest.event_count, 4);
    assert_eq!(
        fs::read(destination.join("migration-source.jsonl")).unwrap(),
        bytes
    );
    let path = destination.join("events.jsonl");
    let mut native_bytes = fs::read(&path).unwrap();
    native_bytes.extend_from_slice(b"{\"schema\":");
    fs::write(&path, &native_bytes).unwrap();
    assert!(!verify_native_session(&destination).unwrap().valid);
    assert_eq!(
        fs::read(&path).unwrap(),
        native_bytes,
        "verification must not repair evidence"
    );
    assert_eq!(fs::read(source).unwrap(), bytes);
}

#[test]
fn prototype_import_retains_original_envelope_and_inspect_predicts_conversion() {
    let root = tempdir().unwrap();
    let source = root.path().join("prototype.jsonl");
    let original = serde_json::json!({"timestamp":"2026-10-19T12:00:00Z","event_type":"user_prompt","data":{"text":"retained","n":"payload-not-position"},"unknown":"kept in provenance"});
    fs::write(&source, format!("{original}\n")).unwrap();
    let inspected = kepik_core::inspect_legacy(&source).unwrap();
    let destination = root.path().join("native");
    let staged = stage_legacy_session(&source, &destination).unwrap();
    let journal = NativeJournal::open(destination.join("events.jsonl")).unwrap();
    assert_eq!(inspected.event_count as u64, staged.manifest.event_count);
    assert_eq!(inspected.warnings, staged.manifest.warnings);
    assert_eq!(journal.events()[0].kind, "user");
    assert_eq!(journal.events()[0].payload["n"], "payload-not-position");
    assert_eq!(journal.events()[0].legacy.as_ref(), Some(&original));
}

#[test]
fn python_timestamp_and_unknown_float_values_survive_exact_binary_roundtrip() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.jsonl");
    let bytes =
        b"{\"n\":0,\"kind\":\"user\",\"ts\":1792418734.9092433,\"future\":1792418734.9092433}\n";
    fs::write(&source, bytes).unwrap();
    let parsed: Value = serde_json::from_slice(bytes).unwrap();
    let expected = 1792418734.9092433_f64;
    assert_eq!(parsed["ts"].as_f64().unwrap().to_bits(), expected.to_bits());
    let destination = root.path().join("native");
    stage_legacy_session(&source, &destination).unwrap();
    let journal = NativeJournal::open(destination.join("events.jsonl")).unwrap();
    assert_eq!(journal.events()[0].ts.to_bits(), expected.to_bits());
    assert_eq!(
        journal.events()[0].payload["future"]
            .as_f64()
            .unwrap()
            .to_bits(),
        expected.to_bits()
    );
    assert_eq!(
        journal.events()[0].legacy.as_ref().unwrap()["ts"],
        parsed["ts"]
    );
}
