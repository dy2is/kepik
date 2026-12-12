use std::fs::{self, FileTimes, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::sync::Barrier;
use std::time::{Duration, SystemTime};

use kepik_core::storage::{Journal, NativeJournal};
use serde_json::{json, Map, Value};
use tempfile::tempdir;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn line(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap();
    bytes.push(b'\n');
    bytes
}

fn foreign_append(path: &Path, bytes: &[u8]) {
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(bytes).unwrap();
    file.sync_all().unwrap();
}

fn stamped(path: &Path) -> (Vec<u8>, SystemTime) {
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(42)))
        .unwrap();
    (
        fs::read(path).unwrap(),
        fs::metadata(path).unwrap().modified().unwrap(),
    )
}

fn assert_unchanged(path: &Path, before: &(Vec<u8>, SystemTime)) {
    assert_eq!(fs::read(path).unwrap(), before.0);
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), before.1);
}

fn archives(path: &Path) -> Vec<Vec<u8>> {
    fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("torn-"))
        .map(|entry| fs::read(entry.path()).unwrap())
        .collect()
}

fn native_row(template: &Value, seq: u64, data: Value) -> Value {
    let mut row = template.clone();
    row["seq"] = seq.into();
    row["event_id"] = format!("foreign-{seq}").into();
    row["payload"] = json!({"data": data});
    row
}

