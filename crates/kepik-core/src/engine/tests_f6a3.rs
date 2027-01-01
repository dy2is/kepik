//! F6a3 — context spine (KEPIK_CONTEXT_SPINE) + staged-write drivers O-1..O-4.
//!
//! Test corpus:
//! 1. O-tests (staged-write drivers, self-contained).
//! 2. Spine flag, assembly, and engine-seam tests (RED 1..6).
//! 3. OFF pin: an explicit OFF decision sends the composed prompt plus the
//!    current user message (no journal history) and performs no extra IO.
//! 4. Resolved-decision pin: an engine built with an explicit spine decision
//!    never re-reads `KEPIK_CONTEXT_SPINE`, so a mid-process environment change
//!    cannot diverge from the operator's config (unset still defaults to ON).

use super::tests::{Harness, Response, ScriptedProvider};
use super::*;
use crate::engine::journal_port::ContextJournalSnapshot;
use crate::journal::JournalEvent;
use crate::memory::consolidation::boundary_skip;
use crate::memory::fold_promotion::FoldCandidate;
use crate::memory::project_writer::StagedProjectMemory;
use crate::memory::promotion::PromotionOutcome;
use serde_json::json;
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
use tempfile::TempDir;

/// Serialize `KEPIK_CONTEXT_SPINE` manipulation across this module's tests
/// (rustc test threads run in parallel; every reader of the env in the crate
/// parses it identically, but two writers must never interleave).
fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().unwrap()
}

fn now_fixed() -> f64 {
    1_736_000_000.0
}

fn fold_candidate(key: &str, text: &str) -> FoldCandidate {
    FoldCandidate {
        text: text.to_owned(),
        topic: "decisions",
        key: key.to_owned(),
        source: "session:sid-fold:fold:0-3".to_owned(),
        kind: "semantic",
    }
}

fn r2_candidate(key: &str, text: &str) -> crate::memory::consolidation::R2Candidate {
    crate::memory::consolidation::R2Candidate {
        text: text.to_owned(),
        topic: "deploy",
        key: key.to_owned(),
        source: "receipt",
        kind: "recipe",
    }
}

const STAGE_DDL: &str = "CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT NOT NULL,key TEXT,text TEXT NOT NULL,source TEXT NOT NULL,created REAL NOT NULL,status TEXT NOT NULL DEFAULT 'active',supersedes TEXT,pinned INTEGER NOT NULL DEFAULT 0,importance INTEGER NOT NULL DEFAULT 1,access_count INTEGER NOT NULL DEFAULT 0,last_access REAL,kind TEXT NOT NULL DEFAULT 'semantic',valid_from REAL,superseded_at REAL); CREATE TABLE links(src TEXT NOT NULL,dst TEXT NOT NULL,score REAL NOT NULL,created REAL NOT NULL,PRIMARY KEY(src,dst));";

/// A real staged private copy over a fresh source database (the promotion
/// lane's `staged_fixture` shape): staging copies bytes, never mutates source.
fn staged_open(root: &TempDir) -> StagedProjectMemory {
    let source = root.path().join("source.sqlite3");
    rusqlite::Connection::open(&source)
        .unwrap()
        .execute_batch(STAGE_DDL)
        .unwrap();
    StagedProjectMemory::stage(&source, &root.path().join("staged")).unwrap()
}

fn staged_note_count(staged: &StagedProjectMemory) -> usize {
    context_pipeline::cluster_rows(staged).len()
}

fn clean_answer(text: &str) -> String {
    let mut body = String::new();
    body += &format!(
        "data: {}\n\n",
        json!({"choices": [{"delta": {"content": text}}]})
    );
    body += &format!(
        "data: {}\n\n",
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})
    );
    body += "data: [DONE]\n\n";
    body
}

fn spine_for(workspace: &std::path::Path, sid: &str) -> context_pipeline::SharedContextPipeline {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(workspace).unwrap();
    Arc::new(
        context_pipeline::ContextPipeline::open(
            context_pipeline::ContextSpineConfig { enabled: true },
            &home,
            workspace,
            sid,
        )
        .unwrap(),
    )
}

const EPISODE_SID: &str = "episode-rehearsal";
const EPISODE_CLAIM: &str = "We decided to use Cedar.";

fn assert_episode_workstate(workstate: &str) {
    assert!(workstate.contains("d1 (user): Use Birch · why: Easy to read (ev:1)"));
    assert!(workstate.contains("d2 (user): Reject Elm · why: Too faint (ev:2)"));
    assert!(!workstate.contains("Cedar"));
    assert!(!workstate.contains("Larch"));
}

fn seed_episode_history(journal: &mut Journal, with_receipt: bool) {
    // Five assistant rows give pressure one span to fold while keeping its
    // four recent exchanges inline.
    let mut reply = json!({"text": format!("{EPISODE_CLAIM}\n{}", "padding ".repeat(2000))});
    if with_receipt {
        reply["tool_calls"] =
            json!([{"id": "old-read", "name": "read", "arguments": {"path": "label.txt"}}]);
    }
    for (kind, fields) in [
        ("user", json!({"text": "Choose a label."})),
        (
            "decision",
            json!({"id": "d1", "text": "Use Birch", "why": "Easy to read", "origin": "user"}),
        ),
        (
            "decision",
            json!({"id": "d2", "text": "Reject Elm", "why": "Too faint", "origin": "user"}),
        ),
        ("assistant", reply),
    ] {
        journal.emit(kind, fields).unwrap();
    }
    if with_receipt {
        journal
            .emit("action", json!({"call_id": "old-read", "name": "read"}))
            .unwrap();
        journal
            .emit(
                "tool_result",
                json!({"call_id": "old-read", "name": "read", "status": "succeeded", "text": "Label receipt."}),
            )
            .unwrap();
    }
    for (kind, fields) in [
        ("assistant", json!({"text": "Noted."})),
        ("assistant", json!({"text": "Understood."})),
        ("assistant", json!({"text": "Ready."})),
        ("assistant", json!({"text": "Continuing."})),
        ("turn_end", json!({"reason": "done"})),
    ] {
        journal.emit(kind, fields).unwrap();
    }
}

#[tokio::test]
async fn deterministic_pressure_episode_survives_journal_reopen() {
    use std::{fs, time::Duration};

    const SID: &str = EPISODE_SID;
    const CLAIM: &str = EPISODE_CLAIM;
    let root = TempDir::new().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("cwd");
    fs::create_dir(&workspace).unwrap();
    let provider = ScriptedProvider::start(vec![
        Response::sse(clean_answer("First scripted reply.")),
        Response::sse(clean_answer("Second scripted reply.")),
    ])
    .await;
    let make_engine = |journal, window, write| {
        let spine = Arc::new(
            context_pipeline::ContextPipeline::open(
                context_pipeline::ContextSpineConfig { enabled: true },
                &home,
                &workspace,
                SID,
            )
            .unwrap(),
        );
        spine.configure_episode_rehearsal(window, write);
        Engine::with_parts_spine(
            journal,
            FsTool::new(&workspace).unwrap(),
            ProviderClient::with_direct_protocol(provider.url(), "", ProviderProtocol::OpenAi)
                .unwrap(),
            Box::new(RejectingToolHost),
            "test-model",
            Some(spine),
        )
    };

    let mut journal = Journal::new(&home, SID).unwrap();
    seed_episode_history(&mut journal, false);
    let events_path = journal.events_path().to_owned();
    let scratch_dir = journal.session_dir().join("scratch");
    assert!(!scratch_dir.exists());
    let seeded_bytes = fs::read(&events_path).unwrap();
    drop(journal);
    let journal = Journal::open_existing(&home, SID).unwrap();
    let expected_span: Vec<Value> = journal.read_all().unwrap()[..4]
        .iter()
        .map(JournalEvent::to_value)
        .collect();
    let expected_spill = serde_json::to_vec(&expected_span).unwrap();
    let mut engine = make_engine(journal, 6144, true);
    let mut prefix = None;
    tokio::time::timeout(
        Duration::from_secs(5),
        engine.chat_events("What should the label say?", |event| {
            if matches!(event, EngineEvent::UserAccepted { .. }) {
                prefix = Some(fs::read(&events_path).unwrap());
            }
        }),
    )
    .await
    .expect("pressure turn deadline")
    .unwrap();
    drop(engine);

    let prefix = prefix.expect("durable pre-assembly journal");
    let first_bytes = fs::read(&events_path).unwrap();
    assert!(
        prefix.starts_with(&seeded_bytes),
        "seeded JSONL was changed"
    );
    assert!(
        first_bytes.starts_with(&prefix),
        "original JSONL was changed"
    );
    let journal = Journal::open_existing(&home, SID).unwrap();
    let rows = journal.read_all().unwrap();
    let append_n = prefix.iter().filter(|&&byte| byte == b'\n').count();
    let episode = &rows[append_n];
    assert_eq!(episode.kind(), Some("episode"));
    assert_eq!(episode.get("deterministic"), Some(&json!(true)));
    assert_eq!(episode.get("start"), Some(&json!(0)));
    assert_eq!(episode.get("end"), Some(&json!(4)));
    assert_eq!(rows[append_n + 1].kind(), Some("provider_request"));
    let budget = rows[append_n + 1].get("context_budget").unwrap();
    assert_eq!(budget["window"], 6144);
    assert_eq!(budget["window_source"], "model");
    assert!(budget["rungs"].as_array().unwrap().iter().any(|rung| {
        rung.as_str()
            .is_some_and(|s| s.starts_with("deterministic-episode:"))
    }));
    assert!(budget["before_tokens"].as_u64().unwrap() > budget["available"].as_u64().unwrap());
    assert!(!budget.to_string().contains(CLAIM));
    let source = episode.get("source").and_then(Value::as_str).unwrap();
    let source_path = scratch_dir.join(source);
    assert_eq!(source_path.parent(), Some(scratch_dir.as_path()));
    assert_eq!(fs::read(&source_path).unwrap(), expected_spill);
    let digest: Value =
        serde_json::from_str(episode.get("text").and_then(Value::as_str).unwrap()).unwrap();
    assert_eq!(digest["ledger"]["event_span"], json!([0, 4]));
    assert_eq!(digest["ledger"]["claims"], json!([CLAIM]));
    assert!(!digest["ledger"]["decisions"].to_string().contains("Cedar"));

    // New engine and assembler, same on-disk journal. A wide window and
    // default-deny scratch make a second in-memory fold unable to pass.
    let mut reopened = make_engine(journal, 32768, false);
    tokio::time::timeout(
        Duration::from_secs(5),
        reopened.chat_events("And why not the other label?", |_| {}),
    )
    .await
    .expect("reopened turn deadline")
    .unwrap();
    drop(reopened);
    assert!(fs::read(&events_path).unwrap().starts_with(&first_bytes));
    let rows = Journal::open_existing(&home, SID)
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| row.kind() == Some("episode"))
            .count(),
        1
    );
    assert_eq!(fs::read_dir(&scratch_dir).unwrap().count(), 1);
    assert_eq!(fs::read(&source_path).unwrap(), expected_spill);

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    for (index, request) in requests.iter().enumerate() {
        assert!(request.get("tools").is_none());
        let messages = request["messages"].as_array().unwrap();
        let contents = || messages.iter().filter_map(|msg| msg["content"].as_str());
        let history = contents().find(|text| text.starts_with("<historical-episodes"));
        if index == 0 || cfg!(target_os = "linux") {
            let history = history.expect("episode history on the provider wire");
            assert!(history.contains("[0:4]"));
            assert!(history.contains(&format!("[source: {source}]")));
            assert!(history.contains(&format!("3 assistant: {CLAIM}")));
            assert!(!contents().any(|text| text.starts_with(CLAIM)));
        } else {
            // The pure first-pass fold worked, but persisted replay must keep
            // original dialogue where the containment backend is unavailable.
            assert!(history.is_none());
            assert!(contents().any(|text| text.starts_with(CLAIM)));
        }
        assert!(messages
            .iter()
            .any(|msg| { msg["role"] == "assistant" && msg["content"] == "Continuing." }));
        let workstate = contents()
            .find(|text| text.starts_with("<work-state>"))
            .expect("active WorkState on the provider wire");
        assert_episode_workstate(workstate);
    }

    // Rewind the disposable journal to the episode append and cut its actual
    // row before the closing brace. The completed scratch spill is left in place.
    let row = first_bytes[prefix.len()..]
        .split(|&byte| byte == b'\n')
        .next()
        .unwrap();
    let torn = row.strip_suffix(b"}").unwrap();
    let mut crash_image = prefix.clone();
    crash_image.extend_from_slice(torn);
    fs::write(&events_path, &crash_image).unwrap();

    // Use the engine's journal-to-projection path without a provider request.
    let assert_inline_recovery = |journal: &journal_port::SessionJournal| {
        let snapshot = journal.read_context_snapshot().unwrap();
        assert!(snapshot
            .raw_events()
            .iter()
            .all(|row| row["kind"] != "episode"));
        let spine = context_pipeline::ContextPipeline::open(
            context_pipeline::ContextSpineConfig { enabled: true },
            &home,
            &workspace,
            SID,
        )
        .unwrap();
        spine.configure_episode_rehearsal(32768, false);
        let prepared = spine
            .assemble(
                snapshot,
                "turn-recovery",
                &[],
                "",
                None,
                Some(journal),
                crate::engine::context_pipeline::RouteIdentity {
                    model: "",
                    protocol: None,
                    route: None,
                },
            )
            .unwrap();
        assert!(prepared.stats.pressure.fold_proposal.is_none());
        let messages = &prepared.projection.messages;
        assert!(!messages
            .iter()
            .any(|message| message.content.starts_with("<historical-episodes")));
        assert!(messages
            .iter()
            .any(|message| message.role == "assistant" && message.content.starts_with(CLAIM)));
        assert_episode_workstate(
            &messages
                .iter()
                .find(|message| message.content.starts_with("<work-state>"))
                .expect("active WorkState after interrupted episode append")
                .content,
        );
    };

    let journal = Journal::open_existing(&home, SID).unwrap();
    assert_eq!(journal.event_count(), append_n);
    assert_eq!(journal.warnings().len(), 1);
    let mut journal = journal_port::SessionJournal::Flat(journal);
    assert_inline_recovery(&journal);
    assert_eq!(fs::read(&events_path).unwrap(), crash_image);

    let end = journal
        .emit("turn_end", json!({"reason": "interrupted"}))
        .unwrap();
    assert_eq!(end.n(), Some(append_n as u64));
    let archive = fs::read_dir(journal.session_dir())
        .unwrap()
        .map(|entry| entry.unwrap())
        .find(|entry| entry.file_name().to_string_lossy().starts_with("torn-"))
        .expect("append must archive the partial episode row");
    assert_eq!(fs::read(archive.path()).unwrap(), torn);
    assert!(fs::read(&events_path).unwrap().starts_with(&prefix));
    assert_eq!(fs::read(&source_path).unwrap(), expected_spill);
    drop(journal);

    let journal = Journal::open_existing(&home, SID).unwrap();
    assert!(journal.warnings().is_empty());
    assert_eq!(journal.event_count(), append_n + 1);
    assert_inline_recovery(&journal_port::SessionJournal::Flat(journal));
}

