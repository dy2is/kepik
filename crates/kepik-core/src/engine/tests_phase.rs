//! H1 — explicit FSM projection (engine observation layer).
//!
//! Phases are pure observations over the durable journal, emitted only at
//! witness points with `journal_n` equal to the dense durable-row count at
//! emission time (`kinds[0..journal_n]` then contains the phase's witness).
//! No control-flow decision reads a phase object; the journal, cancellation
//! flags, budget and steering port drive the loop exactly as before. The pure
//! `PhaseProjection` reducer reconstructs the same state from any journal
//! suffix, so a crash suffix yields the state it entered.
//!
//! The 13 fixture ids below are exactly the `engine-trace-contracts` package
//! (`crates/kepik-core/tests/fixtures/engine/differential_cases.json`,
//! self-pinned, rust-origin); their kind sequences stay byte-identical.
//! `resume_facts` is journal-only (no engine run: the recovery fixture emits
//! its rows directly), so it contributes projection coverage and zero frames.

use super::*;
use crate::engine::tests::{Harness, Response, ScriptedProvider};
use crate::engine_event::{project_phase, PhaseObservation, PhaseProjection, TurnPhase};
use crate::journal::{Journal, JournalEvent};
use crate::provider::ProviderProtocol;
use crate::steering::SteeringItem;
use crate::tools::{ApprovalDecision, RuntimeToolHost, ToolHost};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(5);

/// One fixture run: the durable rows and the observed phase frames.
struct CaseRun {
    id: &'static str,
    events: Vec<JournalEvent>,
    phases: Vec<PhaseObservation>,
}

// ---- local loopback fixture helpers (mirror engine/tests.rs) --------------

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn tool(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id": id, "function": {"name": name, "arguments": arguments.to_string()}})
}

fn tool_stream(mut calls: Vec<Value>, reason: &str, done: bool) -> String {
    for (index, call) in calls.iter_mut().enumerate() {
        call["index"] = json!(index);
    }
    let mut body = frame(json!({"choices": [{"delta": {"tool_calls": calls}}]}));
    body += &frame(json!({"choices": [{"delta": {}, "finish_reason": reason}]}));
    if done {
        body += "data: [DONE]\n\n";
    }
    body
}

fn text_tool_stream(text: &str, calls: Vec<Value>) -> String {
    frame(json!({"choices": [{"delta": {"content": text}}]}))
        + &tool_stream(calls, "tool_calls", true)
}

fn answer(text: &str) -> Response {
    Response::sse(format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": text}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    ))
}

fn steer_item(qid: &str) -> SteeringItem {
    SteeringItem {
        qid: qid.into(),
        cqid: format!("c{qid}"),
        text: format!("steer {qid}"),
        has_media: false,
        queued_ts: 1,
        queued_by: "test".into(),
        origin_client: None,
        origin_session: Some("engine-test".into()),
    }
}

fn phase_frames(output: &[EngineEvent]) -> Vec<PhaseObservation> {
    output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::Phase(observation) => Some(*observation),
            _ => None,
        })
        .collect()
}

fn kinds_of(events: &[JournalEvent]) -> Vec<&str> {
    events.iter().map(|event| event.kind().unwrap()).collect()
}

async fn collect_chat(engine: &mut Engine) -> (Result<(), String>, Vec<EngineEvent>) {
    let mut output = Vec::new();
    let result = timeout(
        DEADLINE,
        engine.chat_events("inspect", |event| output.push(event)),
    )
    .await
    .expect("engine turn deadline")
    .map_err(|error| error.to_string());
    (result, output)
}

// ---- the 13 fixture drivers ----------------------------------------------

async fn case_clean_completion() -> CaseRun {
    let provider = ScriptedProvider::start(vec![answer("complete")]).await;
    let mut harness = Harness::new(&provider);
    let (result, output) = harness.run().await;
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    CaseRun {
        id: "clean_completion",
        events: harness.events(),
        phases: phase_frames(&output),
    }
}

