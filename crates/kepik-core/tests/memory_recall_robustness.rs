//! Robustness tests for memory recall, project reader, and consolidation.
use kepik_core::memory::{
    consolidation::{py_one_line, py_workstate_norm},
    project_reader::ProjectMemoryReader,
    recall::RecallOptions,
};
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn test_recall_temporal_decay_and_ranking_robustness() {
    let root = tempdir().unwrap();
    let path = root.path().join("memory.sqlite3");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(
        "CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT);
         INSERT INTO notes VALUES('n1','api','endpoint timeout limit','user',100.0,'active',0,1,0,NULL,'semantic');
         INSERT INTO notes VALUES('n2','api','endpoint timeout limit','user',1000.0,'active',0,1,0,NULL,'semantic');",
    ).unwrap();
    drop(connection);

    let reader = ProjectMemoryReader::open(&path).unwrap();
    let hits = reader
        .search_project_memory(
            "endpoint timeout",
            2,
            RecallOptions {
                now: 2000.0,
                half_life_s: Some(500.0),
                recency_weight: 0.8,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(hits.len(), 2);
    // n2 is newer (created 1000 vs 100) and closer to now(2000), so with recency weight it ranks higher.
    assert_eq!(hits[0].id, "note:n2");
}

#[test]
fn test_bitemporal_supersession_and_as_of() {
    let root = tempdir().unwrap();
    let path = root.path().join("memory.sqlite3");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(
        "CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT,valid_from REAL,superseded_at REAL,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT);
         INSERT INTO notes VALUES('v1','config','version 1 setting','user',10.0,'superseded',10.0,50.0,0,1,0,NULL,'semantic');
         INSERT INTO notes VALUES('v2','config','version 2 setting','user',50.0,'active',50.0,NULL,0,1,0,NULL,'semantic');",
    ).unwrap();
    drop(connection);

    let reader = ProjectMemoryReader::open(&path).unwrap();
    // As of t=30, v1 should be active/valid
    let at_30 = reader.notes_as_of(30.0, Some("config"), None).unwrap();
    assert_eq!(at_30.len(), 1);
    assert_eq!(at_30[0].get("id").and_then(|v| v.as_str()), Some("v1"));

    // As of t=70, v2 should be active/valid
    let at_70 = reader.notes_as_of(70.0, Some("config"), None).unwrap();
    assert_eq!(at_70.len(), 1);
    assert_eq!(at_70[0].get("id").and_then(|v| v.as_str()), Some("v2"));
}

#[test]
fn test_safe_markdown_parsing_and_one_line() {
    let messy = "  Hello   \n\tworld! \n\r\n Unicode 🚀 test. ";
    let cleaned = py_one_line(messy, 50);
    assert!(!cleaned.contains('\n'));
    assert!(!cleaned.contains('\t'));

    let norm = py_workstate_norm("API Endpoint /v1/test?query=1!");
    assert_eq!(norm, "api endpoint v1 test query 1");
}