#[cfg(target_os = "linux")]
#[path = "tests_episode_binding.rs"]
mod episode_binding;

#[test]
fn same_session_episode_pressure_keeps_attributed_workstate() {
    use crate::engine::journal_port::SessionEvent;
    use crate::memory::context_assembly::{
        AssembleInputs, AssemblySettings, ContextAssembler, KnownState, ModelProfile,
        PressureSettings,
    };
    use crate::memory::pager::ScratchWriter;
    use crate::memory::{workstate_projection::TaskProjection, MemoryStore};
    use crate::native_journal::{NativeEvent, SCHEMA};
    use std::{cell::RefCell, collections::BTreeMap};

    #[derive(Default)]
    struct Scratch(RefCell<BTreeMap<String, String>>);

    impl ScratchWriter for Scratch {
        fn offload(&self, tag: &str, content: &str) -> Option<String> {
            self.0.borrow_mut().insert(tag.into(), content.into());
            Some(tag.into())
        }

        fn stored_bytes(&self, path: &str) -> Option<u64> {
            self.0.borrow().get(path).map(|text| text.len() as u64)
        }
    }

    let claim = "We decided to use Cedar.";
    // The episode rung keeps four assistant exchanges inline, so make only
    // the first of five large enough to force pressure.
    let native: Vec<_> = [
        ("user", json!({"text": "Choose a label."})),
        (
            "decision",
            json!({"id": "d1", "text": "Use Birch", "why": "Easy to read", "origin": "user"}),
        ),
        (
            "decision",
            json!({"id": "d2", "text": "Reject Elm", "why": "Too faint", "origin": "user"}),
        ),
        (
            "assistant",
            json!({"text": format!("{claim}\n{}", "padding ".repeat(2000))}),
        ),
        ("assistant", json!({"text": "Noted."})),
        ("assistant", json!({"text": "Understood."})),
        ("assistant", json!({"text": "Ready."})),
        ("assistant", json!({"text": "Continuing."})),
        ("user", json!({"text": "What should the label say?"})),
    ]
    .into_iter()
    .enumerate()
    .map(|(seq, (kind, payload))| NativeEvent {
        schema: SCHEMA.into(),
        seq: seq as u64,
        event_id: format!("fixture-{seq}"),
        ts: 0.0,
        kind: kind.into(),
        payload: payload.as_object().unwrap().clone(),
        legacy: None,
        extra: Default::default(),
    })
    .collect();
    let task = TaskProjection::reduce(&native).unwrap();
    let events: Vec<_> = native
        .into_iter()
        .map(|event| SessionEvent::Native(Box::new(event)).to_value())
        .collect();
    let root = TempDir::new().unwrap();
    let memory = MemoryStore::open(&root.path().join("empty-home"), root.path()).unwrap();
    let scratch = Scratch::default();
    let settings = AssemblySettings {
        tools: &[],
        system: "",
        turn_id: "pressure-fixture",
        now: now_fixed(),
        sid: "label-session",
        prior_session: "",
        constraints: &[],
        render: Default::default(),
        strict_memory: false,
        tool_budget: None,
        pressure: PressureSettings {
            micro_compact_fraction: 0.0,
            ..Default::default()
        },
        recall: Default::default(),
        journal_path: None,
        slate: Default::default(),
    };
    // Drive the assembler's render-only pressure seam, not a native Engine
    // request. The in-memory spill provides the episode proof without a write
    // to the journal or staged project memory.
    let assemble = |window| {
        ContextAssembler::new()
            .assemble(AssembleInputs {
                events: &events,
                task: &task,
                memory: &memory,
                known: KnownState::default(),
                scratch: &scratch,
                staged: None,
                profile: &ModelProfile {
                    window,
                    default_max_output: 1024,
                    chars_per_token: Some(3.0),
                    model: "fixture",
                },
                settings: &settings,
            })
            .unwrap()
    };
    let (wide, wide_stats) = assemble(32768);
    let (compact, stats) = assemble(4096);
    assert!(wide_stats.pressure.rungs.is_empty());
    assert!(stats.pressure.before_tokens > stats.pressure.available);
    assert!(stats.pressure.fits);
    let fold = stats.pressure.fold_proposal.expect("deterministic episode");
    assert!(fold.deterministic);
    assert_eq!((fold.start, fold.end), (0, 4));
    let source = fold.source.as_deref().expect("verified spill source");
    let spill: Value = serde_json::from_str(&scratch.0.borrow()[source]).unwrap();
    assert_eq!(spill.as_array().unwrap().as_slice(), &events[..4]);
    let episode: Value = serde_json::from_str(&fold.text).unwrap();
    assert_eq!(episode["ledger"]["claims"], json!([claim]));
    assert!(!episode["ledger"]["decisions"]
        .as_array()
        .unwrap()
        .contains(&json!(claim)));

    let wide = wide.messages();
    let compact = compact.messages();
    assert!(wide
        .iter()
        .any(|m| m.role == "assistant" && m.text.starts_with(claim)));
    assert!(!compact
        .iter()
        .any(|m| m.role == "assistant" && m.text.starts_with(claim)));
    assert!(compact.iter().any(|m| {
        m.text.starts_with("<historical-episodes")
            && m.text.contains(&format!("3 assistant: {claim}"))
            && m.text.contains(&format!("[source: {source}]"))
    }));
    for messages in [&wide, &compact] {
        let state = &messages
            .iter()
            .find(|message| message.text.starts_with("<work-state>"))
            .expect("work-state tail")
            .text;
        assert!(state.starts_with("<work-state>"));
        assert!(state.contains("d1 (user): Use Birch · why: Easy to read (ev:1)"));
        assert!(state.contains("d2 (user): Reject Elm · why: Too faint (ev:2)"));
        assert!(!state.contains("Cedar"), "assistant claim is not WorkState");
    }
}

// ---------------------------------------------------------------------------
// O-1 — find-before-write against the staged copy
// ---------------------------------------------------------------------------

#[test]
fn r2_writer_finds_before_write_within_run() {
    let root = TempDir::new().unwrap();
    let staged = staged_open(&root);
    let mut write = context_pipeline::r2_write_closure(&staged, "sid-o1", now_fixed());

    let first = write(&r2_candidate("k1", "r1: restart the sidecar"));
    assert!(
        matches!(first, PromotionOutcome::Written),
        "first write: {first:?}"
    );

    // Same (topic,key) within the same run: the closure re-derives the ACTIVE
    // set from the staged database and refuses a second row.
    let second = write(&r2_candidate("k1", "r1: restart the sidecar again"));
    assert!(
        matches!(second, PromotionOutcome::Duplicate),
        "second write: {second:?}"
    );
    assert_eq!(staged_note_count(&staged), 1);

    // A NEW closure (the next consolidation run) still finds the key: the gate
    // is the staged database, not closure-local state.
    drop(write);
    let mut write = context_pipeline::r2_write_closure(&staged, "sid-o1", now_fixed());
    let outcome = write(&r2_candidate("k1", "r1: restart the sidecar (re-derived)"));
    assert!(
        matches!(outcome, PromotionOutcome::Duplicate),
        "cross-run: {outcome:?}"
    );

    // A different key writes freely.
    assert!(matches!(
        write(&r2_candidate("k2", "r2: pin the image tag")),
        PromotionOutcome::Written
    ));
    assert_eq!(staged_note_count(&staged), 2);
}

#[test]
fn fold_write_closure_finds_before_write() {
    let root = TempDir::new().unwrap();
    let staged = staged_open(&root);
    let mut write = context_pipeline::fold_write_closure(&staged, "sid-o1f", now_fixed());

    let first = write(&fold_candidate(
        "fk1",
        "folded constraint: no Friday deploys",
    ));
    assert!(
        matches!(first, PromotionOutcome::Written),
        "fold first: {first:?}"
    );
    let second = write(&fold_candidate(
        "fk1",
        "folded constraint: no Friday deploys",
    ));
    assert!(
        matches!(second, PromotionOutcome::Duplicate),
        "fold second: {second:?}"
    );
    assert_eq!(staged_note_count(&staged), 1);
}

#[test]
fn o1_write_failure_surfaces_as_error_not_written() {
    let root = TempDir::new().unwrap();
    let staged = staged_open(&root);
    // A corrupt working database makes remember() fail; the closure must
    // surface the failure as `Error`, never fabricate `Written`.
    std::fs::write(staged.database_path(), b"not a sqlite db").unwrap();
    let mut write = context_pipeline::r2_write_closure(&staged, "sid-o1x", now_fixed());
    let outcome = write(&r2_candidate("kx", "doomed write"));
    assert!(
        matches!(outcome, PromotionOutcome::Error),
        "broken db: {outcome:?}"
    );
}

// ---------------------------------------------------------------------------
// O-2 — boundary ladder encoding (no cwd -> "empty", never "no-root")
// ---------------------------------------------------------------------------

#[test]
fn empty_cwd_encodes_boundary_empty() {
    // Forced -> runs.
    let forced = context_pipeline::consolidation_inputs(
        true,
        true,
        true,
        Some(std::path::Path::new("/tmp")),
        30,
        0,
        5,
    );
    assert_eq!(boundary_skip(&forced), None);
    // Not forced, enough new events -> runs.
    let enough = context_pipeline::consolidation_inputs(
        true,
        false,
        true,
        Some(std::path::Path::new("/tmp")),
        30,
        10,
        5,
    );
    assert_eq!(boundary_skip(&enough), None);
    // Disabled -> skip.
    let disabled = context_pipeline::consolidation_inputs(
        false,
        false,
        true,
        Some(std::path::Path::new("/tmp")),
        30,
        0,
        5,
    );
    assert!(boundary_skip(&disabled).is_some());
    // ABSENT working directory -> Python's "empty" skip, never "no-root"
    // (reserved for a PRESENT but unresolvable memory root).
    let inputs = context_pipeline::consolidation_inputs(true, false, true, None, 30, 10, 5);
    assert_eq!(boundary_skip(&inputs), Some("empty"));
    // Present cwd but zero events -> still "empty".
    let inputs_zero_events = context_pipeline::consolidation_inputs(
        true,
        false,
        false,
        Some(std::path::Path::new("/tmp")),
        30,
        10,
        5,
    );
    assert_eq!(boundary_skip(&inputs_zero_events), Some("empty"));
}