#[test]
fn readers_keep_torn_utf8_and_json_until_foreign_writer_completes_them() {
    for native in [false, true] {
        let temp = tempdir().unwrap();
        let (path, make_row) = open_fixture(temp.path(), native);
        let mut reader = Reader::open(temp.path(), &path, native);
        for (seq, marker) in [(2, "é"), (4, "split JSON")] {
            let complete = line(&make_row(seq - 1, json!("complete")));
            let split = line(&make_row(seq, json!(marker)));
            let boundary = if marker == "é" {
                split.iter().position(|&byte| byte == 0xc3).unwrap() + 1
            } else {
                split.iter().position(|&byte| byte == b'J').unwrap()
            };
            foreign_append(&path, &[complete.as_slice(), &split[..boundary]].concat());
            let before = stamped(&path);
            let reopened = Reader::open(temp.path(), &path, native);
            assert_eq!(reopened.count(), seq as usize);
            assert!(reopened.warns());
            for _ in 0..2 {
                reader.refresh().unwrap();
                assert_eq!(reader.count(), seq as usize);
                assert!(reader.warns());
                assert_unchanged(&path, &before);
                assert!(archives(&path).is_empty());
            }
            foreign_append(&path, &split[boundary..]);
            reader.refresh().unwrap();
            assert_eq!(reader.count(), seq as usize + 1);
            assert_eq!(reader.last_data(), json!(marker));
            assert!(!reader.warns());
        }
        // A terminated corrupt row is not a crash fragment. Keep the prior
        // projection and do not archive or change any bytes on error.
        foreign_append(&path, b"{\n");
        let before = stamped(&path);
        assert_eq!(reader.refresh().unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(reader.count(), 5);
        assert_eq!(reader.append().unwrap_err().kind(), ErrorKind::InvalidData);
        assert_unchanged(&path, &before);
        assert!(archives(&path).is_empty());
    }
}

#[test]
fn only_locked_writers_archive_the_exact_torn_suffix_before_appending() {
    for native in [false, true] {
        let temp = tempdir().unwrap();
        let (path, _) = open_fixture(temp.path(), native);
        let mut reader = Reader::open(temp.path(), &path, native);
        let prefix = fs::read(&path).unwrap();
        let torn = b"{\"future\":\"\xc3";
        foreign_append(&path, torn);
        let before = stamped(&path);
        reader.refresh().unwrap();
        assert!(reader.warns());
        assert_unchanged(&path, &before);
        assert!(archives(&path).is_empty());
        reader.append().unwrap();
        assert_eq!(archives(&path), [torn.to_vec()]);
        assert!(fs::read(&path).unwrap().starts_with(&prefix));
        assert_eq!(Reader::open(temp.path(), &path, native).count(), 2);
    }
}

#[test]
fn growing_flat_journal_revalidates_a_rewritten_prefix() {
    let temp = tempdir().unwrap();
    let (path, make_row) = open_fixture(temp.path(), false);
    let mut reader = Reader::open(temp.path(), &path, false);
    let replacement = [
        line(&make_row(0, json!("new"))),
        line(&make_row(1, json!("appended"))),
    ]
    .concat();
    assert!(replacement.len() > fs::metadata(&path).unwrap().len() as usize);
    // Truncate and rewrite the same inode with a prefix of identical length.
    fs::write(&path, &replacement).unwrap();
    reader.refresh().unwrap();
    let Reader::Flat(reader) = reader else {
        unreachable!()
    };
    assert_eq!(
        reader.read_all().unwrap()[0].get("data"),
        Some(&json!("new"))
    );
    assert_eq!(reader.event_count(), 2);
    assert_eq!(fs::read(path).unwrap(), replacement);
}

#[test]
fn independent_writers_assign_dense_flat_numbers_and_native_sequences() {
    for native in [false, true] {
        let temp = tempdir().unwrap();
        let (path, _) = open_fixture(temp.path(), native);
        let ready = Barrier::new(4);
        std::thread::scope(|threads| {
            for _ in 0..4 {
                threads.spawn(|| {
                    let mut writer = Reader::open(temp.path(), &path, native);
                    ready.wait();
                    for _ in 0..8 {
                        writer.append().unwrap();
                    }
                });
            }
        });
        let raw = fs::read_to_string(&path).unwrap();
        let key = if native { "seq" } else { "n" };
        let numbers: Vec<_> = raw
            .lines()
            .map(|row| {
                serde_json::from_str::<Value>(row).unwrap()[key]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(numbers, (0..33).collect::<Vec<_>>());
    }
}

#[test]
fn unknown_fields_survive_open_fork_and_reopen_in_both_formats() {
    let temp = tempdir().unwrap();
    let opaque = (0..48).fold(
        json!([null, true, -17, "hélice"]),
        |data, depth| json!({format!("future_{depth}"): [data]}),
    );
    let mut flat = Journal::new(temp.path(), "flat").unwrap();
    flat.emit("future_kind", json!({"opaque": &opaque}))
        .unwrap();
    let flat = Journal::open_existing(temp.path(), "flat").unwrap();
    flat.fork("flat_child", None).unwrap();
    let child = Journal::open_existing(temp.path(), "flat_child").unwrap();
    let events = child.read_all().unwrap();
    assert_eq!(events[1].kind(), Some("future_kind"));
    assert_eq!(events[1].n(), Some(1));
    assert_eq!(events[1].get("opaque"), Some(&opaque));

    let mut native =
        NativeJournal::create_session(temp.path(), "native", object(json!({"cwd": temp.path()})))
            .unwrap();
    let mut row = serde_json::to_value(
        native
            .append("future_kind", object(json!({"opaque": &opaque})))
            .unwrap(),
    )
    .unwrap();
    row["seq"] = json!(2);
    row["event_id"] = json!("future-external");
    row["outer_extension"] = opaque.clone();
    foreign_append(native.path(), &line(&row));
    native.fork("native_child", None).unwrap();
    let child = NativeJournal::open_session(temp.path(), "native_child").unwrap();
    assert_eq!(serde_json::to_value(&child.events()[2]).unwrap(), row);
}

#[test]
fn empty_and_zero_event_boundaries_do_not_inherit_future_events() {
    let temp = tempdir().unwrap();
    let mut flat = Journal::new(temp.path(), "flat").unwrap();
    let empty = flat.fork("flat_empty", None).unwrap();
    assert_eq!(empty.event_count(), 1);
    assert!(!flat.events_path().exists());
    flat.emit("meta", json!({"model": "not inherited"}))
        .unwrap();
    flat.emit("user", json!({"text": "not inherited"})).unwrap();
    let child = flat.fork("flat_zero", Some(0)).unwrap();
    assert_eq!(child.event_count(), 1);
    assert_eq!(child.meta()["parent"], "flat");
    assert!(!child.meta().contains_key("model"));

    let mut native = NativeJournal::create_session(
        temp.path(),
        "native",
        object(json!({"cwd": temp.path(), "model": "not inherited"})),
    )
    .unwrap();
    native
        .append("meta", object(json!({"cwd": temp.path().join("later")})))
        .unwrap();
    native
        .append("user", object(json!({"text": "not inherited"})))
        .unwrap();
    let before = stamped(native.path());
    let child = native.fork("native_zero", Some(0)).unwrap();
    assert_eq!(child.events().len(), 1);
    assert_eq!(child.metadata()["parent"], "native");
    assert_eq!(child.metadata()["cwd"], json!(temp.path()));
    assert!(child.metadata()["fork_boundary_event_id"].is_null());
    assert!(!child.metadata().contains_key("model"));
    assert_unchanged(native.path(), &before);
}

#[test]
fn checkpoint_at_empty_boundary_records_missing_target_and_rewinds_to_zero() {
    let temp = tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let target = workspace.join("not-yet-created");
    let mut flat = Journal::new(temp.path(), "flat").unwrap();
    let checkpoint = flat
        .checkpoint(std::slice::from_ref(&target), Some(&workspace))
        .unwrap();
    let inspection = flat.inspect_checkpoint(checkpoint).unwrap();
    assert_eq!(inspection.manifest.event_n, 0);
    assert_eq!(inspection.manifest.missing, [target.to_str().unwrap()]);
    assert!(!flat.events_path().exists());
    flat.emit("user", json!({"opaque": [null, {"future": [1, 2]}]}))
        .unwrap();
    let discarded = flat.read_all().unwrap()[0].to_value();
    fs::write(&target, b"created after checkpoint").unwrap();
    let report = flat.restore_checkpoint(checkpoint, &workspace).unwrap();
    assert_eq!(report.cut_event_n, 0);
    assert_eq!(report.archived_events, 1);
    assert!(!target.exists());
    let archive = flat
        .session_dir()
        .join(format!("rewind-{}.jsonl", report.operation_id));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(archive).unwrap()).unwrap(),
        discarded
    );
    let events = Journal::open_existing(temp.path(), "flat")
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].n(), Some(0));
    assert_eq!(events[0].get("reason"), Some(&json!("rewind")));
    assert!(!flat.inspect_checkpoint(checkpoint).unwrap().restorable);

    let mut native = NativeJournal::create(temp.path().join("empty/events.jsonl")).unwrap();
    let checkpoint = native
        .checkpoint(std::slice::from_ref(&target), Some(&workspace))
        .unwrap();
    let inspection = native.inspect_checkpoint(checkpoint).unwrap();
    assert!(inspection.restorable);
    assert_eq!(inspection.manifest["event_n"], 0);
    assert!(inspection.manifest["boundary_event_id"].is_null());
    assert_eq!(inspection.manifest["missing"], json!([target]));
    assert!(fs::read(native.path()).unwrap().is_empty());
}