async fn case_tool_batch() -> CaseRun {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("a", "read", json!({"path": "a.txt"})),
                tool("b", "read", json!({"path": "b.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("both"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "a\n").unwrap();
    std::fs::write(harness.workspace.path().join("b.txt"), "b\n").unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 2);
    CaseRun {
        id: "tool_batch",
        events: harness.events(),
        phases: phase_frames(&output),
    }
}

async fn case_provider_failure() -> CaseRun {
    let failing = "data: {\"error\":{\"message\":\"fixture failure\"}}\n\n".to_string();
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool("call-1", "read", json!({"path": "a.txt"}))],
            "tool_calls",
            true,
        )),
        Response::sse(failing),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    assert!(result.unwrap_err().contains("fixture failure"));
    assert_eq!(provider.finish().await.len(), 2);
    CaseRun {
        id: "provider_failure",
        events: harness.events(),
        phases: phase_frames(&output),
    }
}

async fn case_retry() -> CaseRun {
    let provider = ScriptedProvider::start(vec![answer("unused")]).await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "retry-test").unwrap();
    let host_journal = Arc::new(Mutex::new(Journal::new(home.path(), "retry-test").unwrap()));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "retry-test").unwrap();
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
    );
    let (result, output) = collect_chat(&mut engine).await;
    assert!(result.unwrap_err().contains("after 3 retries"));
    drop(provider);
    CaseRun {
        id: "retry",
        events: Journal::open_existing(home.path(), "retry-test")
            .unwrap()
            .read_all()
            .unwrap(),
        phases: phase_frames(&output),
    }
}

async fn case_budget() -> CaseRun {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![tool("budget-call", "read", json!({"path": "missing.txt"}))],
        "tool_calls",
        true,
    ))])
    .await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "budget-test").unwrap();
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "budget-test").unwrap(),
    ));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "budget-test").unwrap();
    let mut engine = Engine::with_parts_and_budget(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
        TurnBudget {
            max_steps: Some(1),
            max_requests: None,
            max_seconds: None,
        },
    );
    let (result, output) = collect_chat(&mut engine).await;
    result.expect("a budget stop is an ordinary Ok terminal");
    assert_eq!(provider.finish().await.len(), 1);
    CaseRun {
        id: "budget",
        events: Journal::open_existing(home.path(), "budget-test")
            .unwrap()
            .read_all()
            .unwrap(),
        phases: phase_frames(&output),
    }
}

async fn case_interruption() -> CaseRun {
    let partial = format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": "partial"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    );
    let provider = ScriptedProvider::start(vec![
        Response::sse(partial).pause_after_events(1, Duration::from_millis(250))
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    let cancelled = cancellation.clone();
    let mut output = Vec::new();
    let run = timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| output.push(event)),
    );
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(cancelled.cancel());
    };
    let (result, ()) = tokio::join!(run, cancel);
    result
        .expect("engine turn deadline")
        .expect("a mid-stream hard cancel is an ordinary Ok terminal");
    let _ = provider.finish().await;
    CaseRun {
        id: "interruption",
        events: harness.events(),
        phases: phase_frames(&output),
    }
}

async fn case_message_stop() -> CaseRun {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![
            tool("call-b2-a", "read", json!({"path": "a.txt"})),
            tool("call-b2-b", "read", json!({"path": "b.txt"})),
            tool("call-b2-c", "read", json!({"path": "c.txt"})),
        ],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    std::fs::write(harness.workspace.path().join("b.txt"), "beta").unwrap();
    std::fs::write(harness.workspace.path().join("c.txt"), "gamma").unwrap();
    let cancellation = TurnCancellation::default();
    let stop = cancellation.clone();
    let first_fired = Arc::new(Mutex::new(Vec::new()));
    let fired_sink = first_fired.clone();
    let mut output = Vec::new();
    timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| {
                if let EngineEvent::ToolResult(_) = &event {
                    let mut fired = fired_sink.lock().unwrap();
                    if fired.is_empty() {
                        stop.request_message();
                    }
                    fired.push(());
                }
                output.push(event);
            }),
    )
    .await
    .expect("engine turn deadline")
    .unwrap();
    assert!(!first_fired.lock().unwrap().is_empty());
    assert_eq!(provider.finish().await.len(), 1);
    CaseRun {
        id: "message_stop",
        events: harness.events(),
        phases: phase_frames(&output),
    }
}

