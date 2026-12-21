//! w22 — DeepThink vNext engine seam: opt-in, default-OFF, hermetic.
//!
//! `engine::deepthink` is `pub(crate)` while the daemon bridge matures, so this
//! integration test includes the real module directly (the same seam
//! `dt_vnext_core.rs` uses). Nothing here opens a network connection: every
//! caller is a deterministic Rust stub, so the run is reproducible.
//!
//! The controller keeps its live state in the same [`DtRun`] a cold fold of the
//! journal produces, so the emitted rows are literally the replay state.

#[path = "../src/engine/deepthink/mod.rs"]
mod deepthink;

use deepthink::{
    route_depth, AuditVerdict, ColdRoomFalsifier, ColdRoomRequest, DeepThinkCaller, DepthRegime,
    DepthSignals, EvidenceExcerpt, EvidenceQuote, FalsifierVerdict,
};
use std::collections::VecDeque;
use std::sync::Mutex;

/// A caller that returns scripted material and hypotheses. It has no provider,
/// no tool host and no filesystem handle — the interface itself is the
/// read-only boundary.
struct ScriptedCaller {
    signals: DepthSignals,
    research: Mutex<VecDeque<Vec<String>>>,
    imagine: VecDeque<Vec<deepthink::Candidate>>,
    seen: Mutex<Vec<EvidenceExcerpt>>,
}

impl ScriptedCaller {
    fn new(signals: DepthSignals) -> Self {
        Self {
            signals,
            research: Mutex::new(VecDeque::new()),
            imagine: VecDeque::new(),
            seen: Mutex::new(Vec::new()),
        }
    }
}

fn ready<'a, T: Send + 'a>(value: Result<T, String>) -> deepthink::CallerFuture<'a, T> {
    Box::pin(async move { value })
}

impl DeepThinkCaller for ScriptedCaller {
    fn depth_signals(&self, _query: &str) -> DepthSignals {
        self.signals
    }

    fn research<'a>(
        &'a self,
        _query: &'a str,
        _round: u8,
    ) -> deepthink::CallerFuture<'a, Vec<String>> {
        // Consume one scripted round; running out means "no more evidence".
        ready(Ok(self
            .research
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default()))
    }

    fn imagine<'a>(
        &'a self,
        _query: &'a str,
        evidence: &'a [EvidenceExcerpt],
    ) -> deepthink::CallerFuture<'a, Vec<deepthink::Candidate>> {
        *self.seen.lock().unwrap() = evidence.to_vec();
        ready(Ok(self.imagine.front().cloned().unwrap_or_default()))
    }
}

struct ScriptedFalsifier {
    verdicts: Mutex<VecDeque<Result<AuditVerdict, String>>>,
}

impl ScriptedFalsifier {
    fn new(verdicts: Vec<Result<AuditVerdict, String>>) -> Self {
        Self {
            verdicts: Mutex::new(verdicts.into()),
        }
    }
}

impl ColdRoomFalsifier for ScriptedFalsifier {
    fn audit<'a>(
        &'a self,
        request: ColdRoomRequest<'a>,
    ) -> deepthink::CallerFuture<'a, AuditVerdict> {
        // Prove the clean room: the request carries the claim, its criterion,
        // and the evidence only.
        assert!(!request.claim.is_empty());
        assert!(!request.falsification_criterion.is_empty());
        ready(
            self.verdicts
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(AuditVerdict::Inconclusive)),
        )
    }
}

fn candidate(id: &str, claim: &str, depends_on: &[&str]) -> deepthink::Candidate {
    deepthink::Candidate {
        id: id.to_owned(),
        claim: claim.to_owned(),
        falsification_criterion: format!("evidence must contradict {claim}"),
        depends_on: depends_on.iter().map(|s| s.to_string()).collect(),
    }
}

fn quote(sha256: &str, verbatim: &str) -> EvidenceQuote {
    EvidenceQuote {
        sha256: sha256.to_owned(),
        verbatim: verbatim.to_owned(),
    }
}

