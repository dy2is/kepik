//! H3 — engine-level open-turn resumption regressions.
//!
//! RED-first discipline: every test below is killed by its inverse mutation
//! (pre/byte-restored, sha256-verified in m8-build/h3/mutations/). Fixtures
//! are hermetic (tempdir homes, loopback scripted providers, no daemon, no
//! credentials).
//!
//! Scope pins (NOT tested here): boot auto-resume wiring (M9), effect
//! identity derivation, a synthetic durable `tool_result` (the opposite of
//! the Python synthetic row — the H5 intentional difference stays honest),
//! `turn_end` fabrication for uncertain turns, a second projection
//! implementation (live == resumed uses the ONE `project_messages`).

use super::*;
use crate::engine::resume::{self, ResumeBlock, ResumeConfig, ResumeOutcome};
use crate::engine::tests::{Response, ScriptedProvider as LoopbackProvider};
use crate::journal::{Journal, JournalEvent};
use crate::provider::ProviderProtocol;
use crate::tools::{ToolCallEnvelope, ToolResult, ToolStatus};
use serde_json::{json, Map as JsonMap, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tempfile::tempdir;

// ---- minimal loopback helpers (mirror engine/tests.rs) -------------------

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn answer(text: &str) -> Response {
    Response::sse(format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": text}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    ))
}

/// A host that counts DISPATCHES and runs nothing. `may_execute` is true so
/// the engine's dispatch branch is live: re-running a dangling action bumps
/// the counter (effect_never_rerun). The `Arc` stays readable by the test.
struct CountingToolHost {
    dispatches: Arc<AtomicUsize>,
}

impl CountingToolHost {
    fn new() -> (Self, Arc<AtomicUsize>) {
        let dispatches = Arc::new(AtomicUsize::new(0));
        (
            Self {
                dispatches: dispatches.clone(),
            },
            dispatches,
        )
    }
}

impl crate::tools::ToolHost for CountingToolHost {
    fn may_execute(&self) -> bool {
        true
    }

    fn execute<'a>(
        &'a self,
        call: &'a crate::provider::ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
        self.dispatches.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let envelope = ToolCallEnvelope::from_provider(call, "resume-test");
            ToolResult::new(&envelope, ToolStatus::Succeeded, true, "ran".into())
        })
    }
}

/// Flat-journal rig: engine + the home/workspace TempDirs that own it, plus
/// the fixed session id.
struct Rig {
    engine: Engine,
    _home: tempfile::TempDir,
    _workspace: tempfile::TempDir,
    session: String,
}

impl Rig {
    fn new(provider: &LoopbackProvider, host: Box<dyn crate::tools::ToolHost>) -> Self {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let session = "resume-test".to_owned();
        let journal = Journal::new(home.path(), &session).unwrap();
        let engine = Engine::with_parts(
            journal,
            crate::tools::FsTool::new(workspace.path()).unwrap(),
            ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
            host,
            "test-model",
        );
        Self {
            engine,
            _home: home,
            _workspace: workspace,
            session,
        }
    }

    /// The session's durable rows (read through a fresh journal handle so the
    /// engine's in-memory buffer cannot self-confirm).
    fn events(&self) -> Vec<JournalEvent> {
        let home = self
            .engine
            .journal
            .session_dir()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        Journal::open_existing(&home, &self.session)
            .unwrap()
            .read_all()
            .unwrap()
    }

    /// Write every row kind to a fixed `ts` in the flat events file (the flat
    /// writer stamps its own clock; liveness fixtures need a controlled clock).
    fn set_kind_ts(&self, kinds: &[(&str, f64)]) {
        let path = self.engine.journal.session_dir().join("events.jsonl");
        let raw = std::fs::read_to_string(&path).unwrap();
        let mut out = String::new();
        for line in raw.lines() {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if let Some((_, ts)) = kinds
                .iter()
                .find(|(kind, _)| value["kind"].as_str() == Some(kind))
            {
                value["ts"] = json!(*ts);
            }
            out.push_str(&serde_json::to_string(&value).unwrap());
            out.push('\n');
        }
        std::fs::write(&path, out).unwrap();
    }
}

/// Run a resume with the given config/clock and return the structured outcome.
async fn resume(engine: &mut Engine, config: ResumeConfig, now: f64) -> ResumeOutcome {
    let mut output = Vec::new();
    let events = &mut |event| output.push(event);
    engine
        .resume_open_turn_with_config(config, now, events)
        .await
        .unwrap()
}

// ============================ THE 9 RED TESTS ==============================

