//! S5 — pure promotion driver + D08 source vocabulary.
//!
//! Shared by the fold promotion gate (S5) and R2 consolidation (S6): a
//! caller-supplied writer driver plus the single source of truth for the D08
//! source strings. PURE: no SQLite, no `StagedProjectMemory`, no env/clock/fs/
//! journal access. Every staged write is F6-owned and enters through the
//! caller's `FnMut` closure.
//!
//! The fold promotion gate is DEAD CODE in the shipped Python runtime (OBS-1:
//! `context.py:2884` reads `Engine.memory`, which nothing in `kern/` assigns).
//! Implementing its contract is a NAMED CAPABILITY DIFFERENCE, not parity; see
//! the S5 entry in `docs/history/kern-python/RUST-PORT-STATUS.md`.

use sha1::{Digest, Sha1};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromotionOutcome {
    Written,
    Duplicate,
    Refused,
    Error,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromotionReport {
    pub counted: usize,
    pub written: usize,
    pub duplicates: usize,
    pub refused: usize,
    pub errors: usize,
    pub attempted: usize,
}

pub fn apply_fold_promotions<T, F>(candidates: &[T], limit: usize, write: F) -> PromotionReport
where
    F: FnMut(&T) -> PromotionOutcome,
{
    apply_with(candidates, limit, true, write)
}

pub fn apply_consolidation_promotions<T, F>(
    candidates: &[T],
    limit: usize,
    write: F,
) -> PromotionReport
where
    F: FnMut(&T) -> PromotionOutcome,
{
    apply_with(candidates, limit, false, write)
}

fn apply_with<T, F>(
    candidates: &[T],
    limit: usize,
    count_duplicate: bool,
    mut write: F,
) -> PromotionReport
where
    F: FnMut(&T) -> PromotionOutcome,
{
    let mut report = PromotionReport::default();
    for c in candidates {
        if report.counted >= limit {
            break;
        }
        report.attempted += 1;
        match write(c) {
            PromotionOutcome::Written => {
                report.written += 1;
                report.counted += 1;
            }
            PromotionOutcome::Duplicate => {
                report.duplicates += 1;
                if count_duplicate {
                    report.counted += 1;
                }
            }
            PromotionOutcome::Refused => {
                report.refused += 1;
            }
            PromotionOutcome::Error => {
                report.errors += 1;
            }
        }
    }
    report
}

pub fn source_user() -> &'static str {
    "user"
}

pub fn source_receipt() -> &'static str {
    "receipt"
}

pub fn source_consolidation() -> &'static str {
    "consolidation"
}

pub fn source_fold(sid: &str, start: u64, end: u64) -> String {
    format!("session:{sid}:fold:{start}-{end}")
}

pub fn source_model_note(sid: &str) -> String {
    format!("session:{sid}:model-note")
}

pub fn source_model_event_note(sid: &str, event_n: u64) -> String {
    format!("session:{sid}:event:{event_n}:model-note")
}

