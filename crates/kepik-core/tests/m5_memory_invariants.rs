//! M5 gate integration invariants for the four memory modules in the lane's
//! territory: WorkState determinism/cache-replay equivalence, FileSlate bounded
//! LRU + hash healing, KnowledgeLedger deterministic compaction / pointer
//! resolution / redaction / no-panic bounded arithmetic, and the ledger's
//! provenance-only promotion rule.
//!
//! These are invariant tests, not parity fixtures: they pin the *properties*
//! the M5 gate names (replay equivalence, boundedness, determinism, provenance)
//! so any regression in a module's behavior fails loudly here.

use kepik_core::memory::{
    file_slate::FileSlate,
    knowledge::{KnowledgeLedger, ReadRecordOptions},
    ledger::extract_ledger,
    workstate_projection::{
        plan_workstate_cache, rebuild_workstate_cache, rehydrate_workstate_projection,
        TaskProjection, WorkStateCacheIdentity, WorkStateCachePlan, WorkStateProjectionSource,
    },
};
use kepik_core::native_journal::{NativeEvent, NativeJournal};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use tempfile::tempdir;

/// Mirror of `workstate_projection::native_event_prefix_sha256` (private there):
/// SHA-256 over each event's canonical JSON followed by a newline. The cache
/// identity MUST carry the journal prefix's real digest or every plan is a Miss.
fn prefix_sha256(events: &[NativeEvent]) -> String {
    let mut digest = Sha256::new();
    for event in events {
        digest.update(serde_json::to_vec(event).unwrap());
        digest.update(b"\n");
    }
    format!("{:x}", digest.finalize())
}

fn append(journal: &mut NativeJournal, kind: &str, payload: Value) {
    journal
        .append(kind, payload.as_object().unwrap().clone())
        .unwrap();
}

/// Clone a projection with the ONE documented cache-boundary-instability field
/// neutralized: `sigs_src` ("live" vs "rehydrated") is deliberately NOT
/// cache-boundary stable (the last-two-events live window differs between a
/// full replay and a tail fold). Every other field must match a full replay
/// exactly at every cache boundary.
fn stable_equality(projection: &TaskProjection) -> TaskProjection {
    let mut cleaned = projection.clone();
    for attempt in cleaned.attempts.values_mut() {
        attempt.sigs_src = String::new();
    }
    cleaned
}

fn identity_for(events: &[NativeEvent], branch: &str) -> WorkStateCacheIdentity {
    WorkStateCacheIdentity {
        source_journal_sha256: prefix_sha256(events),
        event_count: events.len() as u64,
        branch_token: branch.into(),
    }
}

/// A journal that exercises every projected table and the attempt/held/verify
/// folds, so cache-fast/tail equivalence is asserted over real table content.
fn rich_journal(root: &Path) -> NativeJournal {
    let mut journal =
        NativeJournal::create_session(root, "s", json!({}).as_object().unwrap().clone()).unwrap();
    append(&mut journal, "meta", json!({"cwd": "/fixture/project"}));
    append(
        &mut journal,
        "task",
        json!({"op":"upsert","items":[{"id":"t1","text":"first task","status":"active"}]}),
    );
    append(
        &mut journal,
        "note",
        json!({"items":[{"id":1,"text":"billing retry budget","kind":"finding"}]}),
    );
    append(
        &mut journal,
        "decision",
        json!({"text":"we will use BM25","origin":"user","why":"ranked recall"}),
    );
    append(
        &mut journal,
        "hypothesis",
        json!({"id":"h9","statement":"the cache is the bug","status":"open","predicts":"fix it"}),
    );
    append(
        &mut journal,
        "action",
        json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest tests/test_cache.py"}}),
    );
    append(
        &mut journal,
        "tool_result",
        json!({"name":"exec","call_id":"c1","status":"succeeded","text":"3 passed"}),
    );
    append(
        &mut journal,
        "action",
        json!({"name":"read","call_id":"c2","arguments":{"path":"a.py"}}),
    );
    append(
        &mut journal,
        "tool_result",
        json!({"name":"read","call_id":"c2","status":"succeeded","text":"a.py  (1 lines, showing 1-1)\n    1\tvalue"}),
    );
    append(
        &mut journal,
        "task",
        json!({"op":"upsert","items":[{"id":"t2","text":"second task","status":"done"}]}),
    );
    journal
}

