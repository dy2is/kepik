use kepik_core::Journal;
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::Write;
use tempfile::tempdir;

fn disk_events(journal: &Journal) -> Vec<Value> {
    fs::read_to_string(journal.events_path())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn torn_tail_is_archived_before_append_and_replay_is_idempotent() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "torn-tail").unwrap();
    journal
        .emit("user", serde_json::json!({"text": "hello"}))
        .unwrap();

    let torn = br#"{"n":1,"ts":2,"kind":"assistant","text":"unfinished"#;
    OpenOptions::new()
        .append(true)
        .open(journal.events_path())
        .unwrap()
        .write_all(torn)
        .unwrap();

    let mut reopened = Journal::open_existing(home.path(), "torn-tail").unwrap();
    assert_eq!(reopened.event_count(), 1);
    assert_eq!(reopened.warnings().len(), 1);
    reopened
        .emit("turn_end", serde_json::json!({"reason": "done"}))
        .unwrap();

    let archived = fs::read_dir(journal.session_dir())
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("torn-"))
        .expect("append must preserve the torn suffix");
    assert_eq!(fs::read(archived.path()).unwrap(), torn);
    assert_eq!(reopened.event_count(), 2);
    assert_eq!(disk_events(&reopened).len(), 2);

    let first_replay = Journal::open_existing(home.path(), "torn-tail")
        .unwrap()
        .read_all()
        .unwrap();
    let second_replay = Journal::open_existing(home.path(), "torn-tail")
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(first_replay, second_replay);
    assert_eq!(first_replay.len(), 2);
}

#[test]
fn append_reloads_a_rotated_file_before_allocating_the_next_event() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "rotated").unwrap();
    journal
        .emit("user", serde_json::json!({"text": "old"}))
        .unwrap();
    let path = journal.events_path().to_path_buf();
    let rotated = path.with_file_name("events.1.jsonl");
    fs::rename(&path, &rotated).unwrap();
    fs::write(
        &path,
        br#"{"n":0,"ts":10,"kind":"user","text":"replacement"}
"#,
    )
    .unwrap();

    let event = journal
        .emit("assistant", serde_json::json!({"text": "new"}))
        .unwrap();
    assert_eq!(event.n(), Some(1));
    assert_eq!(journal.event_count(), 2);
    assert_eq!(
        journal.read_all().unwrap()[0].get("text"),
        Some(&Value::String("replacement".into()))
    );
    assert_eq!(
        disk_events(&journal)
            .iter()
            .map(|event| event["n"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert!(
        rotated.exists(),
        "rotation must not delete the previous segment"
    );
}

#[test]
fn refresh_replay_does_not_duplicate_a_complete_foreign_append() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "replay").unwrap();
    journal
        .emit("user", serde_json::json!({"text": "base"}))
        .unwrap();
    OpenOptions::new()
        .append(true)
        .open(journal.events_path())
        .unwrap()
        .write_all(
            br#"{"n":1,"ts":2,"kind":"assistant","text":"foreign"}
"#,
        )
        .unwrap();

    journal.refresh().unwrap();
    let first = journal.read_all().unwrap();
    journal.refresh().unwrap();
    let second = journal.read_all().unwrap();
    assert_eq!(first, second);
    assert_eq!(second.len(), 2);
}

#[test]
fn partial_append_at_every_byte_boundary_remains_recoverable() {
    let base = br#"{"n":0,"kind":"user","text":"base"}"#;
    let append = b"\n{\"n\":1,\"kind\":\"assistant\",\"text\":\"next\"}\n";
    for cut in 0..=append.len() {
        let home = tempdir().unwrap();
        let journal = Journal::new(home.path(), "partial").unwrap();
        let bytes = [base.as_slice(), &append[..cut]].concat();
        fs::write(journal.events_path(), &bytes).unwrap();
        let mut replay = Journal::open_existing(home.path(), "partial").unwrap();
        let count = replay.event_count();
        replay.refresh().unwrap();
        replay.refresh().unwrap();
        assert_eq!(replay.event_count(), count, "cut {cut}");
        assert_eq!(
            fs::read(replay.events_path()).unwrap(),
            bytes,
            "read-only cut {cut}"
        );
        let event = replay.emit("turn_end", serde_json::json!({})).unwrap();
        assert_eq!(event.n(), Some(count as u64), "cut {cut}");
        let first = replay.read_all().unwrap();
        replay.refresh().unwrap();
        assert_eq!(replay.read_all().unwrap(), first, "cut {cut}");
        assert_eq!(
            Journal::open_existing(home.path(), "partial")
                .unwrap()
                .read_all()
                .unwrap(),
            first
        );
        let disk = disk_events(&replay);
        assert_eq!(disk.len(), count + 1, "cut {cut}");
        for (n, row) in disk.iter().enumerate() {
            assert_eq!(row["n"].as_u64(), Some(n as u64), "cut {cut}");
        }
    }
}

#[test]
fn terminated_corruption_is_never_truncated_or_archived() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "corrupt").unwrap();
    journal.emit("user", serde_json::json!({})).unwrap();
    OpenOptions::new()
        .append(true)
        .open(journal.events_path())
        .unwrap()
        .write_all(b"{broken}\n")
        .unwrap();
    let before = fs::read(journal.events_path()).unwrap();
    assert_eq!(
        journal.refresh().unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(
        journal
            .emit("turn_end", serde_json::json!({}))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(fs::read(journal.events_path()).unwrap(), before);
    assert!(!fs::read_dir(journal.session_dir())
        .unwrap()
        .map(Result::unwrap)
        .any(|entry| entry.file_name().to_string_lossy().starts_with("torn-")));
}

#[cfg(unix)]
#[test]
fn replay_and_append_refuse_symlink_and_fifo_targets() {
    use std::os::unix::fs::symlink;
    for fifo in [false, true] {
        let home = tempdir().unwrap();
        let mut journal = Journal::new(home.path(), "nonregular").unwrap();
        journal.emit("user", serde_json::json!({})).unwrap();
        fs::remove_file(journal.events_path()).unwrap();
        let target = home.path().join("target");
        fs::write(&target, b"unchanged").unwrap();
        if fifo {
            let path = std::ffi::CString::new(journal.events_path().as_os_str().as_encoded_bytes())
                .unwrap();
            // SAFETY: path is a NUL-terminated CString valid for this call.
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        } else {
            symlink(&target, journal.events_path()).unwrap();
        }
        assert!(journal.refresh().is_err());
        assert!(journal.emit("assistant", serde_json::json!({})).is_err());
        assert!(Journal::open_existing(home.path(), "nonregular").is_err());
        assert_eq!(fs::read(target).unwrap(), b"unchanged");
    }
}
