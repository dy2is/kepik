//! Native storage qualification in disposable roots. Subprocesses are real
//! Rust test executables, never Python helpers or daemon effect owners.
use kepik_core::{
    memory::workstate_projection::{
        rebuild_workstate_cache, rehydrate_workstate_projection, TaskProjection,
        WorkStateCacheIdentity, WorkStateProjectionSource,
    },
    NativeJournal,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use tempfile::tempdir;

const OP: &str = "KEPIK_NATIVE_STORAGE_TEST_OPERATION";
const PATH: &str = "KEPIK_NATIVE_STORAGE_TEST_JOURNAL";

struct Peer {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<std::process::ChildStdout>,
}

impl Peer {
    fn start(operation: &str, path: &Path) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native_storage_child", "--nocapture"])
            .env(OP, operation)
            .env(PATH, path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut peer = Self {
            child,
            input,
            output,
        };
        peer.until("NATIVE_READY");
        peer
    }

    fn until(&mut self, marker: &str) {
        loop {
            let mut line = String::new();
            assert!(
                self.output.read_line(&mut line).unwrap() > 0,
                "child exited before {marker}"
            );
            if line.trim() == marker {
                return;
            }
        }
    }

    fn release(&mut self) {
        self.input.take().unwrap().write_all(b"go\n").unwrap();
    }

    fn finish(mut self) {
        self.input.take();
        let status = self.child.wait().unwrap();
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(status.success(), "native child failed: {stderr}");
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn native_storage_child() {
    let Ok(operation) = std::env::var(OP) else {
        return;
    };
    let path = std::path::PathBuf::from(std::env::var_os(PATH).unwrap());
    let mut journal = NativeJournal::open(&path).unwrap();
    let lease = (operation == "lease").then(|| journal.try_acquire_turn_lease().unwrap());
    // In serial mode libtest leaves the test name on the current line.
    // The parent only releases this process after a standalone marker.
    println!("\nNATIVE_READY");
    std::io::stdout().flush().unwrap();
    let mut command = String::new();
    std::io::stdin().read_line(&mut command).unwrap();
    assert_eq!(command.trim(), "go");
    match operation.as_str() {
        "writer-a" | "writer-b" => {
            for index in 0..30 {
                journal
                    .append(
                        "native_fact",
                        Map::from_iter([
                            ("writer".into(), Value::String(operation.clone())),
                            ("index".into(), Value::from(index)),
                        ]),
                    )
                    .unwrap();
            }
        }
        "lease" => drop(lease),
        "checkpoint" => {
            for _ in 0..12 {
                journal
                    .checkpoint(&[], Some(path.parent().unwrap()))
                    .unwrap();
            }
        }
        "try-lease" => match journal.try_acquire_turn_lease() {
            Ok(_) => panic!("foreign lease should be held"),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock),
        },
        _ => panic!("unknown child operation"),
    }
}

#[test]
fn native_user_decision_survives_reopen_and_matches_staged_workstate_cache() {
    let root = tempdir().unwrap();
    let path = root.path().join("session/events.jsonl");
    let cache = root.path().join("workstate.sqlite3");
    let text = "Use the stable runner";
    let why = "The nightly runner changes without notice";
    let payload = json!({
        "id": "d1",
        "text": text,
        "why": why,
        "origin": "user",
        "foreign_extension": {"labels": ["fixture"], "version": 2},
    });
    let mut journal = NativeJournal::create(&path).unwrap();
    let written = journal
        .append("decision", payload.as_object().unwrap().clone())
        .unwrap();
    let before = TaskProjection::reduce(journal.events()).unwrap();
    let identity = WorkStateCacheIdentity {
        // The just-written native file is canonical JSONL for this prefix.
        source_journal_sha256: format!("{:x}", Sha256::digest(std::fs::read(&path).unwrap())),
        event_count: journal.events().len() as u64,
        branch_token: "fixture-branch".into(),
    };
    rebuild_workstate_cache(&cache, &before, &identity).unwrap();
    drop(journal);

    let reopened = NativeJournal::open(&path).unwrap();
    let [event] = reopened.events() else {
        panic!("expected one native event after reopen");
    };
    assert_eq!(event.kind, "decision");
    assert_eq!(&event.payload, payload.as_object().unwrap());
    assert!(!event.event_id.is_empty());
    assert_eq!(event.event_id, written.event_id);
    assert_eq!(event.seq, written.seq);

    let fresh = TaskProjection::reduce(reopened.events()).unwrap();
    let decision = &fresh.decisions["d1"];
    assert_eq!(decision.text, text);
    assert_eq!(decision.why, why);
    assert_eq!(decision.origin, "user");
    assert_eq!(decision.ev, event.seq);

    let cached = rehydrate_workstate_projection(&cache, &identity, reopened.events()).unwrap();
    assert_eq!(cached.source, WorkStateProjectionSource::CacheFast);
    assert_eq!(cached.projection, fresh);
}

#[test]
fn native_writers_across_processes_keep_dense_positions_and_stable_unique_ids() {
    let root = tempdir().unwrap();
    let path = root.path().join("session/events.jsonl");
    let mut journal = NativeJournal::create(&path).unwrap();
    let mut a = Peer::start("writer-a", &path);
    let mut b = Peer::start("writer-b", &path);
    a.release();
    b.release();
    for index in 0..30 {
        journal
            .append(
                "native_fact",
                Map::from_iter([
                    ("writer".into(), Value::String("parent".into())),
                    ("index".into(), Value::from(index)),
                ]),
            )
            .unwrap();
    }
    a.finish();
    b.finish();
    let journal = NativeJournal::open(&path).unwrap();
    assert_eq!(journal.events().len(), 90);
    assert!(journal
        .events()
        .iter()
        .enumerate()
        .all(|(position, event)| event.seq == position as u64));
    assert_eq!(
        journal
            .events()
            .iter()
            .map(|event| &event.event_id)
            .collect::<HashSet<_>>()
            .len(),
        90
    );
    assert_eq!(
        journal
            .events()
            .iter()
            .map(|event| (
                event.payload["writer"].as_str().unwrap(),
                event.payload["index"].as_u64().unwrap()
            ))
            .collect::<HashSet<_>>()
            .len(),
        90
    );
}

#[test]
fn native_turn_lease_blocks_foreign_process_and_is_released_after_process_death() {
    let root = tempdir().unwrap();
    let path = root.path().join("session/events.jsonl");
    let journal = NativeJournal::create(&path).unwrap();
    let mut owner = Peer::start("lease", &path);
    let mut competitor = Peer::start("try-lease", &path);
    competitor.release();
    competitor.finish();
    assert_eq!(
        journal.try_acquire_turn_lease().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    owner.child.kill().unwrap();
    let status = owner.child.wait().unwrap();
    assert!(!status.success());
    let lease = journal.try_acquire_turn_lease().unwrap();
    assert!(lease.path().is_file());
}

#[test]
fn native_checkpoint_ids_are_unique_across_processes_without_journal_mutation() {
    let root = tempdir().unwrap();
    let path = root.path().join("session/events.jsonl");
    let mut journal = NativeJournal::create(&path).unwrap();
    journal.append("user", Map::new()).unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut a = Peer::start("checkpoint", &path);
    let mut b = Peer::start("checkpoint", &path);
    a.release();
    b.release();
    for _ in 0..12 {
        journal.checkpoint(&[], Some(root.path())).unwrap();
    }
    a.finish();
    b.finish();
    for id in 0..36 {
        assert!(journal.inspect_checkpoint(id).unwrap().restorable);
    }
    assert!(!path.parent().unwrap().join("ckpt/c36").exists());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