pub(crate) fn sha1_hex(text: &str, len: usize) -> String {
    format!("{:x}", Sha1::digest(text.as_bytes()))[..len].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::project_reader::ProjectMemoryReader;
    use crate::memory::project_writer::{RememberNote, StagedProjectMemory};
    use crate::memory::recall::{
        filter_against_context, render_block, RecallDoc, RecallItem, RecallResult,
        DEFAULT_RECALL_HEADER,
    };
    use rusqlite::Connection;
    use serde_json::{json, Value};
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    const VOCAB: &str =
        include_str!("../../../../fixtures/context-memory/source_vocabulary_v1/cases.json");
    const FOLD: &str =
        include_str!("../../../../fixtures/context-memory/fold_promotion_v1/cases.json");

    fn vocab() -> Value {
        serde_json::from_str(VOCAB).unwrap()
    }

    fn fold_case<'a>(fixture: &'a Value, name: &str) -> &'a Value {
        fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing fold case {name}"))
    }

    fn strings(value: &Value) -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn source_vocabulary_matches_python_call_sites() {
        let fixture = vocab();
        let live = &fixture["python_live_vocabulary"];
        assert_eq!(source_user(), "user");
        assert_eq!(
            source_user(),
            live["handoff_user_decision"].as_str().unwrap()
        );
        assert_eq!(source_receipt(), "receipt");
        assert_eq!(source_receipt(), live["r2_verified"].as_str().unwrap());
        assert_eq!(source_receipt(), live["r2_facts"].as_str().unwrap());
        assert_eq!(source_receipt(), live["r2_recipes"].as_str().unwrap());
        assert_eq!(source_consolidation(), "consolidation");
        assert_eq!(
            source_consolidation(),
            live["r2_insights"].as_str().unwrap()
        );
        assert_eq!(source_fold("s1", 7, 42), "session:s1:fold:7-42");
        assert_eq!(source_model_note("s1"), "session:s1:model-note");
        assert_eq!(
            source_model_event_note("s1", 9),
            "session:s1:event:9:model-note"
        );
        assert_eq!(
            source_model_event_note("s1", 9),
            live["memory_tool_note"]
                .as_str()
                .unwrap()
                .replace("{sid}", "s1")
                .replace("{n}", "9")
        );
        assert_eq!(
            source_model_event_note("s1", 0),
            "session:s1:event:0:model-note"
        );
        assert_eq!(
            source_fold("", 10, 20),
            fixture["fold_source_sid_in_production"]["production_source_string"]
                .as_str()
                .unwrap()
        );
    }

    #[test]
    fn per_source_cap_groups_receipts_like_python() {
        let fixture = vocab();
        for (name, case) in fixture["per_source_cap_examples"].as_object().unwrap() {
            let sources = strings(&case["candidate_sources"]);
            let candidates: Vec<(RecallDoc, f64)> = sources
                .iter()
                .enumerate()
                .map(|(index, source)| {
                    (
                        RecallDoc {
                            id: format!("d{index}"),
                            text: format!("recall atom number {index} content"),
                            tokens: Vec::new(),
                            pinned: false,
                            ts: 0.0,
                            source: source.clone(),
                            importance: 1,
                            access_count: 0,
                            kind: "semantic".into(),
                            half_life_s: None,
                        },
                        0.5,
                    )
                })
                .collect();
            let chosen = filter_against_context(&candidates, "", 6, 2, 800);
            let ids: Vec<String> = chosen.iter().map(|doc| doc.id.clone()).collect();
            assert_eq!(
                ids,
                strings(&case["chosen_ids"]),
                "per-source cap group {name}"
            );
            assert_eq!(
                ids.len(),
                case["chosen_count"].as_u64().unwrap() as usize,
                "chosen count {name}"
            );
        }
    }

    #[test]
    fn rendered_source_labels_match_python() {
        let fixture = vocab();
        let labels = &fixture["rendered_labels"];
        let direct = |id: &str, source: &str, text: &str| {
            RecallResult::Direct(RecallItem {
                id: id.into(),
                text: text.into(),
                source: source.into(),
                pinned: false,
                kind: "semantic".into(),
                ts: 0.0,
                triggered: false,
            })
        };
        let render = |items: &[RecallResult]| {
            render_block(items, DEFAULT_RECALL_HEADER, 10_000_000.0).unwrap()
        };
        let receipt = render(&[direct(
            "d0",
            source_receipt(),
            "verified: `pytest -q` -> 42 passed (ev:5)",
        )]);
        assert_eq!(receipt, labels["python_receipt"].as_str().unwrap());
        assert_ne!(receipt, labels["rust_receipt_ev"].as_str().unwrap());
        assert!(!receipt.contains("receipt:ev:"));
        let fold = render(&[direct(
            "d1",
            &source_fold("s1", 10, 20),
            "Always keep responses under 500 tokens",
        )]);
        assert_eq!(fold, labels["python_fold"].as_str().unwrap());
        assert_ne!(fold, labels["rust_model_note"].as_str().unwrap());
        let event_note = render(&[direct(
            "d2",
            &source_model_event_note("s1", 9),
            "the cache layer uses sqlite",
        )]);
        assert_eq!(event_note, labels["python_event_note"].as_str().unwrap());
    }

    const RECONCILE_DDL: &str = "CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,key TEXT,text TEXT,source TEXT,created REAL,status TEXT,supersedes TEXT,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT,valid_from REAL,superseded_at REAL);";

    fn seed_reconcile(path: &Path, rows: &[(&str, &str, &str, f64)]) {
        let connection = Connection::open(path).unwrap();
        connection.execute_batch(RECONCILE_DDL).unwrap();
        for (id, text, source, created) in rows {
            connection
                .execute(
                    "INSERT INTO notes(id,topic,key,text,source,created,status,pinned,importance,access_count,kind,valid_from) VALUES(?1,'decisions',NULL,?2,?3,?4,'active',0,1,0,'semantic',?4)",
                    rusqlite::params![id, text, source, created],
                )
                .unwrap();
        }
    }

    fn note_lines(block: &str) -> Vec<String> {
        block
            .lines()
            .filter(|line| line.starts_with("note:"))
            .map(str::to_owned)
            .collect()
    }

    fn line_text(line: &str) -> String {
        line.split(" [semantic] ")
            .nth(1)
            .unwrap()
            .split(" [source:")
            .next()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn reconcile_order_is_rank_then_created_and_labels_differ_only() {
        let fixture = vocab();
        let t0 = 1_767_225_600.0_f64;
        let day = 86400.0_f64;
        let now = t0 + 6.0 * day;
        let python_rows = [
            (
                "000000000000000000000000000000f0",
                "fact 0 says the retry budget is 0",
                "session:s1:model-note",
                t0,
            ),
            (
                "000000000000000000000000000000f1",
                "fact 1 says the retry budget is 1",
                "receipt",
                t0 + 4.0 * day,
            ),
            (
                "000000000000000000000000000000f2",
                "fact 2 says the retry budget is 2",
                "user",
                t0 + 3.0 * day,
            ),
            (
                "000000000000000000000000000000f3",
                "fact 3 says the retry budget is 3",
                "session:s1:fold:10-20",
                t0 + 2.0 * day,
            ),
            (
                "000000000000000000000000000000f4",
                "fact 4 says the retry budget is 4",
                "receipt",
                t0 + 5.0 * day,
            ),
        ];
        let rust_rows = [
            python_rows[0],
            (
                "000000000000000000000000000000f1",
                "fact 1 says the retry budget is 1",
                "receipt:ev:5",
                t0 + 4.0 * day,
            ),
            python_rows[2],
            (
                "000000000000000000000000000000f3",
                "fact 3 says the retry budget is 3",
                "session:s1:model-note",
                t0 + 2.0 * day,
            ),
            (
                "000000000000000000000000000000f4",
                "fact 4 says the retry budget is 4",
                "receipt:ev:9",
                t0 + 5.0 * day,
            ),
        ];
        let root = tempdir().unwrap();
        let python_path = root.path().join("python.sqlite3");
        let rust_path = root.path().join("rust.sqlite3");
        seed_reconcile(&python_path, &python_rows);
        seed_reconcile(&rust_path, &rust_rows);
        let python = ProjectMemoryReader::open(&python_path)
            .unwrap()
            .reconcile("decisions", now)
            .unwrap();
        let rust = ProjectMemoryReader::open(&rust_path)
            .unwrap()
            .reconcile("decisions", now)
            .unwrap();
        assert!(
            python.starts_with("\u{26a0} 5 competing claims for \"decisions\""),
            "{python}"
        );
        let python_lines = note_lines(&python);
        let rust_lines = note_lines(&rust);
        assert_eq!(python_lines.len(), 5);
        assert_eq!(rust_lines.len(), 5);
        let expected_order: Vec<String> = ["fact 4", "fact 1", "fact 2", "fact 3", "fact 0"]
            .iter()
            .map(|fact| {
                format!(
                    "{fact} says the retry budget is {}",
                    fact.trim_start_matches("fact ")
                )
            })
            .collect();
        assert_eq!(
            python_lines
                .iter()
                .map(|line| line_text(line))
                .collect::<Vec<_>>(),
            expected_order
        );
        assert_eq!(
            rust_lines
                .iter()
                .map(|line| line_text(line))
                .collect::<Vec<_>>(),
            expected_order
        );
        let strip = |lines: &[String]| -> Vec<String> {
            lines
                .iter()
                .map(|line| line.split(" [source:").next().unwrap().to_owned())
                .collect()
        };
        assert_eq!(strip(&python_lines), strip(&rust_lines));
        assert!(python_lines[0].contains("[source:receipt]"));
        assert!(rust_lines[0].contains("[source:receipt:ev:9]"));
        assert!(python_lines[1].contains("[source:receipt]"));
        assert!(rust_lines[1].contains("[source:receipt:ev:5]"));
        assert!(python_lines[3].contains("[source:session:s1:fold:10-20]"));
        assert!(rust_lines[3].contains("[source:session:s1:model-note]"));
        for key in ["python_vocabulary", "rust_current_vocabulary"] {
            let oracle_order: Vec<String> =
                note_lines(fixture["reconcile_order_example"][key].as_str().unwrap())
                    .iter()
                    .map(|line| line_text(line))
                    .collect();
            assert_eq!(oracle_order, expected_order, "{key}");
        }
    }

    const STAGE_DDL:&str="CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT NOT NULL,key TEXT,text TEXT NOT NULL,source TEXT NOT NULL,created REAL NOT NULL,status TEXT NOT NULL DEFAULT 'active',supersedes TEXT,pinned INTEGER NOT NULL DEFAULT 0,importance INTEGER NOT NULL DEFAULT 1,access_count INTEGER NOT NULL DEFAULT 0,last_access REAL,kind TEXT NOT NULL DEFAULT 'semantic',valid_from REAL,superseded_at REAL,future TEXT DEFAULT 'keep'); CREATE TABLE links(src TEXT NOT NULL,dst TEXT NOT NULL,score REAL NOT NULL,created REAL NOT NULL,PRIMARY KEY(src,dst)); CREATE TABLE extra(value TEXT); INSERT INTO extra VALUES('retain');";

    fn staged_fixture() -> (tempfile::TempDir, std::path::PathBuf, StagedProjectMemory) {
        let root = tempdir().unwrap();
        let source = root.path().join("source.sqlite3");
        Connection::open(&source)
            .unwrap()
            .execute_batch(STAGE_DDL)
            .unwrap();
        let staged = StagedProjectMemory::stage(&source, &root.path().join("staged")).unwrap();
        (root, source, staged)
    }

    #[test]
    fn fold_write_seam_stores_semantic_rank2_decision_rows() {
        let fixture: Value = serde_json::from_str(FOLD).unwrap();
        let case = fold_case(&fixture, "exact_keys");
        let decisions = strings(&case["decisions"]);
        let candidates = crate::memory::fold_promotion::fold_candidates(&decisions, "s1", 7, 42);
        let (_root, source, staged) = staged_fixture();
        let before = fs::read(&source).unwrap();
        let now = 1_700_000_000.0;
        let mut messages = Vec::new();
        let report = apply_fold_promotions(
            &candidates,
            crate::memory::fold_promotion::MAX_FOLD_PROMOTIONS,
            |candidate| {
                let note = RememberNote {
                    text: candidate.text.clone(),
                    topic: candidate.topic.to_owned(),
                    sid: "s1".into(),
                    key: candidate.key.clone(),
                    source: candidate.source.clone(),
                    kind: candidate.kind.to_owned(),
                };
                let written = staged.remember(&note, now).unwrap();
                assert!(
                    !written.activation_performed,
                    "a staged write never activates native authority"
                );
                messages.push(written.message.clone());
                if written.message.contains("already remembered") {
                    PromotionOutcome::Duplicate
                } else if written.message.contains("remembered note:") {
                    PromotionOutcome::Written
                } else {
                    PromotionOutcome::Refused
                }
            },
        );
        assert_eq!(report.written, 8);
        assert_eq!(report.counted, 8);
        assert_eq!(report.attempted, 8);
        assert!(messages
            .iter()
            .all(|message| message.contains("remembered note:")));
        assert_eq!(
            fs::read(&source).unwrap(),
            before,
            "staged-only: the source database is byte-identical"
        );
        let reader = ProjectMemoryReader::open(&staged.database_path()).unwrap();
        let rows = reader.all_notes().unwrap();
        let expected_rows = case["expected_stored_rows"].as_array().unwrap();
        assert_eq!(expected_rows.len(), 8);
        for expected in expected_rows {
            let key = expected["key"].as_str().unwrap();
            let row = rows
                .iter()
                .find(|row| row["key"] == json!(key))
                .unwrap_or_else(|| panic!("stored row for key {key}"));
            assert_eq!(row["topic"], expected["topic"]);
            assert_eq!(row["source"], expected["source"]);
            assert_eq!(row["kind"], expected["kind"]);
            assert_eq!(row["status"], json!("active"));
            assert_eq!(row["text"], expected["text"]);
            let importance = row["importance"].as_i64().unwrap();
            assert!(
                (2..=3).contains(&importance),
                "rank-2 fold atom importance {importance} is in {{2,3}}"
            );
            assert_eq!(row["source"], json!("session:s1:fold:7-42"));
        }
    }

    #[test]
    fn fold_promotion_never_runs_on_replay() {
        let root = tempdir().unwrap();
        let journal = root.path().join("events.json");
        let events = vec![
            json!({"n": 0, "kind": "user", "text": "always keep the retry budget at 3"}),
            json!({"n": 1, "kind": "assistant", "text": "I will fold this episode"}),
            json!({"n": 2, "kind": "note", "text": "episode folded"}),
        ];
        fs::write(&journal, serde_json::to_vec_pretty(&events).unwrap()).unwrap();
        let before = fs::read(&journal).unwrap();
        let first = crate::memory::fold_promotion::structured_decisions_from_events(&events);
        let second = crate::memory::fold_promotion::structured_decisions_from_events(&events);
        assert_eq!(first, second, "replay derivation is deterministic");
        let candidates = crate::memory::fold_promotion::fold_candidates(&first, "s1", 0, 3);
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            fs::read(&journal).unwrap(),
            before,
            "replay never mutates the journal"
        );
        assert!(
            !root.path().join("staged").exists(),
            "no staged write on replay"
        );
    }
}