#[test]
fn workstate_cache_rehydrate_equals_full_replay_at_every_boundary() {
    let root = tempdir().unwrap();
    let journal = rich_journal(root.path());
    let events = journal.events();
    let full = TaskProjection::reduce(events).unwrap();
    assert_eq!(full.watermark, events.len() as u64);

    let cache = root.path().join("work.sqlite3");
    for boundary in 0..=events.len() {
        let prefix = &events[..boundary];
        let identity = identity_for(prefix, "branch");
        let cached = TaskProjection::reduce(prefix).unwrap();
        rebuild_workstate_cache(&cache, &cached, &identity).unwrap();

        let before = fs::read(&cache).unwrap();
        let recovered = rehydrate_workstate_projection(&cache, &identity, events).unwrap();
        assert_eq!(
            stable_equality(&recovered.projection),
            stable_equality(&full),
            "cache boundary {boundary} diverged from full replay"
        );
        assert_eq!(
            recovered.source,
            if boundary == events.len() {
                WorkStateProjectionSource::CacheFast
            } else {
                WorkStateProjectionSource::CacheTail {
                    from_event: boundary as u64,
                }
            }
        );
        // Rehydrate is an inspection, never a repair: cache bytes stay put.
        assert_eq!(
            fs::read(&cache).unwrap(),
            before,
            "rehydrate wrote cache bytes"
        );
    }
}

#[test]
fn workstate_cache_identity_mismatch_falls_back_to_journal_replay() {
    let root = tempdir().unwrap();
    let journal = rich_journal(root.path());
    let events = journal.events();
    let full = TaskProjection::reduce(events).unwrap();

    let cache = root.path().join("work.sqlite3");
    let good = identity_for(events, "branch");
    rebuild_workstate_cache(&cache, &full, &good).unwrap();

    // Same event count and branch, but a digest that does not match the journal:
    // the prefix identity check must refuse the cache and replay.
    let wrong_digest = WorkStateCacheIdentity {
        source_journal_sha256: "deadbeef".repeat(8),
        ..good.clone()
    };
    assert!(matches!(
        plan_workstate_cache(&cache, &wrong_digest, events).unwrap(),
        WorkStateCachePlan::Miss
    ));
    let recovered = rehydrate_workstate_projection(&cache, &wrong_digest, events).unwrap();
    assert_eq!(recovered.source, WorkStateProjectionSource::JournalReplay);
    assert_eq!(recovered.projection, full);

    // A different branch token is also a miss (branch/restore invalidation).
    let other_branch = WorkStateCacheIdentity {
        branch_token: "other".into(),
        ..good
    };
    let recovered = rehydrate_workstate_projection(&cache, &other_branch, events).unwrap();
    assert_eq!(recovered.source, WorkStateProjectionSource::JournalReplay);
    assert_eq!(recovered.projection, full);
}