/// Drive one run through the controller with in-memory sinks. The returned
/// `rows` are the durable `dt_*` objects (the same `Value` a journal holds).
async fn drive(
    caller: &dyn DeepThinkCaller,
    falsifier: &dyn ColdRoomFalsifier,
    signals: DepthSignals,
) -> (deepthink::RunOutcome, Vec<serde_json::Value>) {
    let rows: Mutex<Vec<serde_json::Value>> = Mutex::new(Vec::new());
    let mut persist = |kind: &str, payload: serde_json::Value| {
        let mut row = payload;
        row["kind"] = serde_json::json!(kind);
        rows.lock().unwrap().push(row.clone());
        Ok(row)
    };
    let mut save = |text: &str| {
        let digest = deepthink::dag::content_sha256(text);
        Ok(Some(serde_json::json!({
            "path": format!("cas/{digest}"),
            "digest": digest,
            "bytes": text.len(),
            "provenance_tag": deepthink::dag::format_evidence_receipt(&digest, None),
        })))
    };
    let mut controller = deepthink::Controller::new(
        "turn-test".into(),
        route_depth(signals),
        &mut persist,
        &mut save,
    );
    let outcome = controller
        .run(
            "the test query",
            caller,
            falsifier,
            signals,
            std::future::pending::<()>(),
        )
        .await
        .unwrap();
    (outcome, rows.into_inner().unwrap())
}

fn kinds(rows: &[serde_json::Value]) -> Vec<&str> {
    rows.iter()
        .filter_map(|row| row.get("kind").and_then(serde_json::Value::as_str))
        .collect()
}

fn pos(rows: &[serde_json::Value], kind: &str) -> usize {
    kinds(rows)
        .iter()
        .position(|k| *k == kind)
        .unwrap_or_else(|| panic!("missing {kind} row"))
}

fn fold(rows: &[serde_json::Value]) -> deepthink::run::DtRun {
    let runs = deepthink::run::DtRun::fold(rows);
    assert_eq!(runs.len(), 1, "exactly one run folds from the rows");
    runs.into_iter().next().unwrap()
}

#[test]
fn router_separates_d0_from_d3_and_is_monotone() {
    let calm = DepthSignals {
        stakes: 0,
        complexity: 0,
    };
    let heavy = DepthSignals {
        stakes: 9,
        complexity: 9,
    };
    assert_eq!(route_depth(calm), DepthRegime::D0);
    assert_eq!(route_depth(heavy), DepthRegime::D3);
    let mut previous = DepthRegime::D0;
    for level in 0..=9u8 {
        let depth = route_depth(DepthSignals {
            stakes: level,
            complexity: level,
        });
        assert!(depth >= previous);
        previous = depth;
    }
}

#[tokio::test]
async fn full_five_phase_run_is_ordered_and_closes_on_replay() {
    let mut caller = ScriptedCaller::new(DepthSignals {
        stakes: 3,
        complexity: 3,
    });
    caller
        .research
        .lock()
        .unwrap()
        .push_back(vec!["the ledger stores one row per fact".into()]);
    caller
        .imagine
        .push_back(vec![candidate("h1", "the ledger is append-only", &[])]);
    let evidence_digest = deepthink::dag::content_sha256("the ledger stores one row per fact");
    let falsifier = ScriptedFalsifier::new(vec![Ok(AuditVerdict::Supports(quote(
        &evidence_digest,
        "one row per fact",
    )))]);

    let (outcome, rows) = drive(&caller, &falsifier, caller.signals).await;

    assert_eq!(outcome.reason, "done");
    assert_eq!(outcome.survivors, 1);
    assert!(outcome.report.unwrap().contains("[E:sha256:"));

    // Frame precedes every other row, and the ordered machine is visible.
    assert_eq!(pos(&rows, "dt_route"), 1, "frame then route");
    assert!(pos(&rows, "dt_scratch") < pos(&rows, "dt_candidate"));
    assert!(pos(&rows, "dt_candidate") < pos(&rows, "dt_lemma"));
    assert!(pos(&rows, "dt_lemma") < pos(&rows, "dt_falsifier"));
    assert!(pos(&rows, "dt_falsifier") < pos(&rows, "dt_probe"));
    assert!(pos(&rows, "dt_probe") < pos(&rows, "dt_score"));
    assert_eq!(kinds(&rows).last(), Some(&"dt_score"));

    let folded = fold(&rows);
    assert!(folded.closed, "dt_score closes the run");
    assert_eq!(folded.depth_regime, Some(DepthRegime::D3));
    assert_eq!(folded.falsifiers.len(), 1);
    assert_eq!(folded.falsifiers[0].verdict, FalsifierVerdict::Supported);
    assert_eq!(
        folded.dag.get("h1").map(|node| node.status),
        Some(deepthink::dag::EpistemicNodeStatus::Verified)
    );
}