/// Fires a hard cancel from `prewarm_read_batch` — right after the tool batch
/// is durable and before call 0 dispatches (local copy of the tests.rs
/// `NowAfterDurableBatch` wrapper).
struct CancelAfterDurableBatch {
    inner: RuntimeToolHost,
    cancellation: TurnCancellation,
}

impl ToolHost for CancelAfterDurableBatch {
    fn owns_receipts(&self) -> bool {
        self.inner.owns_receipts()
    }

    fn may_execute(&self) -> bool {
        self.inner.may_execute()
    }

    fn prewarm_read_batch(&self, calls: &[crate::provider::ToolCall]) {
        self.cancellation.request_now();
        self.inner.prewarm_read_batch(calls);
    }

    fn record_not_executed(
        &self,
        call: &crate::provider::ToolCall,
        reason: &str,
    ) -> std::io::Result<crate::tools::ToolResult> {
        self.inner.record_not_executed(call, reason)
    }

    fn execute<'a>(
        &'a self,
        call: &'a crate::provider::ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        self.inner.execute(call)
    }

    fn execute_cancellable<'a>(
        &'a self,
        call: &'a crate::provider::ToolCall,
        cancellation: &'a TurnCancellation,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        self.inner.execute_cancellable(call, cancellation)
    }
}

async fn case_cancel_after_batch() -> CaseRun {
    let provider = ScriptedProvider::start(vec![Response::sse(text_tool_stream(
        "Looking now.",
        vec![tool("call-b1-a", "read", json!({"path": "a.txt"}))],
    ))])
    .await;
    let cancellation = TurnCancellation::default();
    let trigger = cancellation.clone();
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "alpha").unwrap();
    let journal = Journal::new(home.path(), "engine-test").unwrap();
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "engine-test").unwrap(),
    ));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "engine-test")
        .unwrap()
        .with_approval_timeout(DEADLINE);
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(CancelAfterDurableBatch {
            inner: host,
            cancellation: trigger,
        }),
        "test-model",
    );
    let mut output = Vec::new();
    timeout(
        DEADLINE,
        engine.chat_events_cancellable("inspect", &cancellation, |event| output.push(event)),
    )
    .await
    .expect("engine turn deadline")
    .unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    CaseRun {
        id: "cancel_after_batch",
        events: Journal::open_existing(home.path(), "engine-test")
            .unwrap()
            .read_all()
            .unwrap(),
        phases: phase_frames(&output),
    }
}

async fn case_seam_c_cancel() -> CaseRun {
    let provider = ScriptedProvider::start(vec![
        answer("first").pause_after_events(1, Duration::from_millis(250)),
        answer("never requested"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let steering = harness.engine.steering_queue();
    let cancellation = TurnCancellation::default();
    let trigger = cancellation.clone();
    harness.engine.set_seam_hook(move |seam, claimed| {
        if seam == "C" && claimed.is_none() {
            trigger.request_now();
        }
    });
    let mut output = Vec::new();
    let run = timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| output.push(event)),
    );
    let enqueue = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        steering.enqueue(steer_item("q-c")).unwrap();
    };
    let (result, ()) = tokio::join!(run, enqueue);
    result
        .expect("engine turn deadline")
        .expect("a seam-C hard cancel is an ordinary Ok terminal");
    drop(provider);
    CaseRun {
        id: "seam_c_cancel",
        events: harness.events(),
        phases: phase_frames(&output),
    }
}