#[test]
fn workstate_corrupted_cache_falls_back_without_repairing_it() {
    let root = tempdir().unwrap();
    let journal = rich_journal(root.path());
    let events = journal.events();
    let full = TaskProjection::reduce(events).unwrap();

    // (a) A garbage, non-SQLite cache file must never be guessed into truth.
    let cache = root.path().join("garbage.sqlite3");
    fs::write(&cache, b"this is not a sqlite database").unwrap();
    let identity = identity_for(events, "branch");
    let before = fs::read(&cache).unwrap();
    let recovered = rehydrate_workstate_projection(&cache, &identity, events).unwrap();
    assert_eq!(recovered.source, WorkStateProjectionSource::JournalReplay);
    assert_eq!(recovered.projection, full);
    assert_eq!(fs::read(&cache).unwrap(), before);

    // (b) A structurally valid cache with a tampered row (digest fault) must
    // replay from the journal, not serve the tampered row.
    let cache = root.path().join("tampered.sqlite3");
    rebuild_workstate_cache(&cache, &full, &identity).unwrap();
    let connection = rusqlite::Connection::open(&cache).unwrap();
    connection
        .execute("UPDATE attempts SET verdict='tampered' WHERE id='a1'", [])
        .unwrap();
    drop(connection);
    let before = fs::read(&cache).unwrap();
    let recovered = rehydrate_workstate_projection(&cache, &identity, events).unwrap();
    assert_eq!(recovered.source, WorkStateProjectionSource::JournalReplay);
    assert_eq!(recovered.projection, full);
    assert_eq!(fs::read(&cache).unwrap(), before);
}

#[test]
fn workstate_global_wseq_is_monotonic_across_replay_prefixes() {
    let root = tempdir().unwrap();
    let mut journal =
        NativeJournal::create_session(root.path(), "s", json!({}).as_object().unwrap().clone())
            .unwrap();
    append(&mut journal, "note", json!({"items":[{"id":1,"text":"a"}]}));
    append(
        &mut journal,
        "decision",
        json!({"text":"use X","origin":"user"}),
    );
    append(
        &mut journal,
        "action",
        json!({"name":"exec","call_id":"c","arguments":{"cmd":"observe"}}),
    );
    append(
        &mut journal,
        "tool_result",
        json!({"name":"exec","call_id":"c","status":"succeeded","text":"ok"}),
    );
    append(&mut journal, "hypothesis", json!({"statement":"h"}));

    let events = journal.events();
    let mut previous_wseq = 0u64;
    for prefix_len in 0..=events.len() {
        let projection = TaskProjection::reduce(&events[..prefix_len]).unwrap();
        assert_eq!(projection.watermark, prefix_len as u64);
        assert!(
            projection.wseq >= previous_wseq,
            "wseq regressed at prefix {prefix_len}: {} -> {}",
            previous_wseq,
            projection.wseq
        );
        previous_wseq = projection.wseq;
    }

    // Every record created in a journal with no payload-wseq values carries a
    // wseq at most the final global counter (records never outpace the bump).
    let projection = TaskProjection::reduce(events).unwrap();
    assert!(projection.wseq > 0);
    assert!(projection
        .notes
        .values()
        .all(|note| note.wseq <= projection.wseq));
    assert!(projection
        .decisions
        .values()
        .all(|d| d.wseq <= projection.wseq));
    assert!(projection
        .hypotheses
        .values()
        .all(|h| h.wseq <= projection.wseq));
    assert!(projection
        .attempts
        .values()
        .all(|a| a.wseq <= projection.wseq));
}

#[test]
fn file_slate_lru_bounds_char_cost_not_just_entry_count() {
    let root = tempdir().unwrap();
    let mut slate = FileSlate::new(root.path()).unwrap();
    for index in 0..30 {
        let name = format!("{index}.rs");
        fs::write(root.path().join(&name), "").unwrap();
        // ~100k chars per entry; the 2M-char budget must evict, not just the
        // 256-entry cap.
        slate.record_content(Path::new(&name), &"x".repeat(100_000));
    }
    let held = slate.held_paths();
    assert!(held.len() < 30, "char budget never evicted: {held:?}");
    assert!(held.len() <= 20, "held more than the 2M-char budget allows");
}

#[test]
fn file_slate_hash_heals_mtime_only_change() {
    let root = tempdir().unwrap();
    let path = root.path().join("a");
    fs::write(&path, "alpha\nbeta\n").unwrap();
    let mut slate = FileSlate::new(root.path()).unwrap();
    slate.record_content(Path::new("a"), "alpha\nbeta\n");
    assert_eq!(slate.heals, 0);

    // Force a distinct mtime while size+content stay identical: the recorded
    // full-content hash must let the slate heal instead of declaring stale.
    let file = fs::File::open(&path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000))
        .unwrap();
    assert!(slate.covered_slice(Path::new("a"), 1, 2).is_some());
    assert_eq!(slate.heals, 1, "mtime-only change did not heal via hash");
}