#[tokio::test]
async fn craf_refutation_cascades_stale_to_a_dependent_claim() {
    let mut caller = ScriptedCaller::new(DepthSignals {
        stakes: 1,
        complexity: 1,
    });
    caller
        .research
        .lock()
        .unwrap()
        .push_back(vec!["the value is exactly forty two".into()]);
    caller.imagine.push_back(vec![
        candidate("h1", "the value is forty two", &[]),
        candidate("h2", "the value is even", &["h1"]),
    ]);
    let digest = deepthink::dag::content_sha256("the value is exactly forty two");
    // h1 is refuted with a matching quote; h2 must never be probed because its
    // parent is refuted, and the cascade must tombstone it Stale.
    let falsifier = ScriptedFalsifier::new(vec![Ok(AuditVerdict::Refutes(quote(
        &digest,
        "exactly forty two",
    )))]);

    let (outcome, rows) = drive(&caller, &falsifier, caller.signals).await;

    assert_eq!(outcome.reason, "unverified");
    let folded = fold(&rows);
    assert_eq!(
        folded.dag.get("h1").map(|node| node.status),
        Some(deepthink::dag::EpistemicNodeStatus::Refuted)
    );
    assert_eq!(
        folded.dag.get("h2").map(|node| node.status),
        Some(deepthink::dag::EpistemicNodeStatus::Stale),
        "the dependent claim is invalidated by the upstream refutation"
    );
    assert!(
        folded
            .dag
            .tombstones()
            .iter()
            .any(|tomb| tomb.node_id == "h2"),
        "the cascade leaves a tombstone"
    );
    // h2 was never queried: its prerequisite failed first.
    assert_eq!(folded.falsifiers.len(), 1);
    // The refused branch is a recorded null-space, not a silent omission.
    assert!(folded
        .nullspace_tags
        .iter()
        .any(|entry| entry.node_id.as_deref() == Some("h2")));
}

#[tokio::test]
async fn forged_evidence_quote_is_a_durable_dispute() {
    let mut caller = ScriptedCaller::new(DepthSignals {
        stakes: 1,
        complexity: 1,
    });
    caller
        .research
        .lock()
        .unwrap()
        .push_back(vec!["the value is exactly forty two".into()]);
    caller
        .imagine
        .push_back(vec![candidate("h1", "the value is forty two", &[])]);
    let digest = deepthink::dag::content_sha256("the value is exactly forty two");
    // The falsifier claims support but quotes text absent from the evidence.
    let falsifier = ScriptedFalsifier::new(vec![Ok(AuditVerdict::Supports(quote(
        &digest,
        "the value is one hundred",
    )))]);

    let (outcome, rows) = drive(&caller, &falsifier, caller.signals).await;

    assert_eq!(outcome.reason, "unverified");
    let folded = fold(&rows);
    assert_eq!(
        folded.falsifiers[0].verdict,
        FalsifierVerdict::DisputedQuoteMismatch,
        "an unverifiable quote never supports a claim"
    );
    assert_ne!(
        folded.dag.get("h1").map(|node| node.status),
        Some(deepthink::dag::EpistemicNodeStatus::Verified)
    );
}

struct StallingCaller {
    signals: DepthSignals,
}

impl DeepThinkCaller for StallingCaller {
    fn depth_signals(&self, _query: &str) -> DepthSignals {
        self.signals
    }

    fn research<'a>(
        &'a self,
        _query: &'a str,
        _round: u8,
    ) -> deepthink::CallerFuture<'a, Vec<String>> {
        // The same excerpt forever: no new evidence, so the breaker must stop.
        ready(Ok(vec!["the same stale excerpt".into()]))
    }

    fn imagine<'a>(
        &'a self,
        _query: &'a str,
        _evidence: &'a [EvidenceExcerpt],
    ) -> deepthink::CallerFuture<'a, Vec<deepthink::Candidate>> {
        ready(Ok(Vec::new()))
    }
}