/// RED 1 — resume after a died `provider_request` issues exactly ONE new
/// request whose model view equals the journal-projected view; the committed
/// `provider_request` row is never re-served (each request keeps its own id).
#[tokio::test]
async fn resume_after_user_and_provider_request_issues_a_new_request() {
    let provider = LoopbackProvider::start(vec![answer("complete")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    rig.engine
        .journal
        .emit("user", json!({"text":"continue after crash"}))
        .unwrap();
    rig.engine
        .journal
        .emit(
            "provider_request",
            json!({"request_id":"died-req","turn_id":"t1","iteration":0,"retry":0,"request_number":1,"model":"test-model"}),
        )
        .unwrap();

    // The projected view BEFORE the resume, from the committed rows only.
    let projected_before = {
        let events = rig.events();
        crate::engine::project_messages(&events)
            .iter()
            .map(|message| serde_json::to_value(message).unwrap())
            .collect::<Vec<_>>()
    };

    let outcome = resume(&mut rig.engine, ResumeConfig::disabled(), 10_000.0).await;
    assert_eq!(outcome, ResumeOutcome::Resuming);

    let requests = provider.finish().await;
    assert_eq!(
        requests.len(),
        1,
        "exactly one NEW request; the committed one is never re-served"
    );
    let sent_messages = requests[0]["messages"]
        .as_array()
        .expect("chat request messages")
        .clone();
    assert_eq!(
        sent_messages[1..],
        projected_before[..],
        "identical projected view prefix after the static system prompt"
    );
    assert_eq!(sent_messages.len(), 2);
    assert_eq!(sent_messages[0]["role"], "system");
    assert_eq!(sent_messages[0]["content"], PROJECT_INSTRUCTIONS);
    assert_eq!(sent_messages[1]["role"], "user");
    assert_eq!(sent_messages[1]["content"], "continue after crash");

    let request_ids = rig
        .events()
        .iter()
        .filter(|event| event.kind() == Some("provider_request"))
        .map(|event| {
            event
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(request_ids.len(), 2, "died row + one new row");
    assert_eq!(request_ids[0], "died-req");
    assert_ne!(
        request_ids[0], request_ids[1],
        "never re-served by identity"
    );
}

/// RED 2 — a dangling `action` becomes an uncertain receipt in the MODEL VIEW
/// ONLY: the counting tool host's dispatch counter stays 0 (effect_never_rerun),
/// the view contains the pinned uncertain text, and the journal has NO
/// fabricated `tool_result` row.
#[tokio::test]
async fn dangling_action_is_uncertain_and_never_rerun() {
    let provider = LoopbackProvider::start(vec![answer("final")]).await;
    let (host, dispatches) = CountingToolHost::new();
    let mut rig = Rig::new(&provider, Box::new(host));
    for (kind, extra) in [
        ("turn_start", json!({"turn_id":"t"})),
        ("user", json!({"text":"read a.txt"})),
        ("provider_request", json!({"request_id":"r1","turn_id":"t"})),
        ("provider_done", json!({"request_id":"r1","turn_id":"t"})),
        (
            "assistant",
            json!({"turn_id":"t","request_id":"r1","text":"calling",
                   "tool_calls":[{"id":"call_4_0","name":"read","arguments":{"path":"a.txt"}}]}),
        ),
        (
            "action",
            json!({"call_id":"call_4_0","name":"read","arguments":{"path":"a.txt"},"turn_id":"t"}),
        ),
    ] {
        rig.engine.journal.emit(kind, extra).unwrap();
    }
    rig.set_kind_ts(&[
        ("turn_start", 9_000.0),
        ("user", 9_100.0),
        ("provider_request", 9_200.0),
        ("provider_done", 9_300.0),
        ("assistant", 9_400.0),
        ("action", 9_500.0),
    ]);

    let outcome = resume(&mut rig.engine, ResumeConfig { max_age_s: None }, 9_600.0).await;
    assert_eq!(outcome, ResumeOutcome::Resuming);
    assert_eq!(provider.finish().await.len(), 1);
    assert_eq!(dispatches.load(Ordering::SeqCst), 0, "effect_never_rerun");

    let tool_messages = rig
        .engine
        .messages
        .iter()
        .filter(|message| message.role == "tool")
        .collect::<Vec<_>>();
    assert_eq!(tool_messages.len(), 1, "one view-only uncertain receipt");
    assert_eq!(tool_messages[0].tool_call_id.as_deref(), Some("call_4_0"));
    assert_eq!(
        tool_messages[0].content,
        crate::engine::resume::uncertain_receipt_text("read", "call_4_0")
    );
    assert!(
        !rig.events()
            .iter()
            .any(|event| event.kind() == Some("tool_result")),
        "no fabricated tool_result row"
    );
}

/// RED 3 — a durable claim with no resolving user row blocks the resume with
/// operator review: `ResumeOutcome::Refused`, `summary.requires_operator_review()`,
/// and NO `turn_end` row is written (a lie is worse than an open turn).
#[tokio::test]
async fn claim_without_user_blocks_resume_with_operator_review() {
    let provider = LoopbackProvider::start(vec![answer("unused")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    rig.engine
        .journal
        .emit(
            "queue_added",
            json!({"qid":"q1","text":"promote me","state":"queued","revision":1}),
        )
        .unwrap();
    rig.engine
        .journal
        .emit(
            "queue_claimed",
            json!({"qid":"q1","claim_id":"c1","revision":1,"turn_id":"t"}),
        )
        .unwrap();

    let outcome = resume(&mut rig.engine, ResumeConfig::disabled(), 10_000.0).await;
    match outcome {
        ResumeOutcome::Refused { reasons } => {
            assert!(reasons
                .iter()
                .any(|reason| matches!(reason, ResumeBlock::SteeringFacts(_))))
        }
        _ => panic!("expected Refused, got {outcome:?}"),
    }
    let summary = rig.engine.journal.recover().unwrap();
    assert!(summary.requires_operator_review());
    assert!(
        !rig.events()
            .iter()
            .any(|event| event.kind() == Some("turn_end")),
        "no false turn_end on a refused resume"
    );
    drop(provider);
}

/// RED 4 — budget continuity is a fresh-turn reset (oracle parity): a resumed
/// execution rebuilds `RetryBudget::for_turn()` (3 remaining) regardless of
/// earlier `retry` rows. The mutation "seed from RecoverySummary.retry_count"
/// fails exactly this test.
#[tokio::test]
async fn resumed_turn_gets_fresh_env_derived_budgets() {
    let provider = LoopbackProvider::start(vec![answer("continue")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    rig.engine
        .journal
        .emit("user", json!({"text":"work after retries"}))
        .unwrap();
    for (n, delay) in [(1, 50), (2, 100)] {
        rig.engine
            .journal
            .emit(
                "retry",
                json!({"turn_id":"t","class":"transport","retry":n,"delay_ms":delay,"billed":false,"billing_risk":"request_not_sent","stage":"setup","reason":"x"}),
            )
            .unwrap();
    }

    let outcome = resume(&mut rig.engine, ResumeConfig::disabled(), 10_000.0).await;
    assert_eq!(outcome, ResumeOutcome::Resuming);
    assert_eq!(provider.finish().await.len(), 1);

    let summary = rig.engine.journal.recover().unwrap();
    assert_eq!(
        summary.retry_count, 2,
        "recovery still sees the journal's retry rows"
    );
    // D1 name deviation: the brief asserted `remaining_billed()`; retries are
    // not necessarily billed, so the accessor is `remaining()`.
    assert_eq!(rig.engine.retry_budget().remaining(), 3);
    assert_eq!(rig.engine.retry_budget().retries_used(), 0);
}

/// A resumed turn carries the objective's retry history into the monotonic
/// ceiling. The per-request budgets stay fresh, but `Continue` cannot re-arm a
/// storm the journal already recorded.
#[tokio::test]
async fn resumed_turn_keeps_the_objective_retry_ceiling() {
    use crate::engine::resilience::RetryBudget;
    let provider = LoopbackProvider::start(vec![answer("continue")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    rig.engine
        .journal
        .emit("user", json!({"text":"work after retries"}))
        .unwrap();
    rig.engine
        .journal
        .emit("turn_start", json!({"turn_id":"t1","model":"test-model"}))
        .unwrap();
    for n in 0..RetryBudget::OBJECTIVE_MAX_RETRIES {
        rig.engine
            .journal
            .emit(
                "retry",
                json!({"turn_id":"t1","class":"server","retry":n,"delay_ms":50,"billed":false,"billing_risk":"request_not_sent","stage":"setup","reason":"provider HTTP 524"}),
            )
            .unwrap();
    }
    rig.engine
        .journal
        .emit("turn_end", json!({"turn_id":"t1","reason":"error"}))
        .unwrap();
    rig.engine
        .journal
        .emit(
            "turn_start",
            json!({"turn_id":"t2","model":"test-model","continued_from_turn":"t1"}),
        )
        .unwrap();

    let outcome = resume(&mut rig.engine, ResumeConfig::disabled(), 10_000.0).await;
    assert_eq!(outcome, ResumeOutcome::Resuming);
    assert_eq!(provider.finish().await.len(), 1);
    assert!(rig.engine.retry_budget().objective_ceiling_reached());
    assert_eq!(rig.engine.retry_budget().remaining(), 3);
}

/// Live chat emits the turn boundary first. Keep this order distinct from
/// the legacy journals with a user instruction before the boundary.
fn exhausted_open_objective(rig: &mut Rig) {
    let journal = &mut rig.engine.journal;
    journal
        .emit("turn_start", json!({"turn_id":"busy","model":"test-model"}))
        .unwrap();
    journal
        .emit("user", json!({"turn_id":"busy","text":"First objective"}))
        .unwrap();
    for n in 0..RetryBudget::OBJECTIVE_MAX_RETRIES {
        journal
            .emit(
                "retry",
                json!({
                    "turn_id":"busy","class":"server","retry":n,"delay_ms":50,
                    "billed":false,"billing_risk":"request_not_sent","stage":"setup","reason":"busy"
                }),
            )
            .unwrap();
    }
}

#[tokio::test]
async fn live_chat_retry_ceiling_resets_after_a_new_user_instruction() {
    let provider = LoopbackProvider::start(vec![
        Response::http_error(503, "busy"),
        answer("Recovered."),
    ])
    .await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    exhausted_open_objective(&mut rig);
    rig.engine
        .journal
        .emit("turn_end", json!({"turn_id":"busy","reason":"error"}))
        .unwrap();
    let boundary = rig.engine.journal.event_count();
    let result = rig.engine.chat_events("A new objective", |_| {}).await;
    let rows = rig.events();
    assert_eq!(rows[boundary].kind(), Some("turn_start"));
    assert_eq!(rows[boundary + 1].kind(), Some("user"));
    assert!(
        result.is_ok(),
        "a new chat instruction must receive its own retry budget: {result:?}"
    );
    assert_eq!(provider.finish().await.len(), 2);
    assert_eq!(
        rows[boundary..]
            .iter()
            .filter(|row| row.kind() == Some("retry"))
            .count(),
        1
    );
}

#[tokio::test]
async fn live_chat_retry_ceiling_includes_retries_inside_the_reopened_turn() {
    let provider = LoopbackProvider::start(vec![answer("Recovered.")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    exhausted_open_objective(&mut rig);
    let outcome = resume(&mut rig.engine, ResumeConfig::disabled(), 10_000.0).await;
    assert_eq!(outcome, ResumeOutcome::Resuming);
    assert_eq!(provider.finish().await.len(), 1);
    assert!(
        rig.engine.retry_budget().objective_ceiling_reached(),
        "an open turn must retain retries after its own user instruction"
    );
    assert_eq!(rig.engine.retry_budget().remaining(), 3);
}

#[tokio::test]
async fn mid_turn_steering_does_not_reset_objective_retry_ceiling_but_objective_row_does() {
    // 1. Mid-turn steering (`steer: true`) stays within the same objective.
    let provider = LoopbackProvider::start(vec![answer("Recovered.")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    exhausted_open_objective(&mut rig);
    rig.engine
        .journal
        .emit(
            "user",
            json!({"turn_id":"busy","text":"Keep it short.","steer":true}),
        )
        .unwrap();
    let outcome = resume(&mut rig.engine, ResumeConfig::disabled(), 10_000.0).await;
    assert_eq!(outcome, ResumeOutcome::Resuming);
    assert_eq!(provider.finish().await.len(), 1);
    assert!(
        rig.engine.retry_budget().objective_ceiling_reached(),
        "a mid-turn steering row must not reset the monotonic objective retry ceiling"
    );

    // 2. An explicit `objective` row starts a new objective boundary.
    let provider2 = LoopbackProvider::start(vec![answer("Fresh.")]).await;
    let mut rig2 = Rig::new(&provider2, Box::new(RejectingToolHost));
    exhausted_open_objective(&mut rig2);
    rig2.engine
        .journal
        .emit("turn_end", json!({"turn_id":"busy","reason":"error"}))
        .unwrap();
    rig2.engine
        .journal
        .emit("objective", json!({"text":"Brand new objective"}))
        .unwrap();
    rig2.engine
        .journal
        .emit(
            "turn_start",
            json!({"turn_id":"fresh","model":"test-model"}),
        )
        .unwrap();
    let outcome2 = resume(&mut rig2.engine, ResumeConfig::disabled(), 10_000.0).await;
    assert_eq!(outcome2, ResumeOutcome::Resuming);
    assert_eq!(provider2.finish().await.len(), 1);
    assert!(
        !rig2.engine.retry_budget().objective_ceiling_reached(),
        "an explicit objective row must bound prior retries"
    );
}

/// A new user instruction starts a new objective, so the ceiling resets.
#[tokio::test]
async fn a_new_user_instruction_resets_the_objective_retry_ceiling() {
    use crate::engine::resilience::RetryBudget;
    let provider = LoopbackProvider::start(vec![answer("continue")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    rig.engine
        .journal
        .emit("user", json!({"text":"first objective"}))
        .unwrap();
    rig.engine
        .journal
        .emit("turn_start", json!({"turn_id":"t1","model":"test-model"}))
        .unwrap();
    for n in 0..RetryBudget::OBJECTIVE_MAX_RETRIES {
        rig.engine
            .journal
            .emit(
                "retry",
                json!({"turn_id":"t1","class":"server","retry":n,"delay_ms":50,"billed":false,"billing_risk":"request_not_sent","stage":"setup","reason":"provider HTTP 524"}),
            )
            .unwrap();
    }
    rig.engine
        .journal
        .emit("turn_end", json!({"turn_id":"t1","reason":"error"}))
        .unwrap();
    rig.engine
        .journal
        .emit("user", json!({"text":"second objective"}))
        .unwrap();
    rig.engine
        .journal
        .emit(
            "turn_start",
            json!({"turn_id":"t2","model":"test-model","continued_from_turn":"t1"}),
        )
        .unwrap();

    let outcome = resume(&mut rig.engine, ResumeConfig::disabled(), 10_000.0).await;
    assert_eq!(outcome, ResumeOutcome::Resuming);
    assert_eq!(provider.finish().await.len(), 1);
    assert!(!rig.engine.retry_budget().objective_ceiling_reached());
    assert_eq!(rig.engine.retry_budget().remaining(), 3);
}

/// RED 5 — a journal silent past `KEPIK_RESUME_MAX_AGE_S` closes honestly with
/// `turn_end { reason: "resume_expired", detail: "journal silent for 2.0h …" }`
/// and makes NO billed provider request on a silent journal.
#[tokio::test]
async fn stale_journal_closes_honestly_with_resume_expired() {
    let provider = LoopbackProvider::start(vec![answer("never")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    for (kind, extra) in [
        ("turn_start", json!({"turn_id":"t"})),
        ("user", json!({"text":"this journal is silent"})),
        ("provider_request", json!({"request_id":"r1","turn_id":"t"})),
        ("provider_done", json!({"request_id":"r1","turn_id":"t"})),
        (
            "assistant",
            json!({"turn_id":"t","request_id":"r1","text":"committed"}),
        ),
    ] {
        rig.engine.journal.emit(kind, extra).unwrap();
    }
    rig.set_kind_ts(&[
        ("turn_start", 10_000.0 - 7200.0),
        ("user", 10_000.0 - 7200.0),
        ("provider_request", 10_000.0 - 7200.0),
        ("provider_done", 10_000.0 - 7200.0),
        ("assistant", 10_000.0 - 7200.0),
    ]);

    let outcome = resume(
        &mut rig.engine,
        ResumeConfig {
            max_age_s: Some(3600.0),
        },
        10_000.0,
    )
    .await;
    match outcome {
        ResumeOutcome::Expired { age_s, detail } => {
            assert!((age_s - 7200.0).abs() < 1e-6);
            assert!(
                detail.contains("journal silent for 2.0h"),
                "exact Python-formatted detail bytes: {detail}"
            );
            assert!(detail.contains("KEPIK_RESUME_MAX_AGE_S=3600"));
        }
        _ => panic!("expected Expired, got {outcome:?}"),
    }
    let rows = rig.events();
    assert_eq!(rows.last().unwrap().kind(), Some("turn_end"));
    assert_eq!(
        rows.last().unwrap().get("reason").unwrap(),
        "resume_expired"
    );
    assert!(rows
        .last()
        .unwrap()
        .get("detail")
        .unwrap()
        .as_str()
        .unwrap()
        .contains("journal silent for 2.0h"));
    assert_eq!(
        rows.iter()
            .filter(|event| event.kind() == Some("provider_request"))
            .count(),
        1,
        "only the died request; no billed call on a silent journal"
    );
    drop(provider);
}

/// RED 6 — staleness is LIVENESS, not politeness: a user last spoken 1.2h ago
/// with a 0.3s-old `tool_result` MUST resume. The mutation "use last-user ts"
/// (the 063135 regression) expires exactly this test.
#[tokio::test]
async fn liveness_not_politeness_uses_max_ts() {
    let now = 10_000.0;
    let rows = vec![
        JournalEvent {
            fields: JsonMap::from_iter([
                ("n".into(), json!(0)),
                ("ts".into(), json!(now - 1.3 * 3600.0)),
                ("kind".into(), json!("turn_start")),
                ("turn_id".into(), json!("t")),
            ]),
        },
        JournalEvent {
            fields: JsonMap::from_iter([
                ("n".into(), json!(1)),
                ("ts".into(), json!(now - 1.2 * 3600.0)),
                ("kind".into(), json!("user")),
                ("text".into(), json!("work")),
            ]),
        },
        JournalEvent {
            fields: JsonMap::from_iter([
                ("n".into(), json!(2)),
                ("ts".into(), json!(now - 0.4)),
                ("kind".into(), json!("provider_request")),
                ("request_id".into(), json!("r1")),
                ("turn_id".into(), json!("t")),
            ]),
        },
        JournalEvent {
            fields: JsonMap::from_iter([
                ("n".into(), json!(3)),
                ("ts".into(), json!(now - 0.4)),
                ("kind".into(), json!("provider_done")),
                ("request_id".into(), json!("r1")),
                ("turn_id".into(), json!("t")),
            ]),
        },
        JournalEvent {
            fields: JsonMap::from_iter([
                ("n".into(), json!(4)),
                ("ts".into(), json!(now - 0.4)),
                ("kind".into(), json!("assistant")),
                ("turn_id".into(), json!("t")),
                ("request_id".into(), json!("r1")),
                ("text".into(), json!("working")),
            ]),
        },
        JournalEvent {
            fields: JsonMap::from_iter([
                ("n".into(), json!(5)),
                ("ts".into(), json!(now - 0.3)),
                ("kind".into(), json!("action")),
                ("call_id".into(), json!("c")),
                ("name".into(), json!("read")),
                ("arguments".into(), json!({})),
            ]),
        },
        JournalEvent {
            fields: JsonMap::from_iter([
                ("n".into(), json!(6)),
                ("ts".into(), json!(now - 0.3)),
                ("kind".into(), json!("tool_result")),
                ("call_id".into(), json!("c")),
                ("name".into(), json!("read")),
                ("status".into(), json!("succeeded")),
                ("executed".into(), json!(true)),
                ("text".into(), json!("ok")),
            ]),
        },
    ];
    let summary = crate::recovery::recover_events(&rows).unwrap();
    assert_eq!(
        summary.disposition,
        crate::recovery::RecoveryDisposition::Resumable
    );
    let outcome = resume::gate_open_turn(
        &summary,
        &rows,
        ResumeConfig {
            max_age_s: Some(3600.0),
        },
        now,
    );
    assert_eq!(outcome, ResumeOutcome::Resuming);
    let age = resume::liveness_age_s(&rows, now).unwrap();
    assert!(
        (age - 0.3).abs() < 1e-9,
        "liveness reads the max ts over ALL events (got {age})"
    );
    // Fixture sanity: last-user age (1.2h) is over the 1h gate — the
    // last-user-ts mutation would refuse here.
    let last_user_ts = rows
        .iter()
        .filter(|event| event.kind() == Some("user"))
        .map(|event| event.get("ts").unwrap().as_f64().unwrap())
        .fold(0.0, f64::max);
    assert!(now - last_user_ts > 3600.0);
}

/// RED 7 — a racing resume is refused with `ResumeBlock::LeaseHeld` and no
/// rows are written (a second lease cannot be acquired in the same session).
#[tokio::test]
async fn lease_conflict_refuses_concurrent_resume() {
    let provider = LoopbackProvider::start(vec![answer("unused")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    rig.engine
        .journal
        .emit("user", json!({"text":"open turn"}))
        .unwrap();

    let home = rig
        .engine
        .journal
        .session_dir()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let racer = Journal::open_existing(&home, "resume-test").unwrap();
    let _racer_lease = racer.try_acquire_turn_lease().unwrap();

    let rows_before = rig.events().len();
    let outcome = resume(&mut rig.engine, ResumeConfig::disabled(), 10_000.0).await;
    match outcome {
        ResumeOutcome::Refused { reasons } => {
            assert_eq!(reasons, vec![ResumeBlock::LeaseHeld])
        }
        _ => panic!("expected LeaseHeld, got {outcome:?}"),
    }
    assert_eq!(
        rig.events().len(),
        rows_before,
        "no rows written on conflict"
    );
    drop(provider);
}

/// RED 8 — the resumed view IS the live view: `project_messages` (the one
/// shared projection seam) reproduces the live `engine.messages` after a real
/// live turn, and the resumed path rebuilds the same view at each boundary.
#[tokio::test]
async fn resumed_and_live_views_are_the_same_projection() {
    let provider = LoopbackProvider::start(vec![answer("live answer")]).await;
    let mut rig = Rig::new(&provider, Box::new(RejectingToolHost));
    rig.engine.chat_events("inspect", |_| {}).await.unwrap();
    assert_eq!(provider.finish().await.len(), 1);

    let live = rig.engine.messages.clone();
    let rebuilt = crate::engine::project_messages(&rig.events());
    assert_eq!(live, rebuilt, "live == resumed projection over the journal");
    assert_eq!(
        rig.engine.project_messages().unwrap(),
        live,
        "the shared engine seam reproduces the live view"
    );

    // A dangling action adds exactly the uncertain receipt to the rebuilt view.
    let dangling = rig.events();
    let mut with_action = dangling.clone();
    with_action.push(JournalEvent {
        fields: JsonMap::from_iter([
            ("n".into(), json!(with_action.len() as u64)),
            ("ts".into(), json!(9_999.0)),
            ("kind".into(), json!("action")),
            ("call_id".into(), json!("call_dangle")),
            ("name".into(), json!("read")),
            ("arguments".into(), json!({"path": "a.txt"})),
        ]),
    });
    let view = crate::engine::project_messages(&with_action);
    let tool_msgs = view
        .iter()
        .filter(|message| message.role == "tool")
        .collect::<Vec<_>>();
    assert_eq!(tool_msgs.len(), 1);
    assert_eq!(tool_msgs[0].tool_call_id.as_deref(), Some("call_dangle"));
    assert_eq!(
        tool_msgs[0].content,
        crate::engine::resume::uncertain_receipt_text("read", "call_dangle")
    );
}

/// RED 9 — the boundary × outcome matrix: each durable boundary has the
/// expected resume outcome, and the deductive fingerprint (the kinds the
/// resumed execution must never re-emit) is exactly the committed prefix.
#[tokio::test]
async fn boundary_x_outcome_matrix() {
    // Boundary rows are built with kind+ts directly; each (name, rows,
    // expected outcome).
    let now = 10_000.0;
    let mk = |n: u64, ts: f64, kind: &str, extra: &[(&str, Value)]| JournalEvent {
        fields: {
            let mut map = JsonMap::from_iter([
                ("n".into(), json!(n)),
                ("ts".into(), json!(ts)),
                ("kind".into(), json!(kind)),
            ]);
            for (key, value) in extra {
                map.insert((*key).into(), value.clone());
            }
            map
        },
    };

    let cases: Vec<(&str, Vec<JournalEvent>, ResumeOutcome, Vec<&str>)> = vec![
        (
            "after_user",
            vec![
                mk(0, now - 900.0, "turn_start", &[("turn_id", json!("t"))]),
                mk(1, now - 890.0, "user", &[("text", json!("resume me"))]),
            ],
            ResumeOutcome::Resuming,
            vec!["turn_start", "user"],
        ),
        (
            "after_provider_request",
            vec![
                mk(0, now - 900.0, "turn_start", &[("turn_id", json!("t"))]),
                mk(1, now - 890.0, "user", &[("text", json!("resume me"))]),
                mk(
                    2,
                    now - 880.0,
                    "provider_request",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
            ],
            ResumeOutcome::Resuming,
            vec!["turn_start", "user", "provider_request"],
        ),
        (
            "after_provider_done",
            vec![
                mk(0, now - 900.0, "turn_start", &[("turn_id", json!("t"))]),
                mk(1, now - 890.0, "user", &[("text", json!("resume me"))]),
                mk(
                    2,
                    now - 880.0,
                    "provider_request",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
                mk(
                    3,
                    now - 870.0,
                    "provider_done",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
            ],
            ResumeOutcome::Resuming,
            vec!["turn_start", "user", "provider_request", "provider_done"],
        ),
        (
            "after_assistant",
            vec![
                mk(0, now - 900.0, "turn_start", &[("turn_id", json!("t"))]),
                mk(1, now - 890.0, "user", &[("text", json!("resume me"))]),
                mk(
                    2,
                    now - 880.0,
                    "provider_request",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
                mk(
                    3,
                    now - 870.0,
                    "provider_done",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
                mk(
                    4,
                    now - 860.0,
                    "assistant",
                    &[
                        ("turn_id", json!("t")),
                        ("request_id", json!("r1")),
                        ("text", json!("committed")),
                    ],
                ),
            ],
            ResumeOutcome::Resuming,
            vec![
                "turn_start",
                "user",
                "provider_request",
                "provider_done",
                "assistant",
            ],
        ),
        (
            "after_action",
            vec![
                mk(0, now - 900.0, "turn_start", &[("turn_id", json!("t"))]),
                mk(1, now - 890.0, "user", &[("text", json!("resume me"))]),
                mk(
                    2,
                    now - 880.0,
                    "provider_request",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
                mk(
                    3,
                    now - 870.0,
                    "provider_done",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
                mk(
                    4,
                    now - 860.0,
                    "assistant",
                    &[
                        ("turn_id", json!("t")),
                        ("request_id", json!("r1")),
                        ("text", json!("calling")),
                        (
                            "tool_calls",
                            json!([{"id":"call_4_0","name":"read","arguments":{"path":"a.txt"}}]),
                        ),
                    ],
                ),
                mk(
                    5,
                    now - 850.0,
                    "action",
                    &[
                        ("call_id", json!("call_4_0")),
                        ("name", json!("read")),
                        ("arguments", json!({"path":"a.txt"})),
                        ("turn_id", json!("t")),
                    ],
                ),
            ],
            ResumeOutcome::Resuming,
            vec![
                "turn_start",
                "user",
                "provider_request",
                "provider_done",
                "assistant",
                "action",
            ],
        ),
        (
            "after_tool_result",
            vec![
                mk(0, now - 900.0, "turn_start", &[("turn_id", json!("t"))]),
                mk(1, now - 890.0, "user", &[("text", json!("resume me"))]),
                mk(
                    2,
                    now - 880.0,
                    "provider_request",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
                mk(
                    3,
                    now - 870.0,
                    "provider_done",
                    &[("request_id", json!("r1")), ("turn_id", json!("t"))],
                ),
                mk(
                    4,
                    now - 860.0,
                    "assistant",
                    &[
                        ("turn_id", json!("t")),
                        ("request_id", json!("r1")),
                        ("text", json!("calling")),
                        (
                            "tool_calls",
                            json!([{"id":"call_4_0","name":"read","arguments":{"path":"a.txt"}}]),
                        ),
                    ],
                ),
                mk(
                    5,
                    now - 850.0,
                    "action",
                    &[
                        ("call_id", json!("call_4_0")),
                        ("name", json!("read")),
                        ("arguments", json!({"path":"a.txt"})),
                        ("turn_id", json!("t")),
                    ],
                ),
                mk(
                    6,
                    now - 840.0,
                    "tool_result",
                    &[
                        ("call_id", json!("call_4_0")),
                        ("name", json!("read")),
                        ("status", json!("succeeded")),
                        ("executed", json!(true)),
                        ("text", json!("a\n")),
                        ("turn_id", json!("t")),
                    ],
                ),
            ],
            ResumeOutcome::Resuming,
            vec![
                "turn_start",
                "user",
                "provider_request",
                "provider_done",
                "assistant",
                "action",
                "tool_result",
            ],
        ),
        (
            "steering_user",
            vec![
                mk(
                    0,
                    now - 900.0,
                    "queue_added",
                    &[
                        ("qid", json!("q1")),
                        ("text", json!("steer")),
                        ("state", json!("queued")),
                        ("revision", json!(1)),
                    ],
                ),
                mk(1, now - 890.0, "turn_start", &[("turn_id", json!("t"))]),
                mk(
                    2,
                    now - 880.0,
                    "user",
                    &[
                        ("text", json!("steer")),
                        ("turn_id", json!("t")),
                        ("steer", json!(true)),
                        ("steer_qid", json!("q1")),
                    ],
                ),
            ],
            ResumeOutcome::Resuming,
            vec!["queue_added", "turn_start", "user"],
        ),
        (
            "queue_claimed",
            vec![
                mk(
                    0,
                    now - 900.0,
                    "queue_added",
                    &[
                        ("qid", json!("q1")),
                        ("text", json!("steer")),
                        ("state", json!("queued")),
                        ("revision", json!(1)),
                    ],
                ),
                mk(1, now - 890.0, "turn_start", &[("turn_id", json!("t"))]),
                mk(2, now - 880.0, "user", &[("text", json!("resume me"))]),
                mk(
                    3,
                    now - 870.0,
                    "queue_claimed",
                    &[
                        ("qid", json!("q1")),
                        ("claim_id", json!("c1")),
                        ("revision", json!(1)),
                        ("turn_id", json!("t")),
                    ],
                ),
            ],
            ResumeOutcome::Refused {
                reasons: vec![ResumeBlock::SteeringFacts(1)],
            },
            vec!["queue_added", "turn_start", "user", "queue_claimed"],
        ),
    ];

    for (name, rows, expected, kinds) in cases {
        let summary = crate::recovery::recover_events(&rows).unwrap();
        let outcome = resume::gate_open_turn(&summary, &rows, ResumeConfig::disabled(), now);
        match (&outcome, &expected) {
            (ResumeOutcome::Resuming, ResumeOutcome::Resuming) => {}
            (ResumeOutcome::Refused { reasons }, ResumeOutcome::Refused { reasons: expected }) => {
                assert_eq!(reasons, expected, "{name}")
            }
            _ => panic!("{name}: got {outcome:?}, expected {expected:?}"),
        }
        // Fingerprint: the endured prefix kinds the resumed execution must
        // never re-emit — exactly the committed rows (no duplication).
        let fingerprint = rows
            .iter()
            .map(|event| event.kind().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(kinds.len(), fingerprint.len(), "{name}");
        assert_eq!(kinds, fingerprint, "{name} boundary fingerprint");
    }
}