// ---------------------------------------------------------------------------
// O-3 — session-digest inputs (sid pin, refs descending, take 3)
// ---------------------------------------------------------------------------

#[test]
fn insight_and_cluster_inputs_are_caller_owned() {
    let inputs = context_pipeline::insight_inputs("sid-live", &[9, 7, 5, 3, 1], (4, 2, 1));
    assert_eq!(inputs.sid, "sid-live");
    assert_eq!(inputs.refs, vec![9, 7, 5]);
    assert_eq!(inputs.n_verified, 4);
    assert_eq!(inputs.n_facts, 2);
    assert_eq!(inputs.n_dead, 1);

    // The caller derives DISTINCT ev numbers of ACTIVE rows, descending, and
    // hands the top 3 to the spine — the spine never reads the store itself.
    let root = TempDir::new().unwrap();
    let staged = staged_open(&root);
    {
        let mut write = context_pipeline::r2_write_closure(&staged, "sid-o3", now_fixed());
        assert!(matches!(
            write(&r2_candidate("r3a", "recipe three-a")),
            PromotionOutcome::Written
        ));
        assert!(matches!(
            write(&r2_candidate("r3b", "recipe three-b")),
            PromotionOutcome::Written
        ));
    }
    let rows = context_pipeline::cluster_rows(&staged);
    let mut refs: Vec<u64> = rows
        .iter()
        .filter_map(|row| row.text.split_whitespace().next())
        .filter_map(|token| token.trim_start_matches("ev:").parse::<u64>().ok())
        .collect();
    refs.sort_unstable();
    refs.reverse();
    refs.dedup();
    refs.truncate(3);
    let derived = context_pipeline::insight_inputs("sid-o3", &refs, (rows.len(), 0, 0));
    assert!(!derived.sid.is_empty());
    assert!(
        derived.refs.windows(2).all(|pair| pair[0] >= pair[1]),
        "refs must be descending"
    );
}

// ---------------------------------------------------------------------------
// O-4 — once-per-episode scheduling grounded in the throttle
// ---------------------------------------------------------------------------

#[test]
fn episode_runs_only_past_the_throttle() {
    // Below threshold: the episode pass must NOT run.
    let below = context_pipeline::consolidation_inputs(
        true,
        false,
        true,
        Some(std::path::Path::new("/tmp")),
        30,
        28,
        5,
    );
    assert!(!context_pipeline::episode_should_run(&below));
    // Past threshold: exactly one run.
    let enough = context_pipeline::consolidation_inputs(
        true,
        false,
        true,
        Some(std::path::Path::new("/tmp")),
        30,
        10,
        5,
    );
    assert!(context_pipeline::episode_should_run(&enough));
    // The throttle state is CALLER-owned: a fresh `state_event_n` re-enables
    // the pass (once per episode).
    let fresh = context_pipeline::consolidation_inputs(
        true,
        false,
        true,
        Some(std::path::Path::new("/tmp")),
        30,
        0,
        5,
    );
    assert!(context_pipeline::episode_should_run(&fresh));
}

// ---------------------------------------------------------------------------
// RED 1 — flag parse
// ---------------------------------------------------------------------------

#[test]
fn context_spine_flag_parses_truthy_falsy_and_rejects_unknown() {
    for truthy in ["1", "true", "on", "yes", "TRUE", "On"] {
        assert!(
            ContextSpineConfig::parse(Some(truthy)).unwrap().enabled,
            "{truthy}"
        );
    }
    for falsy in ["0", "false", "off", "no", "FALSE", "Off", ""] {
        assert!(
            !ContextSpineConfig::parse(Some(falsy)).unwrap().enabled,
            "{falsy}"
        );
    }
    assert!(
        ContextSpineConfig::parse(None).unwrap().enabled,
        "unset defaults to ON"
    );
    for invalid in ["sometimes", "yes, please", "enable"] {
        let error = ContextSpineConfig::parse(Some(invalid)).unwrap_err();
        assert_eq!(error, ContextSpineConfig::INVALID_TEXT, "{invalid}");
    }
}

/// The production split, in one helper: the boundary parses the flag once
/// ([`ContextSpineConfig::from_env`]) and construction receives only the
/// resolved bool ([`context_pipeline::build_context_spine_with`]). A parse
/// failure is mapped to the same construction-error variant the old
/// env-reading builder produced.
fn build_spine_from_env(
    home: &std::path::Path,
    workspace: &std::path::Path,
    sid: &str,
) -> Result<Option<context_pipeline::SharedContextPipeline>, EngineError> {
    let config = ContextSpineConfig::from_env()
        .map_err(|text| EngineError::ContextSpine { message: text })?;
    context_pipeline::build_context_spine_with(config.enabled, home, workspace, sid)
}

#[test]
fn context_spine_default_is_on_and_opens_on_a_fresh_home() {
    let _lock = env_lock();
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let workspace = dir.path().join("cwd");
    std::fs::create_dir_all(&workspace).unwrap();

    std::env::remove_var("KEPIK_CONTEXT_SPINE");
    let spine = build_spine_from_env(&home, &workspace, "s-default")
        .expect("a fresh home must open an empty spine, not fail");
    assert!(spine.is_some(), "default ON");
}

#[test]
fn context_spine_explicit_off_performs_no_extra_io() {
    let _lock = env_lock();
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let workspace = dir.path().join("cwd");
    std::fs::create_dir_all(&workspace).unwrap();

    std::env::set_var("KEPIK_CONTEXT_SPINE", "0");
    let spine = build_spine_from_env(&home, &workspace, "s-off").expect("flag parse");
    assert!(spine.is_none(), "explicit OFF");
    std::env::remove_var("KEPIK_CONTEXT_SPINE");
}

#[test]
fn resolved_spine_decision_ignores_later_environment_changes() {
    let _lock = env_lock();
    let root = TempDir::new().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    std::env::set_var("KEPIK_CONTEXT_SPINE", "on");
    let off = Engine::new_with_workspace_spine(
        &home,
        "s-resolved-off",
        &workspace,
        "http://127.0.0.1:9",
        "",
        "test-model",
        false,
    )
    .expect("explicit resolved OFF must not read the environment");
    assert!(off.context_spine.is_none(), "resolved OFF must stay OFF");

    std::env::set_var("KEPIK_CONTEXT_SPINE", "off");
    let on = Engine::new_with_workspace_spine(
        &home,
        "s-resolved-on",
        &workspace,
        "http://127.0.0.1:9",
        "",
        "test-model",
        true,
    )
    .expect("explicit resolved ON must not read the environment");
    assert!(on.context_spine.is_some(), "resolved ON must stay ON");
    std::env::remove_var("KEPIK_CONTEXT_SPINE");
}

#[test]
fn invalid_flag_is_a_construction_error_not_a_turn_error() {
    let _lock = env_lock();
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let workspace = dir.path().join("cwd");
    std::fs::create_dir_all(&workspace).unwrap();

    std::env::set_var("KEPIK_CONTEXT_SPINE", "sometimes");
    let error = match build_spine_from_env(&home, &workspace, "s-flag") {
        Ok(_) => panic!("invalid flag must be a construction error"),
        Err(error) => error,
    };
    let EngineError::ContextSpine { message } = &error else {
        panic!("expected ContextSpine construction error, got {error:?}");
    };
    assert!(
        message.contains(ContextSpineConfig::INVALID_TEXT),
        "{message}"
    );
    std::env::remove_var("KEPIK_CONTEXT_SPINE");
}

/// GAP 1 (fail-open): `std::env::var(..).ok()` turns a non-Unicode value into
/// `None`, which `parse(None)` treats as UNSET => ON. A malformed flag would
/// then silently enable the spine. A present non-Unicode value must be an
/// INVALID construction error, exactly like an unknown string.
#[cfg(unix)]
#[test]
fn non_unicode_spine_value_is_refused_not_treated_as_unset() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    struct Restore(Option<OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => std::env::set_var("KEPIK_CONTEXT_SPINE", value),
                None => std::env::remove_var("KEPIK_CONTEXT_SPINE"),
            }
        }
    }

    let _lock = env_lock();
    let _restore = Restore(std::env::var_os("KEPIK_CONTEXT_SPINE"));
    std::env::set_var(
        "KEPIK_CONTEXT_SPINE",
        OsString::from_vec(vec![b'o', b'n', 0xFF, 0xFE]),
    );

    let error = ContextSpineConfig::from_env()
        .expect_err("a non-Unicode value must not be treated as unset (which means ON)");
    assert_eq!(error, ContextSpineConfig::INVALID_TEXT);
}

// ---------------------------------------------------------------------------
// RED 2 — ON: assembly projects IR roles
// ---------------------------------------------------------------------------

/// Exercise the provider projection after a cold reopen, including the default
/// output reservation. This deliberately does not call the resolver in isolation.
fn project_conversation(rows: &[Value]) -> context_pipeline::PreparedContext {
    project_conversation_with_window(rows, 24_576)
}

fn project_conversation_with_window(
    rows: &[Value],
    window: u64,
) -> context_pipeline::PreparedContext {
    let dir = TempDir::new().unwrap();
    let spine = spine_for(dir.path(), "conversation-pressure");
    spine.set_window_override(window);
    spine
        .assemble(
            ContextJournalSnapshot::without_episodes(rows.to_vec(), "events.jsonl"),
            "t2",
            &[],
            "",
            None,
            None,
            crate::engine::context_pipeline::RouteIdentity {
                model: "fixture",
                protocol: None,
                route: None,
            },
        )
        .unwrap()
}

#[test]
fn one_native_photo_survives_a_small_window_without_a_base64_text_charge() {
    let image = "aBcd".repeat(20_000);
    let rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":1,"kind":"user","turn_id":"t2","text":"Describe the photo.",
            "media":[{"media_type":"image/png","data":image}]}),
    ];
    let p = project_conversation(&rows);
    let s = &p.stats.pressure;
    assert!(s.fits && s.final_tokens >= 8192 && s.final_tokens < s.available);
    assert!(!s.rungs.iter().any(|r| r == "drop-media"));
    let parts: Vec<_> = p
        .projection
        .messages
        .iter()
        .flat_map(|m| m.media.iter().flatten())
        .collect();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].data.len(), image.len());
    assert!(parts[0].data == image);
}

#[test]
fn historical_photo_pressure_keeps_the_current_user_photo() {
    let rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t1"}),
        json!({"n":1,"kind":"user","text":"First photo.","turn_id":"t1",
            "media":[{"media_type":"image/jpeg","data":"AQID".repeat(20_000)}]}),
        json!({"n":2,"kind":"assistant","text":"A small envelope."}),
        json!({"n":3,"kind":"turn_end","turn_id":"t1","reason":"done"}),
        json!({"n":4,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":5,"kind":"user","text":"What is in this one?","turn_id":"t2",
            "media":[{"media_type":"image/png","data":"QkJC".repeat(20_000)}]}),
    ];
    let p = project_conversation(&rows);
    assert!(p.stats.pressure.fits);
    let parts: Vec<_> = p
        .projection
        .messages
        .iter()
        .flat_map(|m| m.media.iter().flatten())
        .collect();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].media_type, "image/png");
    assert_eq!(p.stats.pressure.omitted_input_media_n, None);
    assert!(parts[0].data == "QkJC".repeat(20_000));
    let current = p
        .projection
        .messages
        .iter()
        .find(|m| m.content == "What is in this one?")
        .unwrap();
    assert!(current.media.is_some());
    assert!(p
        .projection
        .messages
        .iter()
        .any(|m| m.content.contains("media payload dropped")));

    // With room for two images, stop at the first fitting projection.
    // The second historical image must remain available for comparison.
    let mut more = rows;
    more.splice(
        4..4,
        [
            json!({"kind":"turn_start","turn_id":"between"}),
            json!({"kind":"user","text":"Second photo.","turn_id":"between",
            "media":[{"media_type":"image/webp","data":"QUJD".repeat(20_000)}]}),
            json!({"kind":"assistant","text":"A small box."}),
            json!({"kind":"turn_end","turn_id":"between","reason":"done"}),
        ],
    );
    for (n, row) in more.iter_mut().enumerate() {
        row["n"] = json!(n);
    }
    let p = project_conversation_with_window(&more, 32_768);
    assert!(p.stats.pressure.fits);
    assert_eq!(p.stats.pressure.omitted_input_media_n, None);
    let formats = p
        .projection
        .messages
        .iter()
        .flat_map(|m| m.media.iter().flatten())
        .map(|part| part.media_type.as_str())
        .collect::<Vec<_>>();
    assert_eq!(formats, ["image/webp", "image/png"]);
}