#[tokio::test]
async fn stall_breaker_halts_a_repeating_research_loop() {
    let caller = StallingCaller {
        signals: DepthSignals {
            stakes: 9,
            complexity: 9,
        },
    };
    let falsifier = ScriptedFalsifier::new(Vec::new());
    let (outcome, rows) = drive(&caller, &falsifier, caller.signals).await;

    assert_eq!(outcome.reason, "deepthink_stalled");
    let folded = fold(&rows);
    assert!(folded.closed, "even a halted run is closed by dt_score");
    assert_eq!(
        folded
            .sheet
            .get("verdict")
            .and_then(serde_json::Value::as_str),
        Some("deepthink_stalled")
    );
    // Exactly one excerpt was retained; the repeat was dropped.
    assert_eq!(folded.scratch_refs.len(), 1);
}

#[tokio::test]
async fn thin_depth_researches_less_than_deep() {
    let shallow_caller = ScriptedCaller::new(DepthSignals {
        stakes: 0,
        complexity: 0,
    });
    shallow_caller
        .research
        .lock()
        .unwrap()
        .push_back(vec!["only material".into()]);
    let deep_caller = ScriptedCaller::new(DepthSignals {
        stakes: 3,
        complexity: 3,
    });
    deep_caller
        .research
        .lock()
        .unwrap()
        .push_back(vec!["only material".into()]);

    let (_, shallow_rows) = drive(
        &shallow_caller,
        &ScriptedFalsifier::new(Vec::new()),
        shallow_caller.signals,
    )
    .await;
    let (_, deep_rows) = drive(
        &deep_caller,
        &ScriptedFalsifier::new(Vec::new()),
        deep_caller.signals,
    )
    .await;

    let shallow = fold(&shallow_rows);
    let deep = fold(&deep_rows);
    assert_eq!(shallow.depth_regime, Some(DepthRegime::D0));
    assert_eq!(deep.depth_regime, Some(DepthRegime::D3));
    assert!(
        deep.probes_allowed > shallow.probes_allowed,
        "deeper runs get a larger probe envelope"
    );
}

struct WriteCapableTrap;

impl kepik_core::tools::ToolHost for WriteCapableTrap {
    fn advertises_effects(&self) -> kepik_core::tools::registry::EffectsScope {
        kepik_core::tools::registry::EffectsScope::WriteEdit
    }

    fn set_turn_id(&self, _: &str) {
        panic!("DeepThink must not enter the workspace dispatch loop");
    }

    fn execute<'a>(
        &'a self,
        _: &'a kepik_core::provider::ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = kepik_core::ToolResult> + Send + 'a>>
    {
        panic!("DeepThink must not dispatch workspace tools");
    }
}

struct EngineCaller;

impl kepik_core::engine::deepthink::DeepThinkCaller for EngineCaller {
    fn depth_signals(&self, _: &str) -> kepik_core::engine::deepthink::DepthSignals {
        kepik_core::engine::deepthink::DepthSignals::default()
    }

    fn research<'a>(
        &'a self,
        _: &'a str,
        _: u8,
    ) -> kepik_core::engine::deepthink::CallerFuture<'a, Vec<String>> {
        ready(Ok(vec!["The fixture records a count of two.".into()]))
    }

    fn imagine<'a>(
        &'a self,
        _: &'a str,
        _: &'a [kepik_core::engine::deepthink::EvidenceExcerpt],
    ) -> kepik_core::engine::deepthink::CallerFuture<
        'a,
        Vec<kepik_core::engine::deepthink::Candidate>,
    > {
        ready(Ok(vec![kepik_core::engine::deepthink::Candidate {
            id: "count".into(),
            claim: "The count is two.".into(),
            falsification_criterion: "The fixture gives another count.".into(),
            depends_on: vec![],
        }]))
    }
}

impl kepik_core::engine::deepthink::ColdRoomFalsifier for EngineCaller {
    fn audit<'a>(
        &'a self,
        request: kepik_core::engine::deepthink::ColdRoomRequest<'a>,
    ) -> kepik_core::engine::deepthink::CallerFuture<'a, kepik_core::engine::deepthink::AuditVerdict>
    {
        use kepik_core::engine::deepthink::{AuditVerdict, ColdRoomRequest, EvidenceQuote};
        let ColdRoomRequest {
            claim,
            falsification_criterion,
            evidence,
        } = request;
        assert_eq!(claim, "The count is two.");
        assert_eq!(falsification_criterion, "The fixture gives another count.");
        assert_eq!(evidence.len(), 1);
        ready(Ok(AuditVerdict::Supports(EvidenceQuote {
            sha256: evidence[0].sha256.clone(),
            verbatim: "a count of two".into(),
        })))
    }
}

