use kepik_core::Journal;
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::sync::{Arc, Barrier};
use tempfile::tempdir;

const MIXED_OPEN: &[u8] = include_bytes!("fixtures/journal/mixed_open.jsonl");
const COMPLETED: &[u8] = include_bytes!("fixtures/journal/completed.jsonl");
const FOREIGN_APPEND: &[u8] = include_bytes!("fixtures/journal/foreign_append.jsonl");
const TORN_SUFFIX: &[u8] = include_bytes!("fixtures/journal/torn_suffix.txt");
const CORRUPT_MIDDLE: &[u8] = include_bytes!("fixtures/journal/corrupt_middle.jsonl");
const NATIVE_ENVELOPE: &[u8] = include_bytes!("fixtures/journal/native_envelope.jsonl");
const MIXED_OPEN_PROJECTION: &[u8] = include_bytes!("fixtures/journal/mixed_open_projection.json");

fn write_fixture(home: &std::path::Path, session_id: &str, bytes: &[u8]) -> std::path::PathBuf {
    let session_dir = home.join("sessions").join(session_id);
    fs::create_dir_all(&session_dir).unwrap();
    let journal_path = session_dir.join("events.jsonl");
    fs::write(&journal_path, bytes).unwrap();
    journal_path
}

#[test]
fn mixed_fixture_preserves_open_world_fields_and_open_turn_liveness() {
    let home = tempdir().unwrap();
    write_fixture(home.path(), "mixed", MIXED_OPEN);

    let journal = Journal::open_existing(home.path(), "mixed").unwrap();
    let events = journal.read_all().unwrap();
    assert_eq!(events.len(), 9);
    assert!(journal.turn_is_open());
    assert_eq!(events[0].get("future_meta").unwrap()["retained"], true);
    assert_eq!(
        events[1].get("text").unwrap(),
        "Inspect λ and keep the unknown fields."
    );
    assert!(events[2].get("thinking_signature").is_some());
    assert_eq!(
        events[2]
            .get("tool_calls")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(events[4].get("future_receipt").unwrap()["v"], 1);
    assert_eq!(events[7].kind(), Some("steer"));
    assert_eq!(events[8].get("steer_qid").unwrap(), "fixture-qid");
    assert_eq!(
        events
            .iter()
            .map(|event| event.n().unwrap())
            .collect::<Vec<_>>(),
        (0..9).collect::<Vec<_>>()
    );
}

#[test]
fn completed_fixture_is_not_live_after_reopen() {
    let home = tempdir().unwrap();
    write_fixture(home.path(), "complete", COMPLETED);

    let journal = Journal::open_existing(home.path(), "complete").unwrap();
    assert!(!journal.turn_is_open());
    assert_eq!(
        journal.read_all().unwrap().last().unwrap().kind(),
        Some("turn_end")
    );
}

#[test]
fn metadata_projection_merges_updates_and_excludes_event_envelope_fields() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "metadata").unwrap();
    journal
        .emit(
            "meta",
            serde_json::json!({"cwd":"/workspace","model":"old","extra":{"x":1}}),
        )
        .unwrap();
    journal
        .emit(
            "meta",
            serde_json::json!({"model":"new","profile":"guided"}),
        )
        .unwrap();
    let meta = journal.meta();
    assert_eq!(meta["cwd"], "/workspace");
    assert_eq!(meta["model"], "new");
    assert_eq!(meta["profile"], "guided");
    assert_eq!(meta["extra"]["x"], 1);
    assert!(!meta.contains_key("n"));
    assert!(!meta.contains_key("ts"));
    assert!(!meta.contains_key("kind"));
}

#[test]
fn reader_absorbs_foreign_append_and_preserves_original_bytes() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "foreign").unwrap();
    journal
        .emit("user", serde_json::json!({"text":"base"}))
        .unwrap();
    let path = journal.events_path().to_path_buf();
    let base = fs::read(&path).unwrap();
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(FOREIGN_APPEND)
        .unwrap();
    let expected = fs::read(&path).unwrap();

    journal.refresh().unwrap();
    let events = journal.read_all().unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[1].get("text").unwrap(), "foreign complete append");
    assert_eq!(events[2].kind(), Some("future_event"));
    assert_eq!(
        events[2].get("array").unwrap(),
        &serde_json::json!([1, "x", false])
    );
    assert!(expected.starts_with(&base));
    assert_eq!(fs::read(path).unwrap(), expected);
}

