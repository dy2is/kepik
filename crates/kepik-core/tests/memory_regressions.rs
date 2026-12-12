use kepik_core::memory::{
    file_slate::FileSlate,
    knowledge::{KnowledgeLedger, ReadRecordOptions},
    project_reader::{inspect_project_memory_namespace, ProjectMemoryReader},
    recall::{self, RecallDoc, RecallLimits, RecallOptions, RecallResult},
};
use rusqlite::Connection;
use std::{fs, path::Path};
use tempfile::tempdir;

fn atom() -> RecallDoc {
    RecallDoc {
        id: "note:a".into(),
        text: "billing retry policy".into(),
        source: "user".into(),
        ..Default::default()
    }
}

#[test]
fn zero_item_recall_never_selects_or_expands() {
    let doc = atom();
    assert!(recall::filter_against_context(&[(doc.clone(), 1.0)], "", 0, 2, 100).is_empty());
    assert!(recall::recall(
        "billing",
        std::slice::from_ref(&doc),
        &[],
        "",
        0,
        100,
        RecallOptions::default()
    )
    .is_empty());
    let results = recall::recall_with_expansion(
        "billing",
        &[doc],
        &[],
        "",
        RecallLimits {
            max_items: 0,
            token_budget: 100,
        },
        RecallOptions::default(),
        |_| panic!("zero slots must not expand"),
    );
    assert!(results.is_empty());
}

#[test]
fn knowledge_full_multiline_read_counts_actual_lines() {
    let root = tempdir().unwrap();
    fs::write(root.path().join("a"), "alpha\nbeta\n").unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    let entry = ledger.record_file_read(
        "a",
        "alpha\nbeta\n",
        ReadRecordOptions {
            full: true,
            ..Default::default()
        },
    );
    assert_eq!(entry.total_lines, 2);
    assert_eq!(entry.range_hi, 2);
    assert!(ledger
        .state_block(12, 1200)
        .contains("lines 1-2 held (full)"));
}

#[test]
fn knowledge_hash_preserves_line_boundaries() {
    let root = tempdir().unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    let first = ledger.record_file_read(
        "a",
        "a  (2 lines, showing 1-2)\n1\tab\n2\tc\n",
        Default::default(),
    );
    let second = ledger.record_file_read(
        "b",
        "b  (2 lines, showing 1-2)\n1\ta\n2\tbc\n",
        Default::default(),
    );
    assert_ne!(
        first.content_hash, second.content_hash,
        "distinct line layouts must not alias"
    );
}

#[test]
fn knowledge_compaction_enforces_bytes_even_below_entry_cap() {
    let root = tempdir().unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    ledger.record_map_result("tree", "old", &"a".repeat(80), 1, None);
    ledger.record_map_result("tree", "new", &"b".repeat(80), 2, None);
    ledger.compact(256, 100);
    assert!(
        ledger
            .entries()
            .iter()
            .map(|entry| entry.size_bytes)
            .sum::<usize>()
            <= 100
    );
    assert_eq!(ledger.entries().len(), 1);
    assert_eq!(ledger.entries()[0].event_n, 2);
    ledger.compact(256, 0);
    assert!(ledger.entries().is_empty());
}

#[test]
fn knowledge_compaction_keeps_fresh_before_stale_full_reads() {
    let root = tempdir().unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    ledger.record_file_read(
        "old",
        "obsolete",
        ReadRecordOptions {
            full: true,
            ..Default::default()
        },
    );
    ledger.invalidate_path("old");
    ledger.record_outline("fresh", "current outline", None, 2, None);
    ledger.compact(1, 1000);
    assert_eq!(ledger.entries()[0].source_path, "fresh");
}

#[test]
fn deleted_files_are_not_covered_or_available_as_outlines() {
    let root = tempdir().unwrap();
    let path = root.path().join("a");
    fs::write(&path, "alpha\n").unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    ledger.record_file_read(
        "a",
        "alpha\n",
        ReadRecordOptions {
            full: true,
            ..Default::default()
        },
    );
    ledger.record_outline("a", "outline", None, 2, None);
    fs::remove_file(path).unwrap();
    assert_eq!(
        ledger.find_overlapping_read("a", 1, 1, None).status,
        "stale"
    );
    assert!(ledger.find_outline("a", None).is_none());
}