#[test]
fn flat_restore_rejects_a_checkpoint_beyond_the_journal_before_any_mutation() {
    let temp = tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let target = workspace.join("file");
    fs::write(&target, b"snapshot").unwrap();
    let mut journal = Journal::new(temp.path(), "parent").unwrap();
    let id = journal
        .checkpoint(std::slice::from_ref(&target), Some(&workspace))
        .unwrap();
    let manifest_path = journal
        .session_dir()
        .join(format!("ckpt/c{id}/manifest.json"));
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["event_n"] = json!(1);
    fs::write(manifest_path, line(&manifest)).unwrap();
    fs::write(&target, b"current").unwrap();
    assert_eq!(
        journal
            .restore_checkpoint(id, &workspace)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(fs::read(target).unwrap(), b"current");
    assert!(!journal.session_dir().join("restore-backups").exists());
    assert!(journal.pending_restore_intent().unwrap().is_none());
    assert!(!journal.events_path().exists());
}

#[cfg(unix)]
#[test]
fn flat_checkpoint_refuses_symlinked_storage_components() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().unwrap();
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let mut journal = Journal::new(temp.path(), "parent").unwrap();
    let root = journal.session_dir().join("ckpt");
    symlink(&outside, &root).unwrap();
    assert!(journal.checkpoint(&[], Some(temp.path())).is_err());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert!(journal.active_checkpoints().is_err());
    fs::remove_file(&root).unwrap();

    let target = temp.path().join("source");
    fs::write(&target, b"snapshot").unwrap();
    let id = journal.checkpoint(&[target], Some(temp.path())).unwrap();
    let path = root.join(format!("c{id}"));
    let manifest = path.join("manifest.json");
    let inspection = journal.inspect_checkpoint(id).unwrap();
    let blob = path.join(inspection.manifest.blobs.values().next().unwrap());
    let outside_blob = outside.join("blob");
    fs::rename(&blob, &outside_blob).unwrap();
    symlink(&outside_blob, &blob).unwrap();
    assert!(!journal.inspect_checkpoint(id).unwrap().restorable);
    let outside_manifest = outside.join("manifest.json");
    fs::rename(&manifest, &outside_manifest).unwrap();
    symlink(&outside_manifest, &manifest).unwrap();
    assert!(journal.inspect_checkpoint(id).is_err());
    let outside_checkpoint = outside.join("snapshot");
    fs::rename(&path, &outside_checkpoint).unwrap();
    symlink(&outside_checkpoint, &path).unwrap();
    assert!(journal.inspect_checkpoint(id).is_err());
}

