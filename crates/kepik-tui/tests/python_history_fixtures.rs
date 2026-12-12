//! Synthetic file fixtures for the read-only history projection boundary.
//! Files are decoded by the fixture harness, then passed to the same projector
//! used by daemon history replay; the projector never opens or writes a file.
#![cfg(unix)]

use kepik_tui::python_history::PythonHistoryProjector;
use serde_json::{json, Value};
use std::{fs, path::Path};

fn decode_fixture(path: &Path) -> Result<Vec<Value>, String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let contents = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    contents
        .lines()
        .enumerate()
        .map(|(index, line)| {
            serde_json::from_str(line).map_err(|error| format!("line {}: {error}", index + 1))
        })
        .collect()
}

#[test]
fn malformed_jsonl_line_is_rejected_before_projection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    fs::write(&path, b"{\"n\":1,\"kind\":\"user\"}\n{not-json\n").unwrap();
    assert!(decode_fixture(&path).unwrap_err().contains("line 2"));
}

#[test]
fn partial_record_rejects_the_whole_page_without_advancing_turn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    fs::write(
        &path,
        b"{\"n\":1,\"kind\":\"user\",\"text\":\"hello\"}\n{\"n\":2}\n",
    )
    .unwrap();
    let mut projector = PythonHistoryProjector::new("synthetic");
    let error = projector
        .adapt_history_page(&decode_fixture(&path).unwrap())
        .unwrap_err();
    assert_eq!(error.index, 1);
    assert!(!projector.is_turn_open());
    assert_eq!(
        projector
            .adapt_history_page(&[json!({"n": 1, "kind": "user"})])
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn invalid_utf8_and_missing_files_fail_without_lossy_decoding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    assert!(decode_fixture(&path).is_err());
    fs::write(&path, b"{\"n\":1,\"kind\":\"user\",\"text\":\"\xff\"}\n").unwrap();
    assert!(decode_fixture(&path).is_err());
}

#[test]
fn empty_file_projects_no_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    fs::write(&path, b"").unwrap();
    let mut projector = PythonHistoryProjector::new("synthetic");
    assert!(projector
        .adapt_history_page(&decode_fixture(&path).unwrap())
        .unwrap()
        .is_empty());
    assert!(!projector.is_turn_open());
}

#[test]
fn duplicate_or_reordered_ids_are_rejected_across_pages_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    fs::write(&path, b"{\"n\":1,\"kind\":\"user\"}\n{\"n\":3,\"kind\":\"assistant\"}\n{\"n\":3,\"kind\":\"turn_end\"}\n").unwrap();
    let rows = decode_fixture(&path).unwrap();
    let mut projector = PythonHistoryProjector::new("synthetic");
    projector.adapt_history_page(&rows[..1]).unwrap();
    let turn_id = projector.current_turn_id().unwrap().to_owned();
    let error = projector.adapt_history_page(&rows[1..]).unwrap_err();
    assert_eq!(error.index, 1);
    assert_eq!(projector.current_turn_id(), Some(turn_id.as_str()));
    assert_eq!(
        projector.adapt_history_page(&rows[1..2]).unwrap()[0].journal_n,
        Some(3)
    );
    for n in [3, 2] {
        let error = projector
            .adapt_history_page(&[json!({"n": n, "kind": "turn_end"})])
            .unwrap_err();
        assert_eq!(error.index, 0);
        assert_eq!(projector.current_turn_id(), Some(turn_id.as_str()));
    }
}

#[test]
fn huge_valid_row_projects_without_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    let text = "x".repeat(1024 * 1024);
    fs::write(
        &path,
        format!("{}\n", json!({"n":1,"kind":"user","text":text})),
    )
    .unwrap();
    let original = fs::read(&path).unwrap();
    let rows = decode_fixture(&path).unwrap();
    let mut projector = PythonHistoryProjector::new("synthetic");
    let events = projector.adapt_history_page(&rows).unwrap();
    assert_eq!(
        events[1].payload["text"].as_str().unwrap().len(),
        text.len()
    );
    assert_eq!(fs::read(&path).unwrap(), original);
}
