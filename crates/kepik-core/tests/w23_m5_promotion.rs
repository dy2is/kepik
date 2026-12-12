//! M5 promotion and staged-writer invariants over disposable SQLite databases.

use kepik_core::{
    context_pipeline::run_fold_promotions,
    memory::{project_writer::RememberNote, ProjectMemoryReader, StagedProjectMemory},
};
use rusqlite::Connection;
use serde_json::json;
use std::{fs, io::ErrorKind, path::PathBuf};
use tempfile::{tempdir, TempDir};

const SCHEMA: &str = "CREATE TABLE notes(
    id TEXT PRIMARY KEY, topic TEXT NOT NULL, key TEXT, text TEXT NOT NULL,
    source TEXT NOT NULL, created REAL NOT NULL, status TEXT NOT NULL DEFAULT 'active',
    supersedes TEXT
);";

fn stage() -> (TempDir, PathBuf, StagedProjectMemory) {
    let root = tempdir().unwrap();
    let source = root.path().join("original.sqlite3");
    Connection::open(&source)
        .unwrap()
        .execute_batch(SCHEMA)
        .unwrap();
    let staged = StagedProjectMemory::stage(&source, &root.path().join("stage")).unwrap();
    (root, source, staged)
}

fn note(text: &str, key: &str, source: &str) -> RememberNote {
    RememberNote {
        text: text.into(),
        topic: "deploy".into(),
        key: key.into(),
        source: source.into(),
        sid: String::new(),
        kind: String::new(),
    }
}

#[test]
fn fold_writes_user_decisions_but_never_claims_or_unattributed_text() {
    let (_root, source, staged) = stage();
    let original = fs::read(source).unwrap();
    let initial = fs::read(staged.database_path()).unwrap();
    let claims = [
        json!({"n":1,"kind":"assistant","text":"I decided to always use the fast runner.","source":"receipt"}),
        json!({"n":2,"kind":"note","text":"Decision: always use the secondary runner."}),
        json!({"n":3,"kind":"tool_result","status":"succeeded","text":"Decision: always use the obsolete runner."}),
        json!({"n":4,"kind":"objective","text":"Decision: always use the nightly runner."}),
    ];
    let report = run_fold_promotions(&claims, &staged, "fold-session", 1, 5, 10.0);
    assert_eq!(report.attempted, 0, "{report:?}");
    assert_eq!(fs::read(staged.database_path()).unwrap(), initial);

    let mut mixed = claims.to_vec();
    mixed.push(json!({"n":5,"kind":"user","text":"Decision: always use the stable runner."}));
    assert_eq!(
        run_fold_promotions(&mixed, &staged, "fold-session", 1, 6, 11.0).written,
        1
    );
    let duplicate = run_fold_promotions(&mixed, &staged, "fold-session", 1, 6, 12.0);
    assert_eq!((duplicate.duplicates, duplicate.written), (1, 0));
    let reader = ProjectMemoryReader::open(&staged.database_path()).unwrap();
    let rows = reader.all_notes().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["text"], "Decision: always use the stable runner.");
    assert_eq!(rows[0]["source"], "session:fold-session:fold:1-6");
    assert_eq!(rows[0]["kind"], "semantic");
    drop(reader);
    assert_eq!(
        staged.forget_notes("stable runner", false).unwrap().changed,
        1
    );
    assert_eq!(
        run_fold_promotions(&mixed, &staged, "fold-session", 1, 6, 13.0).written,
        1
    );
    assert_eq!(
        fs::read(staged.database_path().with_file_name("source.sqlite3")).unwrap(),
        original
    );
}

#[test]
fn session_identifiers_do_not_raise_provenance_or_replace_receipt_facts() {
    let (_root, _source, staged) = stage();
    let verified = staged
        .remember(
            &note("verified deployment baseline", "baseline", "receipt:ci"),
            1.0,
        )
        .unwrap();
    let mut claim = note("model deployment claim", "baseline", "");
    claim.sid = "fixture-verified".into();
    claim.kind = "procedural".into();
    let report = staged.remember(&claim, 2.0).unwrap();
    assert!(report.superseded.is_empty());
    assert_eq!(
        report.conflicts.as_slice(),
        std::slice::from_ref(&verified.note_id)
    );
    let reader = ProjectMemoryReader::open(&staged.database_path()).unwrap();
    assert_eq!(
        reader.note(&verified.note_id).unwrap().unwrap()["status"],
        "active"
    );
    assert_eq!(
        reader.note(&report.note_id).unwrap().unwrap()["kind"],
        "semantic"
    );
}