#[test]
fn slate_paths_are_sorted_and_outline_touch_has_unique_recency() {
    let root = tempdir().unwrap();
    let mut slate = FileSlate::new(root.path()).unwrap();
    for name in ["z.rs", "b.rs", "a.rs"] {
        fs::write(root.path().join(name), "held\n").unwrap();
        slate.record_content(Path::new(name), "held\n");
    }
    slate.set_outline(Path::new("z.rs"), "updated");
    assert_eq!(slate.held_paths(), vec!["a.rs", "b.rs", "z.rs"]);
    let state = slate.state_block();
    assert!(state.find("z.rs:").unwrap() < state.find("a.rs:").unwrap());
}

#[test]
fn namespace_slug_truncates_unicode_on_character_boundary() {
    let root = tempdir().unwrap();
    let project = root.path().join(format!("{}é", "a".repeat(31)));
    fs::create_dir(&project).unwrap();
    let namespace = inspect_project_memory_namespace(&root.path().join("home"), &project).unwrap();
    let slug = namespace
        .project_root
        .file_name()
        .unwrap()
        .to_string_lossy();
    assert!(slug.starts_with(&format!("{}é-", "a".repeat(31))));
}

#[test]
fn full_project_search_decays_from_created_when_last_access_is_null() {
    let root = tempdir().unwrap();
    let path = root.path().join("memory.sqlite3");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(
        "CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT);
         INSERT INTO notes VALUES('old','cfg','shared token','user',1,'active',0,1,0,NULL,'semantic');
         INSERT INTO notes VALUES('new','cfg','shared token','user',100,'active',0,1,0,NULL,'semantic');",
    ).unwrap();
    drop(connection);
    let reader = ProjectMemoryReader::open(&path).unwrap();
    let hits = reader
        .search_project_memory(
            "shared token",
            2,
            RecallOptions {
                now: 100.0,
                half_life_s: Some(10.0),
                recency_weight: 1.0,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        hits.iter().map(|hit| hit.id.as_str()).collect::<Vec<_>>(),
        vec!["note:new", "note:old"]
    );
    assert!(hits[0].score.unwrap() > hits[1].score.unwrap());
}

#[test]
fn dead_end_notes_never_enter_automatic_linked_recall() {
    let root = tempdir().unwrap();
    let path = root.path().join("memory.sqlite3");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(
        "CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT);
         CREATE TABLE links(src TEXT,dst TEXT,score REAL,created REAL,PRIMARY KEY(src,dst));
         INSERT INTO notes VALUES('center','cfg','billing retry policy','user',2,'active',0,1,0,NULL,'semantic');
         INSERT INTO notes VALUES('dead','dead-end','secret discarded route','user',1,'active',0,1,0,NULL,'semantic');
         INSERT INTO links VALUES('center','dead',1.0,3);",
    ).unwrap();
    drop(connection);
    let reader = ProjectMemoryReader::open(&path).unwrap();
    let results = reader
        .recall_notes(
            "billing retry",
            "",
            RecallLimits {
                max_items: 2,
                token_budget: 200,
            },
            RecallOptions::default(),
        )
        .unwrap();
    assert!(!results.iter().any(|result| match result {
        RecallResult::Direct(item) => item.id == "dead",
        RecallResult::Linked(item) => item.id == "dead",
    }));
    assert!(reader.linked_atoms("center", 1).unwrap().is_empty());
}

#[test]
fn slate_bounds_zero_character_entries() {
    let root = tempdir().unwrap();
    let mut slate = FileSlate::new(root.path()).unwrap();
    for index in 0..1024 {
        slate.record_content(Path::new(&format!("{index}.rs")), "\n");
    }
    assert!(
        slate.held_paths().len() <= 256,
        "entry metadata must be bounded independently of content chars"
    );
}