#[test]
fn mixed_media_pressure_never_reports_image_positions() {
    let rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":1,"kind":"user","text":"Compare these.","turn_id":"t2",
            "media":[{"media_type":"video/mp4","data":"AQID"},
                     {"media_type":"application/pdf","data":"QkJC"},
                     {"media_type":"image/webp","data":"QUJD"}]}),
    ];
    let p = project_conversation(&rows);
    assert!(p.stats.pressure.fits);
    assert_eq!(p.stats.pressure.omitted_input_media_n, Some(1));
    assert_eq!(p.stats.pressure.input_image_omission, None);
    let current = p
        .projection
        .messages
        .iter()
        .find(|m| m.media.is_some())
        .unwrap();
    assert!(current.content.contains("first 2 of 3 attachments"));
    assert!(!current.content.contains("images"));
    assert_eq!(current.media.as_ref().unwrap()[0].data, "QUJD");
    assert_eq!(rows[1]["media"].as_array().unwrap().len(), 3);
}

#[test]
fn too_many_images_report_only_the_affected_input_and_retain_the_last_one() {
    let mut rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":1,"kind":"user","text":"Compare these.","turn_id":"t2",
            "media":[{"media_type":"image/jpeg","data":"AQID"},
                     {"media_type":"image/png","data":"QkJC"},
                     {"media_type":"image/webp","data":"QUJD"}]}),
    ];
    let p = project_conversation(&rows);
    let s = &p.stats.pressure;
    assert!(s.fits && s.final_tokens >= 8192);
    assert_eq!(s.omitted_input_media_n, Some(1));
    assert_eq!(
        s.input_image_omission,
        kepik_types::InputImageOmission::new(2, 3)
    );
    let current = p
        .projection
        .messages
        .iter()
        .find(|m| m.media.is_some())
        .unwrap();
    let remaining = current.media.as_ref().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].data, "QUJD");
    assert!(current.content.contains("first 2 of 3 images"));
    let mut mixed = rows.clone();
    mixed[1]["attachments"] = json!([{"is_image":false,"media_type":"text/plain"}]);
    let stats = project_conversation(&mixed).stats.pressure;
    assert_eq!(stats.omitted_input_media_n, Some(1));
    assert_eq!(stats.input_image_omission, None);
    let mut follow_up = rows.clone();
    follow_up.push(json!({"n":2,"kind":"provider_request","turn_id":"t2"}));
    assert_eq!(
        project_conversation(&follow_up)
            .stats
            .pressure
            .omitted_input_media_n,
        None
    );
    follow_up[2] = json!({"n":2,"kind":"turn_start","turn_id":"again","continued_from_turn":"t2"});
    assert_eq!(
        project_conversation(&follow_up)
            .stats
            .pressure
            .omitted_input_media_n,
        None
    );
    rows.push(json!({"n":2,"kind":"assistant","text":"Only the final image arrived."}));
    rows.push(json!({"n":3,"kind":"turn_start","turn_id":"t3"}));
    rows.push(json!({"n":4,"kind":"user","text":"Tell me a story instead."}));
    let later = project_conversation(&rows);
    assert_eq!(later.stats.pressure.omitted_input_media_n, None);
    assert_eq!(rows[1]["media"].as_array().unwrap().len(), 3);
}

#[test]
fn text_steering_before_dispatch_keeps_the_current_image_and_its_original_row() {
    let rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":1,"kind":"user","text":"Compare these.","turn_id":"t2",
               "media":[{"media_type":"image/png","data":"AQID"},
                        {"media_type":"image/png","data":"QUJD"}]}),
        json!({"n":2,"kind":"user","text":"Read the signs.","turn_id":"t2","steer":true}),
        json!({"n":3,"kind":"steer","op":"inject","turn_id":"t2"}),
        json!({"n":4,"kind":"user","text":"Focus on the last one.","turn_id":"t2","steer":true}),
    ];
    let p = project_conversation(&rows);
    assert!(p.stats.pressure.fits);
    assert_eq!(p.stats.pressure.omitted_input_media_n, Some(1));
    let images: Vec<_> = p
        .projection
        .messages
        .iter()
        .flat_map(|m| m.media.iter().flatten())
        .map(|part| part.data.as_str())
        .collect();
    assert_eq!(images, ["QUJD"]);
    assert!(p
        .projection
        .messages
        .iter()
        .any(|m| m.content.contains("first 1 of 2 images")));

    // A real new message, a foreign correction and a later request must
    // never attach this warning to an old submission.
    for boundary in [
        json!({"n":3,"kind":"user","text":"Another topic.","turn_id":"t2"}),
        json!({"n":3,"kind":"user","text":"Another turn.","turn_id":"other","steer":true}),
        json!({"n":3,"kind":"provider_request","turn_id":"t2"}),
        json!({"n":3,"kind":"turn_start","turn_id":"t2"}),
    ] {
        let mut unrelated = rows.clone();
        unrelated[3] = boundary;
        let later = project_conversation(&unrelated);
        assert_eq!(later.stats.pressure.omitted_input_media_n, None);
    }
}

#[test]
fn steered_photos_survive_tool_followups_and_linked_play_without_repeating_the_notice() {
    for linked in [false, true] {
        let root = if linked { "t0" } else { "t2" };
        let mut rows = vec![
            json!({"n":0,"kind":"turn_start","turn_id":root}),
            json!({"n":1,"kind":"user","text":"Compare these.","turn_id":root,
                   "media":[{"media_type":"image/png","data":"AQID"},
                            {"media_type":"image/png","data":"QUJD"}]}),
            json!({"n":2,"kind":"provider_request","turn_id":root}),
        ];
        if linked {
            rows.extend([
                json!({"n":3,"kind":"turn_end","turn_id":"t0","reason":"error"}),
                json!({"n":4,"kind":"turn_start","turn_id":"t1","continued_from_turn":"t0"}),
                json!({"n":5,"kind":"turn_end","turn_id":"t1","reason":"cancelled"}),
                json!({"n":6,"kind":"turn_start","turn_id":"t2","continued_from_turn":"t1"}),
            ]);
        }
        let n = rows.len();
        rows.push(
            json!({"n":n,"kind":"user","text":"Only the last sign.","turn_id":"t2","steer":true}),
        );
        for step in 0..2 {
            let p = project_conversation(&rows);
            assert!(p.stats.pressure.fits);
            assert_eq!(p.stats.pressure.omitted_input_media_n, None);
            let messages = &p.projection.messages;
            let images = messages
                .iter()
                .flat_map(|m| m.media.iter().flatten())
                .map(|part| part.data.as_str())
                .collect::<Vec<_>>();
            assert_eq!(images, ["QUJD"], "linked={linked}, step={step}");
            assert!(messages
                .iter()
                .any(|m| m.content.contains("Only the last sign.")));
            if step == 1 {
                assert!(messages
                    .iter()
                    .any(|m| m.role == "tool" && m.content.contains("Paris")));
                break;
            }
            rows.extend([
                json!({"n":n+1,"kind":"provider_request","turn_id":"t2"}),
                json!({"n":n+2,"kind":"assistant","text":"","turn_id":"t2",
                       "tool_calls":[{"id":"check","name":"read","arguments":{"path":"sign.txt"}}]}),
                json!({"n":n+3,"kind":"tool_result","turn_id":"t2","call_id":"check","tool":"read",
                       "executed":true,"status":"succeeded","text":"Paris"}),
            ]);
        }
        // A text-only replacement or a broken link cannot grant the
        // same priority to a historical image.
        if linked {
            rows[6]["continued_from_turn"] = json!("t0");
        } else {
            rows[n]["steer"] = json!(false);
        }
        let stale = project_conversation(&rows);
        assert!(stale.projection.messages.iter().all(|m| m.media.is_none()));
        assert_eq!(stale.stats.pressure.omitted_input_media_n, None);
    }
}

#[test]
fn full_request_takes_priority_over_a_duplicate_under_pressure() {
    let request = format!(
        "{}KEEP-COBALT-731{}",
        "a ".repeat(9_500),
        " b".repeat(9_500)
    );
    let prepared = project_conversation(&[
        json!({"n":0,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":1,"kind":"user","text":request,"turn_id":"t2"}),
    ]);
    let s = &prepared.stats.pressure;
    assert!(s.fits && s.final_tokens <= s.available);
    assert!(
        prepared
            .projection
            .messages
            .iter()
            .any(|m| m.role == "user" && m.content == request),
        "lost the original: estimated {}, budget {}, sent {}, rungs {:?}",
        s.before_tokens,
        s.available,
        s.final_tokens,
        s.rungs
    );
}

#[test]
fn fresh_user_followup_is_not_echoed_together_with_old_requests() {
    let first = "Could you write a thank-you note to my neighbour?";
    let reply = "One sentence for Jade, no quotation marks.";
    let mut rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t1"}),
        json!({"n":1,"kind":"user","turn_id":"t1","text":first}),
        json!({"n":2,"kind":"assistant","turn_id":"t1","text":"Here is a first draft."}),
        json!({"n":3,"kind":"turn_end","turn_id":"t1","reason":"done"}),
        json!({"n":4,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":5,"kind":"user","turn_id":"t2","text":reply}),
    ];
    let padded = format!("  {reply}\r\n");
    for text in [reply, first, padded.as_str()] {
        rows[5]["text"] = json!(text);
        let prepared = project_conversation(&rows);
        let users = prepared
            .projection
            .messages
            .iter()
            .filter(|m| m.role == "user")
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            users.iter().filter(|s| s.contains(first)).count(),
            if text == first { 2 } else { 1 }
        );
        assert_eq!(
            users.iter().filter(|s| s.contains(reply)).count(),
            usize::from(text.trim() == reply)
        );
        assert!(users.contains(&text));
        assert!(users
            .iter()
            .all(|s| !s.contains("Earlier user messages for context")));
    }
    rows[5]["text"] = json!(reply);
    rows.push(
        json!({"n":6,"kind":"user","turn_id":"t2","text":"Keep the formal address.","steer":true}),
    );
    let correction = project_conversation(&rows);
    let last = correction.projection.messages.last().unwrap();
    assert_eq!(last.role, "user");
    assert!(last.content.contains(reply) && last.content.contains("Keep the formal address."));
}

#[test]
fn attachment_only_turn_does_not_repeat_an_answered_instruction() {
    let mut rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t0"}),
        json!({"n":1,"kind":"user","text":"Draft a handbook."}),
        json!({"n":2,"kind":"assistant","text":"Ready."}),
        json!({"n":3,"kind":"turn_start","turn_id":"t1"}),
        json!({"n":4,"kind":"user","text":"Rename it MARIGOLD-74."}),
        json!({"n":5,"kind":"assistant","text":"Renamed."}),
        json!({"n":6,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":7,"kind":"user","turn_id":"t2","text":"","attachments":[{"name":"notes.txt"}],
           "provider_text":"\n\n[Attached file: notes.txt (5 B)]\n[File excerpt]\nhello\n[/File excerpt]"}),
    ];
    let p = project_conversation(&rows);
    assert!(p
        .projection
        .messages
        .iter()
        .any(|m| m.role == "user" && m.content.contains("hello")));
    assert!(!p
        .projection
        .messages
        .iter()
        .any(|m| m.content.starts_with("<active-instruction>")));
    rows[7] = json!({"n":7,"kind":"user","turn_id":"t2","text":"  ","media":[{"media_type":"image/png","data":"eA=="}],
        "provider_text":"Please inspect the attached file(s)."});
    assert!(crate::memory::context_assembly::resolved_active_user_texts(&rows, None).is_empty());
}

#[test]
fn an_expanded_user_row_does_not_repeat_after_an_answer() {
    let mut rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t1"}),
        json!({"n":1,"kind":"user","text":"Prepare the index."}),
        json!({"n":2,"kind":"assistant","text":"Ready."}),
        json!({"n":3,"kind":"turn_start","turn_id":"t2"}),
        json!({"n":4,"kind":"user","text":"Summarize this document.","turn_id":"t2",
            "attachments":[{"name":"notes.txt"}],
            "provider_text":"Summarize this document.\n\n[Attached file: notes.txt (4 B)]\n[File excerpt]\nDATA\n[/File excerpt]"}),
        json!({"n":5,"kind":"assistant","text":"","tool_calls":[{"id":"check","name":"read","arguments":{"path":"notes.txt"}}]}),
        json!({"n":6,"kind":"tool_result","call_id":"check","tool":"read","executed":true,"status":"succeeded","text":"ok"}),
    ];
    let p = project_conversation(&rows);
    assert!(p
        .projection
        .messages
        .iter()
        .any(|m| m.role == "user" && m.content.contains("DATA")));
    assert!(!p
        .projection
        .messages
        .iter()
        .any(|m| m.content.starts_with("<active-instruction>")));
    // An expansion lacking the original instruction must not stand in for it.
    rows[4]["provider_text"] = json!("only the DATA");
    let p = project_conversation(&rows);
    assert!(p.projection.messages.iter().any(|m| m.role == "user"
        && m.content.starts_with("<active-instruction>")
        && m.content.contains("Summarize this document.")
        && !m.content.contains("DATA")));
}

