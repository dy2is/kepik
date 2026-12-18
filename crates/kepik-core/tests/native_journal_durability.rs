#[cfg(unix)]
use kepik_core::dry_run_legacy_stage;
use kepik_core::{stage_legacy_session, NativeJournal, StageDisposition};
use serde_json::Map;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use tempfile::tempdir;

// Deliberately noncanonical spacing, key order, and string escape. Comparing
// parsed JSON alone would not detect a rewrite of inherited journal bytes.
const FIRST: &[u8] = br#"{ "kind": "future", "schema":"kepik.rust.session/1", "seq":0, "event_id":"ev_first", "ts":1.00, "payload":{}, "extension": {"z":"\u0061", "a": [1, 2]} }"#;
const SECOND: &[u8] = br#"{"schema":"kepik.rust.session/1","seq":1,"event_id":"ev_next","ts":2,"kind":"future_next","payload":{"text":"caf\u00e9"}}"#;

fn append_bytes(path: &Path, bytes: &[u8]) {
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

#[test]
fn partial_append_boundaries_preserve_exact_prefix_and_replay_once() {
    let mut next = b"\n".to_vec();
    next.extend_from_slice(SECOND);
    next.push(b'\n');
    for cut in 0..=next.len() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        fs::write(&path, FIRST).unwrap();
        let mut existing = NativeJournal::open(&path).unwrap();
        append_bytes(&path, &next[..cut]);
        let on_disk = fs::read(&path).unwrap();
        let has_second = cut >= next.len() - 1;
        let torn = !has_second && cut > 1;
        for _ in 0..2 {
            existing.refresh().unwrap();
            let reopened = NativeJournal::open(&path).unwrap();
            assert_eq!(existing.events(), reopened.events(), "cut {cut}");
            assert_eq!(existing.events().len(), 1 + usize::from(has_second));
            assert_eq!(existing.warnings().len(), usize::from(torn));
            assert_eq!(existing.warnings(), reopened.warnings());
            assert_eq!(existing.events()[0].extra["extension"]["z"], "a");
            assert_eq!(fs::read(&path).unwrap(), on_disk);
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }

        let appended = existing.append("turn_end", Map::new()).unwrap();
        assert_eq!(appended.seq, 1 + u64::from(has_second));
        let expected_prefix = if torn {
            [FIRST, b"\n"].concat()
        } else if on_disk.ends_with(b"\n") {
            on_disk
        } else {
            [on_disk.as_slice(), b"\n"].concat()
        };
        assert!(fs::read(&path).unwrap().starts_with(&expected_prefix));
        let archives: Vec<_> = fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("torn-native-")
            })
            .collect();
        assert_eq!(archives.len(), usize::from(torn));
        if let Some(archive) = archives.first() {
            assert_eq!(fs::read(archive).unwrap(), next[1..cut]);
        }
        let reopened = NativeJournal::open(&path).unwrap();
        assert!(reopened.warnings().is_empty());
        assert_eq!(reopened.events(), existing.events());
        assert_eq!(reopened.events().last(), Some(&appended));
    }
}

#[test]
fn append_after_rotation_uses_replacement_and_leaves_archive_unchanged() {
    let root = tempdir().unwrap();
    let path = root.path().join("events.jsonl");
    let archive = root.path().join("events.1.jsonl");
    let mut journal = NativeJournal::create(&path).unwrap();
    journal.append("old", Map::new()).unwrap();
    journal.append("old_more", Map::new()).unwrap();
    let old = fs::read(&path).unwrap();
    fs::rename(&path, &archive).unwrap();
    fs::write(&path, FIRST).unwrap();

    let appended = journal.append("new", Map::new()).unwrap();
    assert_eq!(appended.seq, 1);
    assert!(fs::read(&path).unwrap().starts_with(FIRST));
    assert_eq!(fs::read(&archive).unwrap(), old);
    for _ in 0..2 {
        journal.refresh().unwrap();
        assert_eq!(journal.events().len(), 2);
        assert_eq!(journal.events()[0].event_id, "ev_first");
        assert_eq!(journal.events()[1], appended);
    }
}

#[test]
fn staged_import_reuses_exact_source_evidence_without_activation() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.jsonl");
    let stage = root.path().join("staged");
    let raw =
        b"{ \"kind\": \"future\", \"extension\": {\"z\":\"\\u0061\", \"a\": [1, 2]} }\n{\"kind\":";
    fs::write(&source, raw).unwrap();

    let first = stage_legacy_session(&source, &stage).unwrap();
    assert_eq!(first.disposition, StageDisposition::Created);
    assert_eq!(first.manifest.warning_count, 1);
    assert!(first.verification.valid);
    assert!(!first.verification.runtime_ready);
    assert!(!first.verification.activation_performed);
    let native = stage.join("events.jsonl");
    let native_before = fs::read(&native).unwrap();
    let manifest_before = fs::read(stage.join("migration.json")).unwrap();
    let event = &NativeJournal::open(&native).unwrap().events()[0].clone();
    assert_eq!(event.payload["extension"]["z"], "a");
    assert_eq!(
        event.legacy.as_ref().unwrap()["extension"],
        event.payload["extension"]
    );

    let second = stage_legacy_session(&source, &stage).unwrap();
    assert_eq!(second.disposition, StageDisposition::Reused);
    assert_eq!(second.manifest, first.manifest);
    assert_eq!(second.verification, first.verification);
    assert_eq!(fs::read(&source).unwrap(), raw);
    assert_eq!(fs::read(stage.join("migration-source.jsonl")).unwrap(), raw);
    assert_eq!(
        fs::read(stage.join("migration.json")).unwrap(),
        manifest_before
    );
    assert_eq!(fs::read(&native).unwrap(), native_before);
    assert!(!stage.with_extension("staging").exists());
}

#[cfg(unix)]
#[test]
fn stage_refuses_a_symlink_instead_of_reusing_a_different_directory() {
    use std::io::ErrorKind;
    use std::os::unix::fs::symlink;

    let root = tempdir().unwrap();
    let source = root.path().join("source.jsonl");
    let stage = root.path().join("staged");
    let alias = root.path().join("alias");
    fs::write(&source, b"{\"kind\":\"future\"}\n").unwrap();
    stage_legacy_session(&source, &stage).unwrap();
    let before = fs::read(stage.join("events.jsonl")).unwrap();
    symlink(&stage, &alias).unwrap();

    assert_eq!(
        dry_run_legacy_stage(&source, &alias).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        stage_legacy_session(&source, &alias).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(fs::read_link(&alias).unwrap(), stage);
    assert_eq!(fs::read(stage.join("events.jsonl")).unwrap(), before);
}