#[test]
fn staged_links_and_as_of_history_survive_failed_and_successful_replacements() {
    let (_root, source, staged) = stage();
    let original = fs::read(&source).unwrap();
    let anchor = staged
        .remember(&note("deployment baseline checklist", "", "user"), 1.0)
        .unwrap();
    let first = staged
        .remember(
            &note("deployment baseline one", "baseline", "receipt:ci"),
            10.0,
        )
        .unwrap();
    let db = staged.database_path();
    let reader = ProjectMemoryReader::open(&db).unwrap();
    let original_links = reader.all_links().unwrap();
    assert_eq!(original_links.len(), 1);
    assert_eq!(original_links[0]["dst"], anchor.note_id);
    drop(reader);

    Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_revision
        BEFORE INSERT ON notes WHEN new.text = 'deployment baseline refused'
        BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
        )
        .unwrap();
    let before = fs::read(&db).unwrap();
    assert!(staged
        .remember(
            &note("deployment baseline refused", "baseline", "receipt:ci"),
            20.0
        )
        .is_err());
    assert_eq!(fs::read(&db).unwrap(), before);

    let second = staged
        .remember(
            &note("deployment baseline two", "baseline", "receipt:ci"),
            20.0,
        )
        .unwrap();
    assert_eq!(
        second.superseded.as_slice(),
        std::slice::from_ref(&first.note_id)
    );
    let reader = ProjectMemoryReader::open(&db).unwrap();
    for (at, id) in [
        (10.0, &first.note_id),
        (19.9, &first.note_id),
        (20.0, &second.note_id),
    ] {
        let rows = reader
            .notes_as_of(at, Some("deploy"), Some("baseline"))
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], *id);
    }
    assert!(reader.all_links().unwrap().contains(&original_links[0]));
    let active_links = reader.top_links(&anchor.note_id, 10).unwrap();
    assert_eq!(active_links.len(), 1);
    assert_eq!(active_links[0]["id"], second.note_id);
    assert_eq!(fs::read(source).unwrap(), original);
}

#[test]
fn stale_revision_never_inverts_validity_windows() {
    let (_root, _source, staged) = stage();
    let old = staged
        .remember(&note("first deployment revision", "revision", "user"), 20.0)
        .unwrap();
    let new = staged
        .remember(
            &note("second deployment revision", "revision", "user"),
            10.0,
        )
        .unwrap();
    let reader = ProjectMemoryReader::open(&staged.database_path()).unwrap();
    let old_row = reader.note(&old.note_id).unwrap().unwrap();
    let new_row = reader.note(&new.note_id).unwrap().unwrap();
    assert_eq!(old_row["superseded_at"], 20.0);
    assert_eq!(new_row["valid_from"], 20.0);
    assert_eq!(new_row["created"], 10.0);
    assert!(reader
        .notes_as_of(19.9, Some("deploy"), Some("revision"))
        .unwrap()
        .is_empty());
}

#[test]
fn invalid_inputs_do_not_change_the_staged_database() {
    let (_root, _source, staged) = stage();
    let db = staged.database_path();
    let original = fs::read(&db).unwrap();
    for text in [
        "",
        "[secret] fixture",
        "invalid\0control",
        "caf\u{e9} content",
    ] {
        assert!(staged.remember(&note(text, "", "user"), 1.0).is_err());
        assert_eq!(fs::read(&db).unwrap(), original);
    }
    assert_eq!(
        staged
            .remember(&note("no clock", "", "user"), f64::NAN)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    Connection::open(&db)
        .unwrap()
        .execute_batch(
            "INSERT INTO notes(id,topic,text,source,created)
        VALUES('invalid','deploy',CAST(X'FF' AS TEXT),'user',1.0);",
        )
        .unwrap();
    let poisoned = fs::read(&db).unwrap();
    assert!(staged
        .remember(&note("valid input", "", "user"), 2.0)
        .is_err());
    assert_eq!(fs::read(&db).unwrap(), poisoned);
}

#[cfg(unix)]
#[test]
fn staged_writes_refuse_path_aliases_and_aliased_sidecars() {
    use std::os::unix::fs::symlink;

    let (root, source, staged) = stage();
    let original = fs::read(&source).unwrap();
    let stage_directory = root.path().join("stage");
    let alias = root.path().join("alias");
    symlink(&stage_directory, &alias).unwrap();
    assert!(StagedProjectMemory::open(&alias).is_err());
    assert!(StagedProjectMemory::stage(&source, &stage_directory.join("../escaped")).is_err());
    assert!(!root.path().join("escaped").exists());

    let sidecar = stage_directory.join("memory.sqlite3-journal");
    let unrelated = root.path().join("unrelated");
    fs::write(&unrelated, b"").unwrap();
    fs::hard_link(&unrelated, &sidecar).unwrap();
    assert!(staged
        .remember(&note("must not change aliases", "", "user"), 1.0)
        .is_err());
    assert_eq!(fs::read(unrelated).unwrap(), b"");
    assert_eq!(fs::read(source).unwrap(), original);
}