#[test]
fn a_short_choice_is_never_replaced_by_the_request_to_offer_options() {
    for reply in ["C", "oui", "Yes!", "ok"] {
        let mut rows = vec![
            json!({"n":0,"kind":"turn_start","turn_id":"t0"}),
            json!({"n":1,"kind":"user","text":"Hi!"}),
            json!({"n":2,"kind":"assistant","text":"Hi!"}),
            json!({"n":3,"kind":"turn_start","turn_id":"t1"}),
            json!({"n":4,"kind":"user","text":"Offer three titles, then wait for my choice."}),
            json!({"n":5,"kind":"assistant","text":"A Sun, B Rain, C Moon. Do you prefer C?"}),
            json!({"n":6,"kind":"turn_end","turn_id":"t1","reason":"done"}),
            json!({"n":7,"kind":"turn_start","turn_id":"t2"}),
            json!({"n":8,"kind":"user","turn_id":"t2","text":reply}),
        ];
        for resumed in [false, true] {
            if resumed {
                rows.push(json!({"n":9,"kind":"turn_end","turn_id":"t2","reason":"error"}));
                rows.push(
                    json!({"n":10,"kind":"turn_start","turn_id":"t3","continued_from_turn":"t2"}),
                );
            }
            let p = project_conversation(&rows);
            let final_user = p
                .projection
                .messages
                .iter()
                .rfind(|m| {
                    m.role == "user"
                        && (m.content.starts_with("<active-instruction>") || m.content == reply)
                })
                .unwrap();
            assert!(
                final_user.content == reply
                    || final_user
                        .content
                        .ends_with(&format!("\n{reply}\n</active-instruction>")),
                "stale request on {reply:?} (resumed={resumed}): {}",
                final_user.content
            );
        }
    }
}

#[test]
fn play_steer_preserves_the_mission_in_the_provider_request_after_pressure() {
    let task = format!(
        "Prepare the inventory. {}Use label COBALT-731. {}",
        "line ".repeat(480),
        "detail ".repeat(7_800)
    );
    let mut rows = vec![
        json!({"n":0,"kind":"turn_start","turn_id":"t0"}),
        json!({"n":1,"kind":"user","text":"Draft a handbook."}),
        json!({"n":2,"kind":"assistant","text":"Ready."}),
        json!({"n":3,"kind":"turn_end","turn_id":"t0","reason":"done"}),
        json!({"n":4,"kind":"turn_start","turn_id":"t1"}),
        json!({"n":5,"kind":"user","turn_id":"t1","text":task}),
        json!({"n":6,"kind":"assistant","text":"Working."}),
        json!({"n":7,"kind":"turn_end","turn_id":"t1","reason":"cancelled"}),
        json!({"n":8,"kind":"turn_start","turn_id":"t2","continued_from_turn":"t1"}),
        json!({"n":9,"kind":"user","turn_id":"t2","steer":true,"text":"Also add a compact table."}),
    ];
    for with_tool in [false, true] {
        if with_tool {
            rows.push(json!({"n":10,"kind":"assistant","text":"",
                "tool_calls":[{"id":"check","name":"read","arguments":{"path":"inventory.md"}}]}));
            rows.push(
                json!({"n":11,"kind":"tool_result","call_id":"check","tool":"read",
                "text":"12 boxes","status":"succeeded","executed":true}),
            );
        }
        let prepared = project_conversation(&rows);
        let stats = &prepared.stats.pressure;
        assert!(stats.fits && stats.before_tokens > stats.available);
        let messages = &prepared.projection.messages;
        assert!(
            messages.iter().any(|m| m.role == "user"
                && m.content.contains("Use label COBALT-731.")
                && m.content.contains("Also add a compact table.")),
            "the linked mission must survive a fresh projection, tool={with_tool}"
        );
    }
}

#[test]
fn display_only_fields_do_not_displace_projected_context() {
    let dir = TempDir::new().unwrap();
    let spine = spine_for(dir.path(), "display-budget");
    let project = |note: &str, tools: &[Value]| {
        let rows = vec![
            json!({"kind":"user","n":0,"text":"retain this instruction"}),
            json!({"kind":"assistant","n":1,"text":"public observation",
                   "thinking":note,"thinking_signature":note}),
            json!({"kind":"user","n":2,"text":"continue the work"}),
        ];
        spine
            .assemble(
                ContextJournalSnapshot::without_episodes(rows, "/tmp/journal/events.jsonl"),
                "turn-display",
                tools,
                "",
                None,
                None,
                crate::engine::context_pipeline::RouteIdentity {
                    model: "",
                    protocol: None,
                    route: None,
                },
            )
            .unwrap()
    };
    let normal = project("", &[]);
    let with_catalog = project(
        "",
        &[json!({"name":"fixture","description":"schema".repeat(400)})],
    );
    assert!(with_catalog.stats.pressure.before_tokens > normal.stats.pressure.before_tokens);
    assert_eq!(normal.projection.messages, with_catalog.projection.messages);
    let with_display = project(&"display".repeat(25_000), &[]);
    assert_eq!(
        with_display.stats.pressure.before_tokens,
        normal.stats.pressure.before_tokens
    );
    let loaded = with_display.projection;
    assert_eq!(normal.projection.messages, loaded.messages);
    assert!(loaded
        .messages
        .iter()
        .any(|m| m.content == "public observation"));
    assert!(loaded
        .messages
        .iter()
        .all(|m| m.reasoning.is_none() && m.reasoning_signature.is_none()));
}

#[test]
fn journal_only_assistants_never_become_context_breakpoints() {
    let dir = TempDir::new().unwrap();
    let assemble = |events: Vec<Value>| {
        spine_for(dir.path(), "journal-only")
            .assemble(
                ContextJournalSnapshot::without_episodes(events, "/tmp/journal/events.jsonl"),
                "resume",
                &[],
                "",
                None,
                None,
                crate::engine::context_pipeline::RouteIdentity {
                    model: "fixture",
                    protocol: None,
                    route: None,
                },
            )
            .unwrap()
    };
    for batches in [0, 1, 19, 29] {
        let mut rows = vec![json!({"n":0,"kind":"user","text":"Inspect the folder."})];
        for i in 0..batches {
            let id = format!("request-{i}");
            rows.push(json!({"n":rows.len(),"kind":"assistant","text":"",
                "tool_calls":[{"id":id,"name":"read","arguments":{"path":format!("{i}.txt")}}]}));
            rows.push(json!({"n":rows.len(),"kind":"tool_result","call_id":id,
                "tool":"read","text":"","status":"succeeded","executed":true}));
        }
        let baseline = assemble(rows.clone());
        for facts in [
            json!({"thinking":"private","thinking_signature":"sig","interrupted":true}),
            json!({"usage":{"total_tokens":17},"interrupted":false}),
            json!({"finish_metadata":{"reason":"error"}}),
            json!({"provider_artifacts":[{"status":"not_retained"}]}),
        ] {
            let mut rows = rows.clone();
            let mut facts = facts;
            facts["kind"] = json!("assistant");
            facts["text"] = json!("");
            facts["partial"] = json!(true);
            facts["n"] = json!(rows.len());
            rows.push(facts);
            let resumed = assemble(rows);
            assert_eq!(baseline.projection.messages, resumed.projection.messages);
            assert_eq!(
                baseline.projection.cache_breakpoints,
                resumed.projection.cache_breakpoints
            );
            assert_eq!(
                baseline.stats.pressure.before_tokens,
                resumed.stats.pressure.before_tokens
            );
            assert_eq!(
                baseline.stats.breakpoints.volatile_tail_start,
                resumed.stats.breakpoints.volatile_tail_start
            );
            if batches > 0 {
                let seat = *resumed.projection.cache_breakpoints.last().unwrap();
                let last = &resumed.projection.messages[seat];
                assert_eq!(last.role, "tool");
                assert_eq!(last.tool_call_id, Some(format!("request-{}", batches - 1)));
                assert!(last.content.is_empty());
            }
        }
    }
}

#[test]
fn red2_assemble_projects_invariants() {
    let dir = TempDir::new().unwrap();
    let _home = dir.path().join("home");
    let workspace = dir.path().join("cwd");
    std::fs::create_dir_all(&workspace).unwrap();

    let spine = spine_for(&workspace, "s-red2");
    // The assembler's own journal shapes: an objective, a task upsert and a
    // user turn — the same bytes the query_events fixture uses.
    let events = vec![
        json!({"kind": "objective", "n": 0, "text": "keep the anchor stable"}),
        json!({"kind": "task", "n": 1, "op": "upsert", "items": [{"id": "t0", "text": "ship the release", "status": "pending"}]}),
        json!({"kind": "user", "n": 2, "text": "inspect the release"}),
    ];
    let prepared = spine
        .assemble(
            ContextJournalSnapshot::without_episodes(events, "/tmp/journal/events.jsonl"),
            "turn-red2",
            &[],
            "",
            None,
            None,
            crate::engine::context_pipeline::RouteIdentity {
                model: "",
                protocol: None,
                route: None,
            },
        )
        .unwrap();
    assert!(!prepared.projection.messages.is_empty());
    for message in &prepared.projection.messages {
        // The closed IR role set: tools-text and the volatile tail blocks are
        // legitimately `system`; dialogue is user/assistant/tool.
        assert!(
            matches!(
                message.role.as_str(),
                "system" | "user" | "assistant" | "tool"
            ),
            "non-IR role {}",
            message.role
        );
    }
    assert_eq!(spine.assemble_calls(), 1, "one assembly pass");
}

// ---------------------------------------------------------------------------
// RED 3 — fault: ONE context_spine row, no fallback, no retry, no request
// ---------------------------------------------------------------------------

#[tokio::test]
async fn on_assembly_hard_error_fails_turn_without_provider_request_and_without_fallback() {
    let provider =
        ScriptedProvider::start(vec![Response::sse(clean_answer("SHOULD NEVER BE SENT"))]).await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let journal = Journal::new(home.path(), "spine-fault").unwrap();
    let spine = spine_for(workspace.path(), "spine-fault");
    spine.arm_test_failure(true);
    let mut engine = Engine::with_parts_spine(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(RejectingToolHost),
        "test-model",
        Some(spine),
    );
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        engine.chat_events("inspect", |_| {}),
    )
    .await
    .expect("deadline");
    let error_text = result
        .expect_err("spine fault must fail the turn")
        .to_string();
    assert!(
        error_text.contains("context-spine assembly failed"),
        "terminal text: {error_text}"
    );

    let rows = Journal::open_existing(home.path(), "spine-fault")
        .unwrap()
        .read_all()
        .unwrap();
    let spine_rows: Vec<&JournalEvent> = rows
        .iter()
        .filter(|event| event.get("stage").and_then(Value::as_str) == Some("context_spine"))
        .collect();
    assert_eq!(spine_rows.len(), 1, "expected ONE context_spine row");

    let kinds: Vec<&str> = rows.iter().filter_map(|event| event.kind()).collect();
    assert!(
        !kinds.contains(&"provider_request"),
        "no provider request may exist: {kinds:?}"
    );
    assert!(!kinds.contains(&"retry"), "no retry may exist: {kinds:?}");
    // The provider fixture never accepted a connection; its task is aborted on
    // drop (a `finish()` here would wait for the deadline).
    drop(provider);
}

// ---------------------------------------------------------------------------
// RED 4 — OFF: legacy bytes preserved
// ---------------------------------------------------------------------------

#[tokio::test]
async fn off_wire_goldens_are_byte_identical_across_routes_and_scenarios() {
    for scenario in ["plain", "tool"] {
        let body = match scenario {
            "plain" => clean_answer("legacy answer"),
            _ => clean_answer("legacy tool answer"),
        };
        let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
        let mut harness = Harness::new(&provider);
        let (result, _events) = harness.run().await;
        assert!(result.is_ok(), "{scenario}: {result:?}");
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 1, "{scenario}");
        assert!(
            requests[0].get("projected").is_none(),
            "{scenario} wire must not carry the projected envelope: {:?}",
            requests[0]
        );
    }
}