async fn case_approval_denied() -> CaseRun {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool(
                "edit-1",
                "edit",
                json!({"path": "a.txt", "old_str": "old\n", "new_str": "new\n"}),
            )],
            "tool_calls",
            true,
        )),
        answer("Edit refused; file unchanged."),
    ])
    .await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "old\n").unwrap();
    let journal = Journal::new(home.path(), "engine-test").unwrap();
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "engine-test").unwrap(),
    ));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "engine-test")
        .unwrap()
        .with_approval_timeout(DEADLINE);
    let approvals = host.approvals();
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
    );
    let deny = {
        let approvals = approvals.clone();
        async move {
            let mut requests = approvals.subscribe();
            let request = timeout(DEADLINE, requests.recv())
                .await
                .expect("approval request deadline")
                .unwrap();
            assert!(approvals
                .respond(&request.approval_id, ApprovalDecision::Deny)
                .unwrap());
        }
    };
    let deny = tokio::spawn(deny);
    let (result, output) = collect_chat(&mut engine).await;
    result.expect("a denied edit continues the turn truthfully");
    deny.await.expect("approval task completed");
    assert_eq!(provider.finish().await.len(), 2);
    CaseRun {
        id: "approval_denied",
        events: Journal::open_existing(home.path(), "engine-test")
            .unwrap()
            .read_all()
            .unwrap(),
        phases: phase_frames(&output),
    }
}

async fn case_steering() -> CaseRun {
    let provider = ScriptedProvider::start(vec![answer("done")]).await;
    let mut harness = Harness::new(&provider);
    harness
        .engine
        .steering_queue()
        .enqueue(SteeringItem {
            qid: "q-steer".into(),
            cqid: "cq-steer".into(),
            text: "steer now".into(),
            has_media: false,
            queued_ts: 1,
            queued_by: "test".into(),
            origin_client: Some("client".into()),
            origin_session: Some("engine-test".into()),
        })
        .unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    CaseRun {
        id: "steering",
        events: harness.events(),
        phases: phase_frames(&output),
    }
}