#[test]
fn refresh_preserves_complete_foreign_events_before_a_torn_suffix_then_writer_repairs_it() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "torn-foreign").unwrap();
    journal
        .emit("user", serde_json::json!({"text":"base"}))
        .unwrap();
    let path = journal.events_path().to_path_buf();
    let torn_suffix = TORN_SUFFIX.strip_suffix(b"\n").unwrap_or(TORN_SUFFIX);
    let mut foreign_tail = FOREIGN_APPEND.to_vec();
    foreign_tail.extend_from_slice(torn_suffix);
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&foreign_tail)
        .unwrap();
    let before_read = fs::read(&path).unwrap();

    journal.refresh().unwrap();
    assert_eq!(journal.read_all().unwrap().len(), 3);
    assert_eq!(
        fs::read(&path).unwrap(),
        before_read,
        "refresh must not repair or truncate"
    );
    assert_eq!(journal.warnings().len(), 1);

    journal
        .emit("turn_end", serde_json::json!({"reason":"recovered"}))
        .unwrap();
    let events = journal.read_all().unwrap();
    assert_eq!(events.len(), 4);
    assert_eq!(events.last().unwrap().n(), Some(3));
    let archived = fs::read_dir(journal.session_dir())
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("torn-"))
        .expect("writer must preserve the abandoned suffix");
    assert_eq!(fs::read(archived.path()).unwrap(), torn_suffix);
    let disk_events = fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        disk_events
            .iter()
            .map(|event| event["n"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        (0..4).collect::<Vec<_>>()
    );
}

#[test]
fn malformed_middle_record_and_native_envelope_fail_closed() {
    let home = tempdir().unwrap();
    write_fixture(home.path(), "middle-corrupt", CORRUPT_MIDDLE);
    assert_eq!(
        Journal::open_existing(home.path(), "middle-corrupt")
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );

    write_fixture(home.path(), "native", NATIVE_ENVELOPE);
    assert_eq!(
        Journal::open_existing(home.path(), "native")
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn corrupt_refresh_does_not_replace_the_last_good_in_memory_projection() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "projection-stays-good").unwrap();
    journal
        .emit("user", serde_json::json!({"text":"safe"}))
        .unwrap();
    let path = journal.events_path().to_path_buf();
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"not-json\n")
        .unwrap();
    let error = journal.refresh().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert_eq!(journal.read_all().unwrap().len(), 1);
    assert_eq!(journal.read_all().unwrap()[0].get("text").unwrap(), "safe");
}

#[test]
fn valid_json_without_final_newline_is_readable_and_next_append_is_separated() {
    let home = tempdir().unwrap();
    let path = write_fixture(
        home.path(),
        "no-final-lf",
        br#"{"n":0,"ts":1,"kind":"user","text":"complete"}"#,
    );
    let mut journal = Journal::open_existing(home.path(), "no-final-lf").unwrap();
    assert_eq!(journal.read_all().unwrap().len(), 1);
    journal
        .emit("turn_end", serde_json::json!({"reason":"done"}))
        .unwrap();
    let raw = fs::read(&path).unwrap();
    let lines = raw
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        serde_json::from_slice::<Value>(lines[0]).unwrap()["kind"],
        "user"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(lines[1]).unwrap()["kind"],
        "turn_end"
    );
}

#[test]
fn two_independent_writers_allocate_dense_unique_event_numbers() {
    let home = tempdir().unwrap();
    let root = home.path().to_path_buf();
    let initial = Journal::new(&root, "concurrent").unwrap();
    drop(initial);
    let barrier = Arc::new(Barrier::new(3));
    let mut writers = Vec::new();
    for writer_id in 0..2 {
        let root = root.clone();
        let barrier = barrier.clone();
        writers.push(std::thread::spawn(move || {
            let mut journal = Journal::open_existing(root, "concurrent").unwrap();
            barrier.wait();
            for index in 0..25 {
                journal
                    .emit(
                        "writer_fact",
                        serde_json::json!({"writer":writer_id,"index":index}),
                    )
                    .unwrap();
            }
        }));
    }
    barrier.wait();
    for writer in writers {
        writer.join().unwrap();
    }

    let journal = Journal::open_existing(&root, "concurrent").unwrap();
    let events = journal.read_all().unwrap();
    assert_eq!(events.len(), 50);
    assert_eq!(
        events
            .iter()
            .map(|event| event.n().unwrap())
            .collect::<Vec<_>>(),
        (0..50).collect::<Vec<_>>()
    );
    let mut unique = std::collections::HashSet::new();
    assert!(events.iter().all(|event| unique.insert((
        event.get("writer").unwrap().as_u64().unwrap(),
        event.get("index").unwrap().as_u64().unwrap()
    ))));
}