#[tokio::test]
async fn off_journal_kind_sequence_identical() {
    let provider = ScriptedProvider::start(vec![Response::sse(clean_answer("clean"))]).await;
    let mut harness = Harness::new(&provider);
    let (result, _events) = harness.run().await;
    assert!(result.is_ok());
    let kinds: Vec<String> = harness
        .events()
        .iter()
        .map(|event| event.kind().unwrap_or("").to_owned())
        .collect();
    let expected = [
        "turn_start",
        "user",
        "provider_request",
        "provider_done",
        "assistant",
        "turn_end",
    ];
    assert_eq!(kinds, expected, "OFF journal sequence drifted: {kinds:?}");
    assert!(harness.events()[2].get("context_budget").is_none());
}

// ---------------------------------------------------------------------------
// RED 5 — one assembly pass per ITERATION (not per retry)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn on_seam_assembles_once_per_iteration_not_per_retry() {
    // First response is garbage (transport-class failure the engine retries),
    // the second is a clean answer. The spine must have assembled ONCE.
    let provider = ScriptedProvider::start(vec![
        Response::sse("data: {\"error\":{\"message\":\"upstream failed\"}}\n\n".to_owned()),
        Response::sse(clean_answer("recovered")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let journal = Journal::new(home.path(), "spine-retry").unwrap();
    let spine = spine_for(workspace.path(), "spine-retry");
    spine.set_window_override(1_000_000);
    let mut engine = Engine::with_parts_spine(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(RejectingToolHost),
        "test-model",
        Some(spine.clone()),
    )
    .with_context_window(None);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        engine.chat_events("inspect", |_| {}),
    )
    .await
    .expect("deadline");
    assert!(result.is_ok(), "retry must recover: {result:?}");
    assert_eq!(spine.assemble_calls(), 1, "one assembly per iteration");
    assert_eq!(provider.finish().await.len(), 2, "two provider attempts");
    let rows = Journal::open_existing(home.path(), "spine-retry")
        .unwrap()
        .read_all()
        .unwrap();
    let budgets: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("provider_request"))
        .map(|row| row.get("context_budget").unwrap())
        .collect();
    assert_eq!(budgets.len(), 2);
    assert_eq!(budgets[0], budgets[1]);
    assert_eq!(budgets[0]["window_source"], "fallback");
    assert_eq!(budgets[0]["window"], 32_768);
}

#[tokio::test]
async fn omitted_input_media_is_correlated_once_across_provider_retries() {
    assert_media_retry(false).await;
}

#[tokio::test]
async fn omitted_input_media_survives_steering_before_the_first_request() {
    assert_media_retry(true).await;
}

async fn assert_media_retry(steered: bool) {
    let provider = ScriptedProvider::start(vec![
        Response::sse("data: {\"error\":{\"message\":\"upstream failed\"}}\n\n".to_owned()),
        Response::sse(clean_answer("recovered")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let sid = "media-retry";
    let mut engine = Engine::with_parts_spine(
        Journal::new(home.path(), sid).unwrap(),
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(RejectingToolHost),
        "test-model",
        Some(spine_for(workspace.path(), sid)),
    )
    .with_context_window(Some(32_768));
    if steered {
        engine
            .steering_queue()
            .enqueue(crate::steering::SteeringItem {
                qid: "q-photo".into(),
                cqid: "cq-photo".into(),
                text: "Focus on the last image.".into(),
                has_media: false,
                queued_ts: 1,
                queued_by: "test".into(),
                origin_client: None,
                origin_session: Some(sid.into()),
            })
            .unwrap();
    }
    let images = ["AQID", "QkJC", "QUJD", "QUFB"]
        .map(|data| crate::provider::MediaPart {
            media_type: "image/png".into(),
            data: data.into(),
        })
        .to_vec();
    let mut live = Vec::new();
    engine
        .chat_events_cancellable_with_attachments(
            "Compare these.",
            "Compare these.",
            images,
            vec![],
            &TurnCancellation::default(),
            |event| {
                if let EngineEvent::ProviderContext {
                    stage,
                    omitted_input_media_n,
                    input_image_omission,
                    ..
                } = event
                {
                    live.push((stage.as_str(), omitted_input_media_n, input_image_omission));
                }
            },
        )
        .await
        .unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    let retained = requests[0]
        .to_string()
        .matches("data:image/png;base64,")
        .count();
    let counts = kepik_types::InputImageOmission::new(4 - retained as u64, 4).unwrap();
    for request in requests {
        let sent = request
            .to_string()
            .matches("data:image/png;base64,")
            .count();
        assert_eq!(sent, retained);
        assert!(sent < 4, "all images were dispatched");
        if steered {
            let body = request.to_string();
            assert!(body.contains("Focus on the last image."));
            assert!(body.contains("data:image/png;base64,QUFB"));
        }
    }
    let rows = Journal::open_existing(home.path(), sid)
        .unwrap()
        .read_all()
        .unwrap();
    let user = rows.iter().find(|row| row.kind() == Some("user")).unwrap();
    assert_eq!(user.get("media").unwrap().as_array().unwrap().len(), 4);
    let n = user.n().unwrap();
    if steered {
        let users: Vec<_> = rows
            .iter()
            .take_while(|row| row.kind() != Some("provider_request"))
            .filter(|row| row.kind() == Some("user"))
            .collect();
        assert_eq!(users.len(), 2);
        assert_eq!(users[1].get("steer"), Some(&json!(true)));
        assert_eq!(users[1].get("turn_id"), user.get("turn_id"));
    }
    assert_eq!(
        live,
        [
            ("provider_request", Some(n), Some(counts)),
            ("provider_request", None, None),
            ("provider_done", None, None),
        ]
    );
    let marked: Vec<_> = rows
        .iter()
        .filter_map(|row| Some((row.kind()?, row.get("omitted_input_media_n")?)))
        .collect();
    assert_eq!(marked, [("provider_request", &json!(n))]);
    let first = rows
        .iter()
        .find(|row| row.kind() == Some("provider_request"))
        .unwrap();
    assert_eq!(first.get("omitted_input_media_n"), user.get("n"));
    assert_eq!(first.get("input_image_omission"), Some(&json!(counts)));
    assert_eq!(
        rows.iter()
            .filter(|row| row.get("input_image_omission").is_some())
            .count(),
        1
    );
}

// ---------------------------------------------------------------------------
// RED 6 — Send+Sync
// ---------------------------------------------------------------------------

#[test]
fn on_rejecting_tool_host_receipts_identical() {
    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}
    assert_send::<context_pipeline::SharedContextPipeline>();
    assert_sync::<context_pipeline::SharedContextPipeline>();
    assert_send::<context_pipeline::PreparedContext>();
    assert_send::<context_pipeline::AssemblyError>();
}

// ---------------------------------------------------------------------------
// ON path: staged bump, activation flag, staging refusal, namespace absent
// ---------------------------------------------------------------------------

#[test]
fn on_staged_bump_once_per_turn_and_source_byte_identical() {
    let root = TempDir::new().unwrap();
    let staged = staged_open(&root);
    let mut write = context_pipeline::r2_write_closure(&staged, "sid-bump", now_fixed());
    assert!(matches!(
        write(&r2_candidate("b1", "recipe bump-one")),
        PromotionOutcome::Written
    ));
    let source = staged
        .database_path()
        .parent()
        .unwrap()
        .join("source.sqlite3");
    let before = std::fs::read(&source).unwrap();
    // A second write to a NEW key mutates the WORKING copy only.
    assert!(matches!(
        write(&r2_candidate("b2", "recipe bump-two")),
        PromotionOutcome::Written
    ));
    assert_eq!(
        std::fs::read(&source).unwrap(),
        before,
        "the staged source backup must stay byte-identical"
    );
    assert_ne!(staged.database_path(), source);
}

#[test]
fn on_activation_performed_false() {
    let root = TempDir::new().unwrap();
    let staged = staged_open(&root);
    let report = staged
        .remember(
            &crate::memory::project_writer::RememberNote {
                text: "recipe after-closure".into(),
                topic: "deploy".into(),
                sid: "sid-act".into(),
                key: "a2".into(),
                source: "receipt".into(),
                kind: "recipe".into(),
            },
            now_fixed(),
        )
        .unwrap();
    assert!(
        !report.activation_performed,
        "a staged write must never activate native authority"
    );
}

#[test]
fn on_memory_namespace_absent_renders_anchor_only() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let workspace = dir.path().join("cwd");
    std::fs::create_dir_all(&workspace).unwrap();
    let spine = context_pipeline::ContextPipeline::open(
        context_pipeline::ContextSpineConfig { enabled: true },
        &home,
        &workspace,
        "sid-anchor",
    )
    .unwrap();
    let events = vec![json!({"kind": "user", "n": 0, "text": "warmup question"})];
    let prepared = spine
        .assemble(
            ContextJournalSnapshot::without_episodes(events, "/tmp/journal/events.jsonl"),
            "turn-anchor",
            &[],
            "",
            None,
            None,
            crate::engine::context_pipeline::RouteIdentity {
                model: "",
                protocol: None,
                route: None,
            },
        )
        .unwrap();
    // With no memory namespace the render still carries the model-visible
    // anchor — the spine never fails open on a missing store.
    assert!(!prepared.projection.messages.is_empty());
}

#[test]
fn on_staging_refusal_is_announced_and_recall_still_renders() {
    let root = TempDir::new().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("cwd");
    std::fs::create_dir_all(&workspace).unwrap();
    // A staged directory that does NOT exist: the refusal is announced, never
    // silently swallowed, and the read view still renders.
    let missing = root.path().join("does-not-exist");
    let spine = context_pipeline::ContextPipeline::open_with_staged(
        context_pipeline::ContextSpineConfig { enabled: true },
        &home,
        &workspace,
        "sid-refusal",
        &missing,
    )
    .unwrap();
    let events = vec![json!({"kind": "user", "n": 0, "text": "warmup question"})];
    let prepared = spine
        .assemble(
            ContextJournalSnapshot::without_episodes(events, "/tmp/journal/events.jsonl"),
            "turn-refusal",
            &[],
            "",
            None,
            None,
            crate::engine::context_pipeline::RouteIdentity {
                model: "",
                protocol: None,
                route: None,
            },
        )
        .unwrap();
    assert!(
        prepared
            .stats
            .gaps
            .iter()
            .any(|gap| gap.contains("staged memory unavailable")),
        "refusal must be announced in gaps: {:?}",
        prepared.stats.gaps
    );
    assert!(
        !prepared.projection.messages.is_empty(),
        "recall still renders"
    );
}

// ---------------------------------------------------------------------------
// Brief-named REDs closed at takeover: live sid provenance, staged isolation,
// ASCII qualification refusal surfaced (never folded into a fake success).
// ---------------------------------------------------------------------------

#[test]
fn fold_source_sid_is_nonempty_live_sid() {
    let root = TempDir::new().unwrap();
    let staged = staged_open(&root);
    let events = vec![
        json!({"n": 0, "kind": "user", "text": "always keep the retry budget at 3"}),
        json!({"n": 1, "kind": "assistant", "text": "I will fold this episode"}),
        json!({"n": 2, "kind": "note", "text": "episode folded"}),
    ];
    let report =
        context_pipeline::run_fold_promotions(&events, &staged, "sid-live-fold", 0, 3, now_fixed());
    assert_eq!(report.written, 1, "one fold write: {report:?}");
    let rows = context_pipeline::cluster_rows(&staged);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].source,
        crate::memory::promotion::source_fold("sid-live-fold", 0, 3),
        "the written row must carry the LIVE session id in its fold source"
    );
    assert!(rows[0].source.contains("sid-live-fold"));
    assert!(
        !rows[0].source.contains("session::fold"),
        "empty sid leaked into provenance"
    );
}