async fn case_sibling_abort() -> CaseRun {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("failed", "read", json!({"path": "missing.txt"})),
                tool(
                    "must-not-edit",
                    "edit",
                    json!({"path": "a.txt", "old_str": "old", "new_str": "new"}),
                ),
                tool("must-not-read", "read", json!({"path": "a.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("Replan after the failed read."),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "old").unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    provider.finish().await;
    CaseRun {
        id: "sibling_abort",
        events: harness.events(),
        phases: phase_frames(&output),
    }
}

/// Journal-only fixture: the recovery suite emits these rows directly; no
/// engine turn runs, so there are no phase frames to observe.
async fn case_resume_facts() -> CaseRun {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "phase-facts").unwrap();
    journal
        .emit("turn_start", json!({"model": "m", "turn_id": "t"}))
        .unwrap();
    journal
        .emit(
            "provider_request",
            json!({"request_id": "r", "turn_id": "t", "model": "m"}),
        )
        .unwrap();
    CaseRun {
        id: "resume_facts",
        events: journal.read_all().unwrap(),
        phases: Vec::new(),
    }
}

async fn run_all_cases() -> Vec<CaseRun> {
    let mut runs = Vec::with_capacity(13);
    runs.push(case_clean_completion().await);
    runs.push(case_tool_batch().await);
    runs.push(case_provider_failure().await);
    runs.push(case_retry().await);
    runs.push(case_budget().await);
    runs.push(case_interruption().await);
    runs.push(case_message_stop().await);
    runs.push(case_cancel_after_batch().await);
    runs.push(case_seam_c_cancel().await);
    runs.push(case_approval_denied().await);
    runs.push(case_steering().await);
    runs.push(case_sibling_abort().await);
    runs.push(case_resume_facts().await);
    runs
}

// ---- the H1 RED list -------------------------------------------------------

/// The first phase frame emitted at an exact durable-row count (the earliest
/// witness-guaranteed state entered at that prefix; RAM-only sub-states such
/// as Boundary/Preparing share the Starting prefix and are returned by the
/// reducer as their witness state, never as later emissions at the same
/// count).
fn first_frame_at(phases: &[PhaseObservation], journal_n: u64) -> Option<PhaseObservation> {
    phases
        .iter()
        .copied()
        .find(|frame| frame.journal_n == journal_n)
}

#[tokio::test]
async fn phases_are_emitted_once_at_each_witness() {
    let run = case_clean_completion().await;
    let phases: Vec<(TurnPhase, u64)> = run
        .phases
        .iter()
        .map(|frame| (frame.phase, frame.journal_n))
        .collect();
    assert_eq!(
        phases,
        vec![
            (TurnPhase::Starting, 2),
            (TurnPhase::Boundary, 2),
            (TurnPhase::Preparing, 2),
            (TurnPhase::Streaming, 3),
            (TurnPhase::Finalizing, 4),
            (TurnPhase::Closing, 5),
            (TurnPhase::Complete, 6),
        ],
        "clean_completion witness-aligned phases"
    );
    assert!(
        run.phases.iter().all(|frame| frame.receipt_count == 0),
        "receipt_count is zero on a turn without tool results"
    );
}

#[tokio::test]
async fn tool_batch_and_execute_phases_are_witnessed_and_receipts_observed() {
    let run = case_tool_batch().await;
    let kinds = kinds_of(&run.events);
    let tb = run
        .phases
        .iter()
        .find(|frame| frame.phase == TurnPhase::ToolBatch)
        .expect("ToolBatch phase is observed after the batch assistant");
    let ex = run
        .phases
        .iter()
        .find(|frame| frame.phase == TurnPhase::Execute && frame.receipt_count >= 1)
        .expect("Execute phase is observed at the first settled receipt");
    assert_eq!(tb.receipt_count, 0, "zero before the first receipt");
    assert_eq!(
        tb.journal_n, 5,
        "ToolBatch is emitted at the batch-assistant row count"
    );
    assert!(
        kinds[..tb.journal_n as usize].contains(&"assistant"),
        "ToolBatch witnesses the batch assistant row"
    );
    assert_eq!(
        ex.journal_n, 8,
        "Execute is emitted once the first action, effect-start and receipt are durable"
    );
    assert!(
        kinds[..ex.journal_n as usize].contains(&"action"),
        "Execute witnesses the first action row"
    );
    let last_execute = run
        .phases
        .iter()
        .rev()
        .find(|frame| frame.phase == TurnPhase::Execute)
        .expect("Execute is re-observed at each receipt");
    assert_eq!(
        last_execute.receipt_count, 2,
        "each tool_result advances the receipt observation"
    );
    let projection = project_phase(&run.events);
    assert_eq!(
        projection.receipt_count(),
        2,
        "the pure projection reconstructs the receipt observation"
    );
    assert_eq!(projection.phase(), TurnPhase::Complete);
}

/// The public observation accessor (`Engine::phase_projection`) realizes the
/// Idle-at-construction/reopen contract and reuses the same pure reducer the
/// suffix tests exercise.
#[tokio::test]
async fn engine_phase_projection_is_idle_at_construction_and_follows_the_journal() {
    let provider = ScriptedProvider::start(vec![answer("complete")]).await;
    let mut harness = Harness::new(&provider);
    let idle = harness.engine.phase_projection().expect("journal read");
    assert_eq!(idle.phase(), TurnPhase::Idle, "construction projects Idle");
    assert_eq!(idle.journal_n(), 0);
    let (result, _output) = harness.run().await;
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    let projection = harness.engine.phase_projection().expect("journal read");
    assert_eq!(projection.phase(), TurnPhase::Complete);
    assert_eq!(projection.journal_n(), 6);
    assert_eq!(projection.receipt_count(), 0);
}

#[tokio::test]
async fn phase_projection_reconstructs_every_durable_boundary_suffix() {
    const BOUNDARY_KINDS: &[&str] = &[
        "user",
        "provider_request",
        "provider_done",
        "assistant",
        "action",
        "tool_result",
        "turn_end",
    ];
    let runs = run_all_cases().await;
    let mut comparisons = 0_usize;
    for run in &runs {
        for index in 0..run.events.len() {
            let boundary_kind = run.events[index].kind().unwrap();
            if !BOUNDARY_KINDS.contains(&boundary_kind) {
                continue;
            }
            let journal_n = (index + 1) as u64;
            let Some(frame) = first_frame_at(&run.phases, journal_n) else {
                // No engine emission at this exact durable prefix (the state
                // at this boundary was not entered at this row count).
                continue;
            };
            let projection = project_phase(&run.events[..index + 1]);
            assert_eq!(
                projection,
                PhaseProjection::from_observation(frame),
                "{} boundary after {boundary_kind} ({journal_n} rows): projection disagrees with the observed state",
                run.id
            );
            comparisons += 1;
        }
    }
    assert!(
        comparisons >= 45,
        "every fixture contributes durable-boundary comparisons ({comparisons})"
    );
    // resume_facts is journal-only: the reducer still reconstructs the crash
    // suffix state (turn open, request in flight) with zero emitted frames.
    let facts = runs
        .iter()
        .find(|run| run.id == "resume_facts")
        .expect("resume_facts in the case table");
    assert!(
        facts.phases.is_empty(),
        "no engine turn ran for the journal-only fixture"
    );
    assert_eq!(
        project_phase(&facts.events).phase(),
        TurnPhase::Streaming,
        "a journal-only crash suffix reduces to its entered state"
    );
}

#[test]
fn phase_projection_is_idempotent_and_ignores_neutral_kinds() {
    fn phase_row(kind: &str, fields: &[(&str, Value)]) -> JournalEvent {
        let mut map = serde_json::Map::new();
        map.insert("kind".into(), json!(kind));
        for (key, value) in fields {
            map.insert((*key).into(), value.clone());
        }
        JournalEvent { fields: map }
    }
    let base = vec![
        phase_row("turn_start", &[("model", json!("m"))]),
        phase_row("user", &[("text", json!("hi"))]),
        phase_row("provider_request", &[]),
        phase_row("provider_done", &[]),
        phase_row(
            "assistant",
            &[("tool_calls", json!([{"id": "a", "name": "read"}]))],
        ),
        phase_row("action", &[("call_id", json!("a"))]),
        phase_row("tool_result", &[("call_id", json!("a"))]),
        phase_row("turn_end", &[("reason", json!("done"))]),
    ];
    let idle = project_phase::<JournalEvent>(&[]);
    assert_eq!(
        idle,
        PhaseProjection::idle(),
        "construction/reopen projects Idle when no start-of-turn row exists"
    );
    let once = project_phase(&base);
    let again = project_phase(&base);
    assert_eq!(
        once, again,
        "reduce(all) twice == once: the reducer is pure and idempotent"
    );
    assert_eq!(once.phase(), TurnPhase::Complete);
    assert_eq!(once.receipt_count(), 1);
    assert_eq!(once.journal_n(), base.len() as u64);
    let mut with_neutral = Vec::new();
    with_neutral.push(phase_row("meta", &[("author", json!("kern"))]));
    with_neutral.push(phase_row("note", &[("text", json!("neutral"))]));
    for row in &base {
        with_neutral.push(JournalEvent {
            fields: row.fields.clone(),
        });
    }
    with_neutral.insert(3, phase_row("note", &[("source", json!("observer"))]));
    with_neutral.push(phase_row("meta", &[("source", json!("test"))]));
    let neutral = project_phase(&with_neutral);
    assert_eq!(
        neutral.phase(),
        once.phase(),
        "meta/note rows never change the phase"
    );
    assert_eq!(
        neutral.receipt_count(),
        once.receipt_count(),
        "meta/note rows never change the receipt observation"
    );
    assert_eq!(
        neutral.journal_n(),
        with_neutral.len() as u64,
        "journal_n counts every durable row, neutral included"
    );
    assert_eq!(
        project_phase(&with_neutral),
        project_phase(&with_neutral),
        "idempotent on the neutral-extended suffix too"
    );
}

/// Witness vocabulary: the durable row every emitted phase must already have
/// under `kinds[0..journal_n]`.
fn witness_holds(phase: TurnPhase, kinds: &[&str]) -> bool {
    match phase {
        TurnPhase::Idle => true,             // projection state; never emitted
        TurnPhase::ReviewDeepThink => false, // reserved; an emission would fail
        TurnPhase::Starting | TurnPhase::Boundary | TurnPhase::Preparing => kinds.contains(&"user"),
        TurnPhase::Streaming => kinds.contains(&"provider_request"),
        TurnPhase::Finalizing => kinds.contains(&"provider_done"),
        TurnPhase::ToolBatch => kinds.contains(&"assistant"),
        TurnPhase::Execute => kinds.contains(&"action") || kinds.contains(&"tool_result"),
        TurnPhase::Closing => kinds.contains(&"user"),
        TurnPhase::Complete | TurnPhase::Failed => kinds.contains(&"turn_end"),
    }
}

#[tokio::test]
async fn phase_emission_never_precedes_its_witness() {
    let runs = run_all_cases().await;
    let mut checked = 0_usize;
    for run in &runs {
        let kinds = kinds_of(&run.events);
        for frame in &run.phases {
            assert_ne!(frame.phase, TurnPhase::Idle, "Idle is a projection state");
            assert_ne!(
                frame.phase,
                TurnPhase::ReviewDeepThink,
                "ReviewDeepThink is reserved and never emitted"
            );
            assert!(
                witness_holds(frame.phase, &kinds[..frame.journal_n as usize]),
                "{}: {:?} at journal_n {} is emitted before its witness row ({:?})",
                run.id,
                frame.phase,
                frame.journal_n,
                &kinds[..frame.journal_n as usize]
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 40,
        "the invariant covers every fixture frame ({checked})"
    );
}

#[tokio::test]
async fn thirteen_trace_contracts_stay_byte_identical() {
    let manifest: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/engine/differential_cases.json"
    ))
    .unwrap();
    let cases = manifest["cases"].as_array().unwrap();
    let runs = run_all_cases().await;
    assert_eq!(runs.len(), cases.len(), "all 13 contracts are driven");
    for run in &runs {
        let case = cases
            .iter()
            .find(|case| case["id"] == run.id)
            .unwrap_or_else(|| panic!("fixture run without a contract: {}", run.id));
        let expected = case["journal_kinds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|kind| kind.as_str().unwrap())
            .collect::<Vec<_>>();
        let kinds = kinds_of(&run.events);
        assert_eq!(
            kinds, expected,
            "{} kinds must stay byte-identical (no new, reordered, or changed rows)",
            run.id
        );
        for (index, event) in run.events.iter().enumerate() {
            assert_eq!(
                event.n(),
                Some(index as u64),
                "dense event identity for {}",
                run.id
            );
        }
        if run.id == "resume_facts" {
            assert!(!kinds.contains(&"turn_end"));
        } else {
            let terminals = run
                .events
                .iter()
                .filter(|event| event.kind() == Some("turn_end"))
                .collect::<Vec<_>>();
            assert_eq!(terminals.len(), 1, "exactly one terminal for {}", run.id);
            assert_eq!(terminals[0].get("reason"), Some(&case["terminal"]));
            assert_eq!(
                run.events.last().unwrap().kind(),
                Some("turn_end"),
                "{} ends on its terminal",
                run.id
            );
        }
    }
}

/// Evidence writer for the lane report: with `KEPIK_H1_PHASE_SEQUENCE_PATH`
/// set, dumps one JSON line per contract — the observed (phase, journal_n,
/// receipt_count) frames alongside the fixture kinds. Off and cost-free by
/// default; the lane chain runs it once with the evidence path set, so the
/// `phase-sequence.jsonl` artifact is always re-producible from the shipped
/// source.
#[tokio::test]
async fn phase_sequence_evidence_writer() {
    let Some(path) = std::env::var_os("KEPIK_H1_PHASE_SEQUENCE_PATH") else {
        return;
    };
    let runs = run_all_cases().await;
    let mut lines = Vec::new();
    for run in &runs {
        let frames = run
            .phases
            .iter()
            .map(|frame| {
                json!({
                    "phase": frame.phase.as_str(),
                    "journal_n": frame.journal_n,
                    "receipt_count": frame.receipt_count,
                })
            })
            .collect::<Vec<_>>();
        lines.push(json!({
            "case": run.id,
            "kinds": kinds_of(&run.events),
            "phases": frames,
        }));
    }
    let file = std::fs::File::create(&path).expect("write phase sequence evidence");
    use std::io::Write;
    let mut file = std::io::BufWriter::new(file);
    for line in lines {
        writeln!(file, "{line}").expect("write phase sequence line");
    }
    file.flush().expect("flush phase sequence evidence");
}