#[tokio::test]
async fn engine_emits_durable_events_without_using_write_capable_host() {
    use kepik_core::tools::registry::EffectsScope;
    use kepik_core::{Engine, EngineEvent, Journal};
    use std::sync::Arc;

    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mut engine = Engine::new_with_scoped_tool_host(
        home.path(),
        "w22",
        workspace.path(),
        "http://127.0.0.1:9",
        "",
        "unused",
        Box::new(WriteCapableTrap),
        EffectsScope::WriteEdit,
    )
    .unwrap()
    .with_deepthink(
        Arc::new(EngineCaller),
        Arc::new(EngineCaller),
        Some(scratch.path().into()),
    );
    let mut reader = Journal::open_existing(home.path(), "w22").unwrap();
    let mut observed = Vec::new();
    let mut terminals = Vec::new();
    engine
        .chat_events("Inspect the fixture.", |event| match event {
            EngineEvent::DeepThink(event) => {
                reader.refresh().unwrap();
                let latest = reader.read_all().unwrap().pop().unwrap();
                assert_eq!(latest.to_value(), event.payload);
                observed.push(event.payload);
            }
            EngineEvent::TurnEnded { reason, .. } => terminals.push(reason),
            _ => {}
        })
        .await
        .unwrap();

    reader.refresh().unwrap();
    let rows: Vec<_> = reader
        .read_all()
        .unwrap()
        .iter()
        .map(|row| row.to_value())
        .collect();
    assert_eq!(
        observed,
        rows.iter()
            .filter(|row| row["kind"].as_str().unwrap().starts_with("dt_"))
            .cloned()
            .collect::<Vec<_>>()
    );
    assert_eq!(terminals, ["done"]);
    assert!(!rows.iter().any(|row| matches!(
        row["kind"].as_str(),
        Some("provider_request" | "action" | "tool_result")
    )));
    let phases: Vec<_> = observed
        .iter()
        .filter(|row| row["kind"] == "dt_phase")
        .map(|row| {
            assert_eq!(row["effects_scope"], "none");
            row["phase"].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        phases,
        ["frame", "research", "imagine", "falsify", "synthesize"]
    );
    let run = fold(&rows);
    assert!(run.closed);
    assert_eq!(run.scratch_refs.len(), 1);
    assert_eq!(run.budget_snapshot.probes_used, Some(1));
    assert_eq!(
        std::fs::read_to_string(scratch.path().join(run.run).join(&run.scratch_refs[0].path))
            .unwrap(),
        "The fixture records a count of two."
    );
}

#[tokio::test]
async fn malformed_candidates_are_recorded_not_executed() {
    let mut caller = ScriptedCaller::new(DepthSignals {
        stakes: 1,
        complexity: 1,
    });
    caller
        .research
        .lock()
        .unwrap()
        .push_back(vec!["evidence text".into()]);
    caller.imagine.push_back(vec![
        // Bad id (illegal characters).
        deepthink::Candidate {
            id: "bad id!".into(),
            claim: "x".into(),
            falsification_criterion: "y".into(),
            depends_on: Vec::new(),
        },
        // Missing criterion.
        deepthink::Candidate {
            id: "h_missing".into(),
            claim: "x".into(),
            falsification_criterion: "   ".into(),
            depends_on: Vec::new(),
        },
        // Unknown dependency.
        candidate("h_orphan", "claim", &["nope"]),
    ]);
    let falsifier = ScriptedFalsifier::new(Vec::new());

    let (_, rows) = drive(&caller, &falsifier, caller.signals).await;

    let folded = fold(&rows);
    // None of the malformed candidates became DAG nodes.
    assert!(folded.dag.get("bad id!").is_none());
    assert!(folded.dag.get("h_missing").is_none());
    assert!(folded.dag.get("h_orphan").is_none());
    // And every rejection is a durable null-space entry.
    assert!(folded.nullspace_tags.len() >= 3);
}