#[test]
fn staged_writer_never_touches_live_store_or_kepik_home_python() {
    let root = TempDir::new().unwrap();
    // A Python-shaped home: the spine and the staged drivers receive it, and
    // NOTHING under it may be created or modified (staged-only authority).
    let home = root.path().join("kern-home");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    std::fs::write(home.join("sessions").join("events.jsonl"), b"{\"n\":0}\n").unwrap();
    let workspace = root.path().join("cwd");
    std::fs::create_dir_all(&workspace).unwrap();

    let staged = staged_open(&root);
    let source = staged
        .database_path()
        .parent()
        .unwrap()
        .join("source.sqlite3");
    let source_before = std::fs::read(&source).unwrap();
    let events = vec![
        json!({"n": 0, "kind": "user", "text": "always keep the retry budget at 3"}),
        json!({"n": 1, "kind": "assistant", "text": "I will fold this episode"}),
        json!({"n": 2, "kind": "note", "text": "episode folded"}),
    ];
    let report =
        context_pipeline::run_fold_promotions(&events, &staged, "sid-iso", 0, 3, now_fixed());
    assert_eq!(report.written, 1, "{report:?}");
    let spine = context_pipeline::ContextPipeline::open(
        context_pipeline::ContextSpineConfig { enabled: true },
        &home,
        &workspace,
        "sid-iso",
    )
    .unwrap();
    let prepared = spine
        .assemble(
            ContextJournalSnapshot::without_episodes(events, "/tmp/journal/events.jsonl"),
            "turn-iso",
            &[],
            "",
            None,
            None,
            crate::engine::context_pipeline::RouteIdentity {
                model: "",
                protocol: None,
                route: None,
            },
        )
        .unwrap();
    assert!(!prepared.projection.messages.is_empty());

    // The staged SOURCE backup stays byte-identical; writes went to the
    // working copy only.
    assert_eq!(std::fs::read(&source).unwrap(), source_before);
    // The Python-shaped home gained nothing: no memory namespace, no staged
    // directory, no journal mutation.
    let entries: Vec<String> = std::fs::read_dir(&home)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["sessions".to_owned()],
        "home gained entries: {entries:?}"
    );
    assert_eq!(
        std::fs::read(home.join("sessions").join("events.jsonl")).unwrap(),
        b"{\"n\":0}\n"
    );
}

#[test]
fn unicode_candidate_ascii_qualification_error_is_surfaced_not_folded() {
    let root = TempDir::new().unwrap();
    let staged = staged_open(&root);
    let mut write = context_pipeline::fold_write_closure(&staged, "sid-uni", now_fixed());
    // A statically eligible fold candidate whose TEXT is non-ASCII: the
    // staged writer's ASCII qualification must refuse it, and the closure
    // must surface that refusal as Error — never a fake Written/Duplicate.
    let mut candidate = fold_candidate("uni1", "always keep the deploy window at noon \u{1F680}");
    candidate.text.push('\u{00E9}');
    let outcome = write(&candidate);
    assert!(
        matches!(outcome, PromotionOutcome::Error),
        "qualification refusal must surface as Error, got {outcome:?}"
    );
    assert_eq!(staged_note_count(&staged), 0, "nothing may be written");
    // The refusal is the writer's own qualification error, not a silent skip.
    let error = staged
        .remember(
            &crate::memory::project_writer::RememberNote {
                text: candidate.text.clone(),
                topic: candidate.topic.into(),
                sid: "sid-uni".into(),
                key: candidate.key.clone(),
                source: candidate.source.clone(),
                kind: candidate.kind.into(),
            },
            now_fixed(),
        )
        .expect_err("non-ASCII text must be refused by qualification");
    assert!(
        error.to_string().contains("ASCII"),
        "qualification error text: {error}"
    );
}

// ---------------------------------------------------------------------------
// OFF pin — an explicit resolved OFF decision sends exactly the legacy wire:
// one user message and no journal history.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn off_pin_clean_turn_sends_the_prompt_and_user_message() {
    let provider = ScriptedProvider::start(vec![Response::sse(clean_answer("clean"))]).await;
    let root = TempDir::new().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let journal = Journal::new(&home, "engine-test").unwrap();
    let mut engine = Engine::with_parts_spine(
        journal,
        FsTool::new(&workspace).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(RejectingToolHost),
        "test-model",
        None,
    );

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        engine.chat_events("inspect", |_| {}),
    )
    .await
    .expect("engine turn deadline");
    assert!(result.is_ok());

    // The load-bearing pin is the WIRE, not the journal: a successful ON turn
    // writes no `context_spine` row either (rows exist only for assembly
    // errors), so an empty-row assertion could not fail under ON. The OFF
    // route sends the composed prompt and the current user message; a live ON
    // spine on the same empty journal also sends the work-anchor/work-state
    // envelope, so swapping `None` for a real spine fails here.
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 1);
    let messages = requests[0]["messages"]
        .as_array()
        .expect("request body carries a messages array");
    assert_eq!(
        messages.len(),
        2,
        "explicit OFF must send the composed prompt and the user message, got: {messages:?}"
    );
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], PROJECT_INSTRUCTIONS);
    assert_eq!(messages[1]["role"], "user");
    assert_eq!(messages[1]["content"], "inspect");
}

/// B2 measurement gate: enabling the spine by default must not add provider
/// requests and must keep serialized prompt-byte growth bounded on the
/// pressure fixture. This measures bytes, not tokens, and is a bounded-overhead
/// gate rather than a claim that ON is smaller than the legacy OFF arm.
#[tokio::test]
async fn spine_default_on_bounds_prompt_bytes_and_request_count() {
    use std::fs;

    async fn run(enabled: bool) -> (usize, usize, usize) {
        let root = TempDir::new().unwrap();
        let home = root.path().join("home");
        let workspace = root.path().join("cwd");
        fs::create_dir(&workspace).unwrap();
        let provider = ScriptedProvider::start(vec![Response::sse(clean_answer("ok"))]).await;
        let mut journal = Journal::new(&home, "measure").unwrap();
        seed_episode_history(&mut journal, false);
        let raw_bytes: usize = journal
            .read_all()
            .unwrap()
            .iter()
            .map(|event| event.to_value().to_string().len())
            .sum();
        let spine = enabled.then(|| {
            Arc::new(
                context_pipeline::ContextPipeline::open(
                    context_pipeline::ContextSpineConfig { enabled: true },
                    &home,
                    &workspace,
                    "measure",
                )
                .unwrap(),
            )
        });
        let mut engine = Engine::with_parts_spine(
            journal,
            FsTool::new(&workspace).unwrap(),
            ProviderClient::with_direct_protocol(provider.url(), "", ProviderProtocol::OpenAi)
                .unwrap(),
            Box::new(RejectingToolHost),
            "test-model",
            spine,
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            engine.chat_events("What should the label say?", |_| {}),
        )
        .await
        .expect("measurement turn deadline")
        .unwrap();
        let requests = provider.finish().await;
        let prompt_bytes = requests
            .iter()
            .map(|request| request["messages"].to_string().len())
            .sum();
        (requests.len(), prompt_bytes, raw_bytes)
    }

    let (on_requests, on_bytes, raw_bytes) = run(true).await;
    let (off_requests, off_bytes, _) = run(false).await;
    assert_eq!(
        on_requests, off_requests,
        "the spine must not add a provider request"
    );
    // The legacy OFF path sends no journal history at all (only the current
    // user message), so a raw ON-vs-OFF byte ratio is not a fair gate. The
    // spine's prompt is instead bounded against the journal it summarizes:
    // assembly may add structure, never duplicate the whole history.
    assert!(
        on_bytes <= raw_bytes + raw_bytes / 2 + 4096,
        "spine prompt exceeded the raw-history budget: on={on_bytes} raw={raw_bytes}"
    );
    assert!(
        on_bytes > off_bytes,
        "the spine must carry the journal history the legacy path drops"
    );
}

/// Vertical economic-target proof: a seeded long journal is sent through
/// the real engine + spine + scripted provider in both arms (target
/// default-active vs `KEPIK_CONTEXT_TARGET_INPUT_TOKENS=0`). The captured
/// HTTP request bodies are the serialized evidence: the economic arm
/// must be materially smaller, with the same request count and a stable
/// common prefix (system/tools region) across consecutive turns.
#[tokio::test]
async fn economic_target_bounds_serialized_request_bodies_on_the_wire() {
    use std::fs;

    fn seed_long_history(journal: &mut Journal) {
        journal
            .emit("user", json!({"text": "Recover the bundle."}))
            .unwrap();
        for i in 0..70_u64 {
            let body = format!("e{i:02}{}", "x".repeat(11996));
            journal
                .emit(
                    "assistant",
                    json!({"text": format!("step {i}"), "tool_calls": [{"id": format!("c{i}"), "name": "exec", "arguments": {"cmd": "x"}}]}),
                )
                .unwrap();
            journal
                .emit(
                    "action",
                    json!({"call_id": format!("c{i}"), "name": "exec", "arguments": {"cmd": "x"}}),
                )
                .unwrap();
            journal
                .emit(
                    "tool_result",
                    json!({"call_id": format!("c{i}"), "name": "exec", "status": "succeeded", "text": body}),
                )
                .unwrap();
        }
        journal.emit("turn_end", json!({"reason": "done"})).unwrap();
    }

    async fn run(target: Option<u64>) -> (Vec<String>, Vec<Value>) {
        let root = TempDir::new().unwrap();
        let home = root.path().join("home");
        let workspace = root.path().join("cwd");
        fs::create_dir(&workspace).unwrap();
        // Responses-route replay (the subscription route shape): delta +
        // completed carrying inclusive cache accounting.
        let answer_with_usage = |text: &str, input: u64, cached: u64, output: u64| {
            format!(
                "data: {}\n\ndata: {}\n\n",
                json!({"type": "response.output_text.delta", "delta": text}),
                json!({"type": "response.completed", "response": {
                    "status": "completed", "output": [],
                    "usage": {"input_tokens": input,
                              "input_tokens_details": {"cached_tokens": cached},
                              "output_tokens": output,
                              "total_tokens": input + output}}}),
            )
        };
        let provider = ScriptedProvider::start(vec![
            Response::sse(answer_with_usage("ok", 40_000, 30_000, 12)),
            Response::sse(answer_with_usage("ok again", 41_000, 31_000, 9)),
        ])
        .await;
        let mut journal = Journal::new(&home, "measure").unwrap();
        seed_long_history(&mut journal);
        // Inject the resolved configuration (window + economic target)
        // into pipeline state; no process-env mutation at all.
        let spine = Arc::new(
            context_pipeline::ContextPipeline::open(
                context_pipeline::ContextSpineConfig { enabled: true },
                &home,
                &workspace,
                "measure",
            )
            .unwrap(),
        );
        // Production feeds the real catalog window; without it the
        // physical retention budget evicts bodies before pressure runs.
        spine.set_window_override(1_048_576);
        spine.set_target_input_tokens(target);
        let mut engine = Engine::with_parts_spine(
            journal,
            FsTool::new(&workspace).unwrap(),
            ProviderClient::with_direct_protocol(
                provider.url(),
                "",
                ProviderProtocol::OpenAiResponses,
            )
            .unwrap(),
            Box::new(RejectingToolHost),
            "test-model",
            Some(spine),
        );
        for text in ["Continue.", "And again."] {
            tokio::time::timeout(
                std::time::Duration::from_secs(30),
                engine.chat_events(text, |_| {}),
            )
            .await
            .expect("economic measurement turn deadline")
            .unwrap();
        }
        let requests = provider.finish().await;
        let bodies: Vec<String> = requests.iter().map(|request| request.to_string()).collect();
        let journal_text = fs::read_to_string(home.join("sessions/measure/events.jsonl")).unwrap();
        let economics: Vec<Value> = journal_text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|row| row.get("kind").and_then(Value::as_str) == Some("provider_done"))
            .filter_map(|row| row.get("economic").cloned())
            .collect();
        (bodies, economics)
    }

    let (off_bodies, _) = run(None).await;
    let (on_bodies, on_economics) = run(Some(65_536)).await;
    assert_eq!(
        on_economics.len(),
        2,
        "both turns journal an economic object"
    );
    assert_eq!(
        on_economics
            .iter()
            .map(|e| e
                .get("decision")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned())
            .collect::<Vec<_>>(),
        ["committed", "reapplied"],
        "first turn commits the extension; second reapplies it under the low threshold: {on_economics:?}"
    );
    assert!(
        on_economics.iter().all(|e| e
            .get("tools_hash")
            .and_then(Value::as_str)
            .is_some_and(|h| !h.is_empty())
            && e.get("prefix_hash")
                .and_then(Value::as_str)
                .is_some_and(|h| !h.is_empty())
            && e.get("physical_evicted_protected") == Some(&json!(0))),
        "decision telemetry carries hashes and the derogation counter: {on_economics:?}"
    );
    assert_eq!(
        on_bodies.len(),
        off_bodies.len(),
        "the economic target must not change request count"
    );
    let on_total: usize = on_bodies.iter().map(String::len).sum();
    let off_total: usize = off_bodies.iter().map(String::len).sum();
    // Measured on this fixture: ratio ≈0.68 of serialized wire bytes.
    assert!(
        on_total < off_total * 3 / 4,
        "serialized bodies with the economic target ({on_total}) must be materially below historical ({off_total})"
    );
    // Prefix stability with live volatile counters: the system/tools
    // region must be byte-identical between consecutive turns.
    let (first, second) = (&on_bodies[0], &on_bodies[1]);
    let common_prefix = first
        .bytes()
        .zip(second.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    assert!(
        common_prefix > 2048,
        "stable serialized prefix across turns with volatile counters live: {common_prefix} bytes"
    );
    assert_ne!(
        on_bodies[0], on_bodies[1],
        "the volatile tail must still evolve turn over turn"
    );
    // The second request carries the first turn's exact observed cumul in
    // its volatile budget line — outside the stable common prefix.
    let observed_at = on_bodies[1]
        .find("observed 40000 in tokens, 30000 cached / 12 out over 1 requests")
        .expect("second request budget line carries the first turn's observed usage");
    assert!(
        observed_at >= common_prefix,
        "observed cumul sits at/after the first volatile divergence ({observed_at} >= {common_prefix})"
    );
}