#[test]
fn file_slate_refuses_same_size_content_change() {
    let root = tempdir().unwrap();
    let path = root.path().join("a");
    fs::write(&path, "abc\n").unwrap();
    let mut slate = FileSlate::new(root.path()).unwrap();
    slate.record_content(Path::new("a"), "abc\n");

    // Same size, different bytes, distinct mtime: the content hash no longer
    // matches the recorded one, so the slate must refuse to serve stale lines.
    fs::write(&path, "def\n").unwrap();
    let file = fs::File::open(&path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000))
        .unwrap();
    assert!(slate.covered_slice(Path::new("a"), 1, 1).is_none());
    assert_eq!(slate.heals, 0, "content change must not heal");
}

#[test]
fn file_slate_record_read_bounds_oversized_line_ranges_without_panic() {
    let root = tempdir().unwrap();
    fs::write(root.path().join("a"), "x\n").unwrap();
    let mut slate = FileSlate::new(root.path()).unwrap();
    let header = format!(
        "{}  (2 lines, showing 0-18446744073709551615)\n",
        root.path().join("a").display()
    );
    let body = "    0\ta\n18446744073709551615\tb";
    slate.record_read(Path::new("a"), &format!("{header}{body}"), None);
    // The absurd range must be refused, not overflow the line-count bound.
    assert!(slate.held_paths().is_empty());
}

#[test]
fn ledger_never_promotes_assistant_claims_to_decisions() {
    let events = vec![
        json!({"n":1,"kind":"assistant","text":"I decided to use BM25 for recall."}),
        json!({"n":2,"kind":"user","text":"We decided to use BM25 for recall."}),
        json!({"n":3,"kind":"objective","text":"We decided to ship the cache."}),
        json!({"n":4,"kind":"note","text":"decided to raise the budget."}),
        json!({"n":5,"kind":"tool_result","text":"decided to retry once more."}),
    ];
    let entries = extract_ledger(&events, 600);
    assert_eq!(entries.len(), 5);
    // The assistant's claim must land in `claims`, never `decisions`.
    assert!(!entries[0].claims.is_empty());
    assert!(entries[0].decisions.is_empty(), "assistant claim promoted");
    // Every provenance-bearing kind promotes to `decisions`.
    for entry in &entries[1..] {
        assert!(!entry.decisions.is_empty(), "{entry:?}");
        assert!(entry.claims.is_empty(), "{entry:?}");
    }
}

#[test]
fn knowledge_compaction_is_deterministic_and_bounded() {
    fn feed(ledger: &mut KnowledgeLedger, n: usize) {
        for i in 0..n {
            match i % 3 {
                0 => {
                    ledger.record_map_result(
                        "tree",
                        &format!("t{i}"),
                        &format!("content {i} "),
                        i as i64,
                        None,
                    );
                }
                1 => {
                    ledger.record_memory_result(
                        &format!("pat{i}"),
                        &format!("hit {i}\n"),
                        i as i64,
                        None,
                    );
                }
                _ => {
                    ledger.record_scratch(
                        &format!("scratch/{i}"),
                        &format!("scratch body {i}"),
                        None,
                        None,
                        i as i64,
                        None,
                    );
                }
            }
        }
    }

    let root = tempdir().unwrap();
    let mut first = KnowledgeLedger::new(root.path()).unwrap();
    let mut second = KnowledgeLedger::new(root.path()).unwrap();
    feed(&mut first, 400);
    feed(&mut second, 400);
    assert!(first.entries().len() <= 256, "compaction cap exceeded");
    assert_eq!(
        first.entries(),
        second.entries(),
        "identical input must compact deterministically"
    );
}