#[test]
fn local_append_followed_by_foreign_append_does_not_duplicate_cached_events() {
    let home = tempdir().unwrap();
    let mut local = Journal::new(home.path(), "local-foreign").unwrap();
    for index in 0..3 {
        local
            .emit("local", serde_json::json!({"index":index}))
            .unwrap();
    }
    let mut foreign = Journal::open_existing(home.path(), "local-foreign").unwrap();
    foreign
        .emit("foreign", serde_json::json!({"index":3}))
        .unwrap();
    local.refresh().unwrap();
    assert_eq!(local.read_all().unwrap().len(), 4);
    local.emit("local", serde_json::json!({"index":4})).unwrap();
    assert_eq!(
        local
            .read_all()
            .unwrap()
            .iter()
            .map(|event| event.n().unwrap())
            .collect::<Vec<_>>(),
        (0..5).collect::<Vec<_>>()
    );
    let reopened = Journal::open_existing(home.path(), "local-foreign")
        .unwrap()
        .read_all()
        .unwrap();
    let without_ts = |events: &[kepik_core::journal::JournalEvent]| {
        events
            .iter()
            .map(|event| {
                let mut value = event.to_value();
                value.as_object_mut().unwrap().remove("ts");
                value
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        without_ts(&reopened),
        without_ts(&local.read_all().unwrap())
    );
}

#[test]
fn refresh_does_not_silently_skip_a_terminated_blank_line() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "blank").unwrap();
    journal
        .emit("user", serde_json::json!({"text":"ok"}))
        .unwrap();
    OpenOptions::new()
        .append(true)
        .open(journal.events_path())
        .unwrap()
        .write_all(b"\n{\"n\":1,\"kind\":\"assistant\",\"text\":\"after blank\"}\n")
        .unwrap();
    assert_eq!(
        journal.refresh().unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(journal.read_all().unwrap().len(), 1);
}

#[test]
fn fork_never_appends_into_an_existing_destination_or_parent() {
    let home = tempdir().unwrap();
    let mut parent = Journal::new(home.path(), "parent").unwrap();
    parent
        .emit("user", serde_json::json!({"text":"parent"}))
        .unwrap();
    let mut child = Journal::new(home.path(), "child").unwrap();
    child
        .emit("user", serde_json::json!({"text":"child"}))
        .unwrap();
    let before_parent = fs::read(parent.events_path()).unwrap();
    let before_child = fs::read(child.events_path()).unwrap();
    assert_eq!(
        parent.fork("child", None).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        parent.fork("parent", None).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(parent.events_path()).unwrap(), before_parent);
    assert_eq!(fs::read(child.events_path()).unwrap(), before_child);
}

#[test]
fn compact_projection_manifest_for_mixed_fixture_matches_golden() {
    let home = tempdir().unwrap();
    write_fixture(home.path(), "projection", MIXED_OPEN);
    let journal = Journal::open_existing(home.path(), "projection").unwrap();
    let projection = serde_json::json!({
        "event_count": journal.read_all().unwrap().len(),
        "kinds": journal.read_all().unwrap().iter().map(|event| event.kind().unwrap()).collect::<Vec<_>>(),
        "open_turn": journal.turn_is_open(),
        "meta": journal.meta(),
        "last_user": journal.read_all().unwrap().iter().rev().find(|event| event.kind() == Some("user")).unwrap().to_value(),
    });
    let golden: Value = serde_json::from_slice(MIXED_OPEN_PROJECTION).unwrap();
    assert_eq!(projection, golden);
}

#[test]
fn invalid_utf8_is_tolerated_only_in_an_unterminated_final_suffix() {
    let home = tempdir().unwrap();
    let prefix = b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"ok\"}\n";
    let mut final_torn = prefix.to_vec();
    final_torn.extend_from_slice(b"{\"n\":1,\"kind\":\"");
    final_torn.push(0xff);
    let path = write_fixture(home.path(), "utf8-tail", &final_torn);
    let before = fs::read(&path).unwrap();
    let journal = Journal::open_existing(home.path(), "utf8-tail").unwrap();
    assert_eq!(journal.read_all().unwrap().len(), 1);
    assert_eq!(fs::read(path).unwrap(), before);

    let mut terminated = prefix.to_vec();
    terminated.extend_from_slice(b"{\"n\":1,\"kind\":\"");
    terminated.push(0xff);
    terminated.push(b'\n');
    write_fixture(home.path(), "utf8-middle", &terminated);
    assert_eq!(
        Journal::open_existing(home.path(), "utf8-middle")
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}
