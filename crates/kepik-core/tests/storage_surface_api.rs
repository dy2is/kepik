use kepik_core::storage::{
    CheckpointInspection, CheckpointManifest, Journal, JournalEvent, NativeEvent, NativeJournal,
    NativeSessionSnapshot, NativeTurnLease, RestoreRecovery, RestoreReport, TurnLease, UndoReport,
};
use std::io::ErrorKind;
use tempfile::tempdir;

#[test]
fn storage_facade_reexports_flat_and_native_journal_types() {
    let _: fn(kepik_core::Journal) -> Journal = |value| value;
    let _: fn(kepik_core::journal::JournalEvent) -> JournalEvent = |value| value;
    let _: fn(kepik_core::CheckpointInspection) -> CheckpointInspection = |value| value;
    let _: fn(kepik_core::CheckpointManifest) -> CheckpointManifest = |value| value;
    let _: fn(kepik_core::RestoreRecovery) -> RestoreRecovery = |value| value;
    let _: fn(kepik_core::RestoreReport) -> RestoreReport = |value| value;
    let _: fn(kepik_core::TurnLease) -> TurnLease = |value| value;
    let _: fn(kepik_core::UndoReport) -> UndoReport = |value| value;
    let _: fn(kepik_core::NativeJournal) -> NativeJournal = |value| value;
    let _: fn(kepik_core::NativeEvent) -> NativeEvent = |value| value;
    let _: fn(kepik_core::NativeSessionSnapshot) -> NativeSessionSnapshot = |value| value;
    let _: fn(kepik_core::NativeTurnLease) -> NativeTurnLease = |value| value;
}

#[test]
fn storage_validates_session_ids_before_touching_home() {
    let home = tempdir().unwrap();
    let oversized = "a".repeat(121);
    for invalid in [
        "",
        "has space",
        "../escape",
        "slash/name",
        "\u{fc}",
        &oversized,
    ] {
        let flat = Journal::new(home.path(), invalid).unwrap_err();
        let native =
            match NativeJournal::create_session(home.path(), invalid, serde_json::Map::new()) {
                Ok(_) => panic!("invalid native session ID was accepted: {invalid:?}"),
                Err(error) => error,
            };
        assert_eq!(flat.kind(), ErrorKind::InvalidInput, "{invalid:?}");
        assert_eq!(native.kind(), ErrorKind::InvalidInput, "{invalid:?}");
    }
    assert!(!home.path().join("sessions").exists());
}

#[test]
fn storage_classifies_boundary_inputs_as_invalid_without_side_effects() {
    let home = tempdir().unwrap();
    let journal = Journal::new(home.path(), "surface").unwrap();

    assert_eq!(
        journal.offload("bad/tag", "payload").unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert!(!journal.session_dir().join("scratch").exists());

    let mut journal = journal;
    assert_eq!(
        journal
            .emit("  \t", serde_json::json!({}))
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert!(!journal.events_path().exists());
}

#[test]
fn storage_distinguishes_missing_sessions_from_corrupt_records() {
    let home = tempdir().unwrap();
    let id = "surface";

    assert_eq!(
        Journal::open_existing(home.path(), id).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    let native_missing = match NativeJournal::open_session(home.path(), id) {
        Ok(_) => panic!("missing native session was opened"),
        Err(error) => error,
    };
    assert_eq!(native_missing.kind(), ErrorKind::NotFound);
    assert!(!home.path().join("sessions").exists());

    let session = home.path().join("sessions").join(id);
    std::fs::create_dir_all(&session).unwrap();
    let path = session.join("events.jsonl");
    let corrupt = b"not-json\n";
    std::fs::write(&path, corrupt).unwrap();

    assert_eq!(
        Journal::open_existing(home.path(), id).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    let native_corrupt = match NativeJournal::open_session(home.path(), id) {
        Ok(_) => panic!("corrupt native session was opened"),
        Err(error) => error,
    };
    assert_eq!(native_corrupt.kind(), ErrorKind::InvalidData);
    assert_eq!(std::fs::read(&path).unwrap(), corrupt);
}