#[test]
fn knowledge_compaction_prefers_full_reads_over_scratch() {
    let root = tempdir().unwrap();
    fs::write(root.path().join("f"), "a\nb\n").unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    ledger.record_file_read(
        "f",
        "f  (2 lines, showing 1-2)\n1\ta\n2\tb\n",
        ReadRecordOptions {
            full: true,
            ..Default::default()
        },
    );
    ledger.record_scratch("scratch/s", "different body", None, None, 2, None);
    ledger.compact(1, 1_000_000);
    assert_eq!(ledger.entries().len(), 1);
    assert_eq!(ledger.entries()[0].source_kind, "file_read");
    assert!(ledger.entries()[0].is_full);
}

#[test]
fn knowledge_scratch_pointer_resolves_to_source_entry() {
    let root = tempdir().unwrap();
    fs::write(root.path().join("src.rs"), "a\nb\n").unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    let source = ledger.record_file_read(
        "src.rs",
        "src.rs  (2 lines, showing 1-2)\n1\ta\n2\tb\n",
        ReadRecordOptions {
            full: false,
            ..Default::default()
        },
    );
    let scratch = ledger.record_scratch("scratch/copy", "a\nb\n", None, None, 2, None);
    assert_eq!(
        scratch.pointer.as_deref(),
        Some(source.source_path.as_str())
    );

    // The scratch map points back at the non-stale source entry.
    let found = ledger.find_scratch_duplicate("scratch/copy", Some("a\nb\n"));
    assert_eq!(found.unwrap().source_kind, "file_read");
}

#[test]
fn knowledge_redacted_read_is_flagged_and_refuses_heal() {
    let root = tempdir().unwrap();
    let path = root.path().join("secret");
    fs::write(&path, "a\nb\n").unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    let entry = ledger.record_file_read(
        "secret",
        "secret  (2 lines, showing 1-2)\n1\t[redacted:secret-marked-by-user]\n2\t[redacted-by-kepik]\n",
        ReadRecordOptions {
            full: true,
            ..Default::default()
        },
    );
    assert!(entry.redacted);
    assert!(entry.coverage.contains("redacted"));

    // An mtime-only change must NOT heal a redacted entry: the raw bytes were
    // never verified, so the ledger must mark it stale instead.
    let file = fs::File::open(&path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000))
        .unwrap();
    assert_eq!(
        ledger.find_overlapping_read("secret", 1, 1, None).status,
        "stale"
    );
}

#[test]
fn knowledge_oversized_offset_and_limit_do_not_panic() {
    let root = tempdir().unwrap();
    fs::write(root.path().join("a"), "x\n").unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    // Unverified (header-less) read with extreme caller offsets: the bounded
    // range arithmetic must saturate, not overflow.
    ledger.record_file_read(
        "a",
        "plain content",
        ReadRecordOptions {
            offset: i64::MAX,
            limit: i64::MAX,
            ..Default::default()
        },
    );

    // A verified PARTIAL read, then a query at the far end of the range space:
    // the request cannot be covered, but it must not overflow the arithmetic.
    ledger.record_file_read(
        "b",
        "b  (2 lines, showing 1-1)\n1\tx\n",
        ReadRecordOptions {
            offset: 1,
            limit: 1,
            file_sig: Some((6, 1)),
            ..Default::default()
        },
    );
    let result = ledger.find_overlapping_read("b", i64::MAX, i64::MAX, Some((6, 1)));
    assert_eq!(result.status, "none");
}

#[test]
fn knowledge_state_block_does_not_panic_on_oversized_header_ranges() {
    let root = tempdir().unwrap();
    let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
    ledger.record_file_read(
        "c",
        "c  (9223372036854775807 lines, showing 500-9223372036854775807)\n500\tx\n",
        ReadRecordOptions {
            offset: 500,
            limit: 1,
            ..Default::default()
        },
    );
    let state = ledger.state_block(12, 4000);
    assert!(
        state.contains("next unread"),
        "unexpected state block: {state}"
    );
}