type RowBuilder = Box<dyn Fn(u64, Value) -> Value>;

fn open_fixture(home: &Path, native: bool) -> (std::path::PathBuf, RowBuilder) {
    if native {
        let path = home.join("native/events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        let template = serde_json::to_value(
            journal
                .append("future_kind", object(json!({"data": "old"})))
                .unwrap(),
        )
        .unwrap();
        (
            path,
            Box::new(move |seq, data| native_row(&template, seq, data)),
        )
    } else {
        let journal = Journal::new(home, "flat").unwrap();
        let path = journal.events_path().to_path_buf();
        let make_row = |n, data| json!({"n": n, "ts": 0, "kind": "future_kind", "data": data});
        fs::write(&path, line(&make_row(0, json!("old")))).unwrap();
        (path, Box::new(make_row))
    }
}

enum Reader {
    Flat(Journal),
    Native(NativeJournal),
}

impl Reader {
    fn open(home: &Path, path: &Path, native: bool) -> Self {
        if native {
            Self::Native(NativeJournal::open(path).unwrap())
        } else {
            Self::Flat(Journal::open_existing(home, "flat").unwrap())
        }
    }

    fn refresh(&mut self) -> std::io::Result<()> {
        match self {
            Self::Flat(journal) => journal.refresh(),
            Self::Native(journal) => journal.refresh(),
        }
    }

    fn count(&self) -> usize {
        match self {
            Self::Flat(journal) => journal.event_count(),
            Self::Native(journal) => journal.events().len(),
        }
    }

    fn warns(&self) -> bool {
        !match self {
            Self::Flat(journal) => journal.warnings(),
            Self::Native(journal) => journal.warnings(),
        }
        .is_empty()
    }

    fn last_data(&self) -> Value {
        match self {
            Self::Flat(journal) => journal
                .read_all()
                .unwrap()
                .last()
                .unwrap()
                .get("data")
                .unwrap()
                .clone(),
            Self::Native(journal) => journal.events().last().unwrap().payload["data"].clone(),
        }
    }

    fn append(&mut self) -> std::io::Result<()> {
        match self {
            Self::Flat(journal) => journal.emit("future_kind", json!({})).map(drop),
            Self::Native(journal) => journal.append("future_kind", Map::new()).map(drop),
        }
    }
}