/// HTTP vertical (Codex §7): a real three-turn journal (test → house →
/// interior + correction + continuation) assembled under a small
/// window so folds/degradation fire, then one live engine turn against
/// a scripted provider on BOTH routes. The captured request bodies must
/// carry the correction as the final `user` message and an intact
/// work-state — the bytes actually sent, not a projection-only view.
#[tokio::test]
async fn active_instruction_reaches_provider_bodies_on_both_routes() {
    async fn run(protocol: ProviderProtocol, sse: String) -> (Value, bool) {
        let root = TempDir::new().unwrap();
        let home = root.path().join("home");
        let workspace = root.path().join("cwd");
        std::fs::create_dir(&workspace).unwrap();
        let provider = ScriptedProvider::start(vec![Response::sse(sse)]).await;
        let mut journal = Journal::new(&home, "measure").unwrap();
        let mut emit = |kind: &str, fields: Value| {
            journal.emit(kind, fields).unwrap();
        };
        let exchange = |emit: &mut dyn FnMut(&str, Value), turn: &str, i: u64, body: String| {
            emit(
                "assistant",
                json!({"text": format!("step {i}"), "turn_id": turn, "tool_calls": [{"id": format!("{turn}c{i}"), "name": "exec", "arguments": {"cmd": "x"}}]}),
            );
            emit(
                "action",
                json!({"call_id": format!("{turn}c{i}"), "name": "exec", "arguments": {"cmd": "x"}}),
            );
            emit(
                "tool_result",
                json!({"call_id": format!("{turn}c{i}"), "name": "exec", "status": "succeeded", "text": body}),
            );
        };
        emit(
            "turn_start",
            json!({"model": "test-model", "turn_id": "t1"}),
        );
        emit(
            "user",
            json!({"text": "Tu peux tester le MCP Blender?", "turn_id": "t1"}),
        );
        exchange(&mut emit, "t1", 0, format!("seed{}", "x".repeat(500)));
        emit("turn_end", json!({"reason": "done", "turn_id": "t1"}));
        emit(
            "turn_start",
            json!({"model": "test-model", "turn_id": "t2"}),
        );
        emit(
            "user",
            json!({"text": "Fait moi une magnifique maison", "turn_id": "t2"}),
        );
        for i in 0..4_u64 {
            exchange(
                &mut emit,
                "t2",
                i,
                format!("maison{i}-{}", "x".repeat(19990)),
            );
        }
        emit("turn_end", json!({"reason": "done", "turn_id": "t2"}));
        emit(
            "turn_start",
            json!({"model": "test-model", "turn_id": "t3"}),
        );
        emit(
            "user",
            json!({"text": "Mtn fait son intérieur", "turn_id": "t3"}),
        );
        for i in 0..4_u64 {
            exchange(
                &mut emit,
                "t3",
                i,
                format!("interieur{i}-{}", "y".repeat(19990)),
            );
        }
        emit(
            "user",
            json!({"text": "La cuisine d'abord", "turn_id": "t3", "steer": true}),
        );
        emit(
            "user",
            json!({"text": "Continue", "turn_id": "t3", "steer": true}),
        );
        emit("turn_end", json!({"reason": "done", "turn_id": "t3"}));
        let spine = Arc::new(
            context_pipeline::ContextPipeline::open(
                context_pipeline::ContextSpineConfig { enabled: true },
                &home,
                &workspace,
                "measure",
            )
            .unwrap(),
        );
        spine.set_window_override(4096);
        let client = ProviderClient::with_direct_protocol(provider.url(), "", protocol).unwrap();
        let mut engine = Engine::with_parts_spine(
            journal,
            FsTool::new(&workspace).unwrap(),
            client,
            Box::new(RejectingToolHost),
            "test-model",
            Some(spine),
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            engine.chat_events("Continue", |_| {}),
        )
        .await
        .expect("turn deadline")
        .unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 1, "one provider request in the live turn");
        let body: Value = serde_json::from_str(&requests[0].to_string()).unwrap();
        // Durable telemetry: the degradation rungs of this very turn
        // are journaled on provider_done and survive reopen.
        let journal_text =
            std::fs::read_to_string(home.join("sessions/measure/events.jsonl")).unwrap();
        let has_rungs = journal_text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|row| {
                row.get("kind").and_then(Value::as_str) == Some("provider_done")
                    && row["rungs"].as_array().is_some_and(|rungs| {
                        rungs.iter().any(|rung| {
                            rung.as_str()
                                .is_some_and(|r| r.starts_with("deterministic-episode:"))
                        })
                    })
            });
        (body, has_rungs)
    }
    // Responses route (delta + completed).
    let responses_sse = format!(
        "data: {}\n\ndata: {}\n\n",
        json!({"type": "response.output_text.delta", "delta": "ok"}),
        json!({"type": "response.completed", "response": {"status": "completed", "output": [], "usage": {"input_tokens": 100, "output_tokens": 2, "total_tokens": 102}}}),
    );
    let (body, has_rungs) = run(ProviderProtocol::OpenAiResponses, responses_sse).await;
    assert!(
        has_rungs,
        "degradation rungs journaled on provider_done (Responses)"
    );
    let input = body["input"].as_array().expect("responses input array");
    let last_item = input.last().expect("last input item");
    assert_eq!(
        last_item["role"], "user",
        "final Responses item keeps user role"
    );
    assert!(
        last_item["content"]
            .to_string()
            .contains("La cuisine d'abord"),
        "correction reaches the Responses body: {last_item}"
    );
    assert!(
        body.to_string().contains("</work-state>"),
        "work-state intact in the Responses body"
    );
    // Mission chain order INSIDE the final message content (not the
    // whole body, where a historical occurrence could satisfy it).
    let responses_text: String = last_item["content"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let mission_at = responses_text
        .find("Mtn fait son intérieur")
        .unwrap_or(usize::MAX);
    let correction_at = responses_text
        .find("La cuisine d'abord")
        .unwrap_or(usize::MAX);
    assert!(
        mission_at < correction_at,
        "Responses body carries mission before correction ({mission_at} < {correction_at})"
    );
    // Chat route (delta + finish).
    let chat_sse = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {"content": "ok"}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 100, "completion_tokens": 2, "total_tokens": 102}}),
    );
    let (body, has_rungs) = run(ProviderProtocol::OpenAi, chat_sse).await;
    assert!(
        has_rungs,
        "degradation rungs journaled on provider_done (Chat)"
    );
    let messages = body["messages"].as_array().expect("chat messages array");
    let last_msg = messages.last().expect("last chat message");
    assert_eq!(
        last_msg["role"], "user",
        "final Chat message keeps user role"
    );
    assert!(
        last_msg["content"]
            .to_string()
            .contains("La cuisine d'abord"),
        "correction reaches the Chat body: {last_msg}"
    );
    assert!(
        body.to_string().contains("</work-state>"),
        "work-state intact in the Chat body"
    );
    let chat_text = last_msg["content"].as_str().unwrap_or_default();
    let mission_at = chat_text
        .find("Mtn fait son intérieur")
        .unwrap_or(usize::MAX);
    let correction_at = chat_text.find("La cuisine d'abord").unwrap_or(usize::MAX);
    assert!(
        mission_at < correction_at,
        "Chat body carries mission before correction ({mission_at} < {correction_at})"
    );
}

/// Engine-level target transition: with an identical produced selection,
/// changing only the target must still journal the new (target,
/// selection) pair; a calm repeat turn journals nothing further.
#[tokio::test]
async fn economic_target_change_journals_new_pair_then_stays_calm() {
    use std::fs;

    fn seed_history(journal: &mut Journal) {
        journal
            .emit("user", json!({"text": "Recover the bundle."}))
            .unwrap();
        for i in 0..70_u64 {
            let body = format!("e{i:02}{}", "x".repeat(11996));
            journal
                .emit(
                    "assistant",
                    json!({"text": format!("step {i}"), "tool_calls": [{"id": format!("c{i}"), "name": "exec", "arguments": {"cmd": "x"}}]}),
                )
                .unwrap();
            journal
                .emit(
                    "action",
                    json!({"call_id": format!("c{i}"), "name": "exec", "arguments": {"cmd": "x"}}),
                )
                .unwrap();
            journal
                .emit(
                    "tool_result",
                    json!({"call_id": format!("c{i}"), "name": "exec", "status": "succeeded", "text": body}),
                )
                .unwrap();
        }
        // Six small recent exchanges: the protected window (last groups)
        // slides over these between turns without ever reaching the big
        // eligible bodies, so both targets produce the identical set.
        for i in 70..76_u64 {
            journal
                .emit(
                    "assistant",
                    json!({"text": format!("step {i}"), "tool_calls": [{"id": format!("c{i}"), "name": "exec", "arguments": {"cmd": "x"}}]}),
                )
                .unwrap();
            journal
                .emit(
                    "action",
                    json!({"call_id": format!("c{i}"), "name": "exec", "arguments": {"cmd": "x"}}),
                )
                .unwrap();
            journal
                .emit(
                    "tool_result",
                    json!({"call_id": format!("c{i}"), "name": "exec", "status": "succeeded", "text": "y".repeat(100)}),
                )
                .unwrap();
        }
        journal.emit("turn_end", json!({"reason": "done"})).unwrap();
    }

    fn economic_notes(home: &std::path::Path) -> Vec<(u64, Vec<String>)> {
        let text = fs::read_to_string(home.join("sessions/measure/events.jsonl")).unwrap();
        text.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|row| row.get("kind").and_then(Value::as_str) == Some("note"))
            .filter_map(|row| {
                let target = row.get("economic_target")?.as_u64()?;
                let selection = row.get("economic_cleared")?.as_array()?;
                let mut ids: Vec<String> = selection
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                ids.sort();
                Some((target, ids))
            })
            .collect()
    }

    let root = TempDir::new().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("cwd");
    fs::create_dir(&workspace).unwrap();
    let provider = ScriptedProvider::start(vec![
        Response::sse(clean_answer("one")),
        Response::sse(clean_answer("two")),
        Response::sse(clean_answer("three")),
    ])
    .await;
    let mut journal = Journal::new(&home, "measure").unwrap();
    seed_history(&mut journal);
    let spine = Arc::new(
        context_pipeline::ContextPipeline::open(
            context_pipeline::ContextSpineConfig { enabled: true },
            &home,
            &workspace,
            "measure",
        )
        .unwrap(),
    );
    spine.set_window_override(1_048_576);
    let mut engine = Engine::with_parts_spine(
        journal,
        FsTool::new(&workspace).unwrap(),
        ProviderClient::with_direct_protocol(provider.url(), "", ProviderProtocol::OpenAi).unwrap(),
        Box::new(RejectingToolHost),
        "test-model",
        Some(spine.clone()),
    );
    spine.set_target_input_tokens(Some(4096));
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        engine.chat_events("Continue.", |_| {}),
    )
    .await
    .expect("turn A deadline")
    .unwrap();
    let notes_a = economic_notes(&home);
    assert_eq!(notes_a.len(), 1, "target A journals exactly one note");
    let selection_a = notes_a[0].1.clone();
    assert!(!selection_a.is_empty(), "target A produced a selection");
    spine.set_target_input_tokens(Some(8192));
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        engine.chat_events("Again.", |_| {}),
    )
    .await
    .expect("turn B deadline")
    .unwrap();
    let notes_b = economic_notes(&home);
    assert_eq!(
        notes_b.len(),
        2,
        "target change journals the new pair even at identical selection: {notes_b:?}"
    );
    assert_eq!(notes_b[1].0, 8192);
    assert_eq!(
        notes_b[1].1, selection_a,
        "both targets exhausted the same eligible set"
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        engine.chat_events("Once more.", |_| {}),
    )
    .await
    .expect("calm turn deadline")
    .unwrap();
    assert_eq!(
        economic_notes(&home).len(),
        2,
        "a calm repeat turn journals no further note"
    );
    let _ = provider.finish().await;
}
