//! Exercises the real controller and crate-private fold with hermetic callers.
#[path = "../src/engine/deepthink/mod.rs"]
mod deepthink;

use deepthink::dag::{content_sha256, EpistemicNodeStatus::*};
use deepthink::falsifier::ProbeFinding;
use deepthink::run::DtRun;
use deepthink::{
    route_depth, AuditVerdict, CallerFuture, Candidate, ColdRoomFalsifier, ColdRoomRequest,
    Controller, DeepThinkCaller, DepthSignals, EvidenceExcerpt, EvidenceQuote, FalsifierVerdict,
    MetamorphicObservation, MetamorphicRequest, PremiseFlip, RunOutcome,
};
use serde_json::{json, Value};

const SOURCE: &str = "  Café: blue is in stock; red is sold out.\r\n";
const QUERY: &str = "Query marker: compare this with my earlier conversation.";
const CRITERION: &str = "Internal criterion: check the stock list.";
const A: &str = "Blue is in stock.";
const B: &str = "Red is in stock.";
const C: &str = "Red can ship today.";

fn candidate(id: &str, claim: &str, depends_on: &[&str]) -> Candidate {
    Candidate {
        id: id.into(),
        claim: claim.into(),
        falsification_criterion: CRITERION.into(),
        depends_on: depends_on.iter().map(|id| (*id).into()).collect(),
    }
}

fn ready<T: Send + 'static>(value: Result<T, String>) -> CallerFuture<'static, T> {
    Box::pin(async move { value })
}

#[derive(Clone, Copy)]
enum Probe {
    Skip,
    Sensitive,
    Confirmed,
    Invariant,
    InvalidFlip,
    Error,
}

impl DeepThinkCaller for Fixture {
    fn depth_signals(&self, _: &str) -> DepthSignals {
        DepthSignals {
            stakes: self.depth,
            complexity: 0,
        }
    }

    fn research<'a>(&'a self, query: &'a str, round: u8) -> CallerFuture<'a, Vec<String>> {
        assert_eq!(query, QUERY);
        ready(Ok(if round == 0 {
            vec!["Unrelated source.".into(), SOURCE.into()]
        } else {
            vec![]
        }))
    }

    fn imagine<'a>(
        &'a self,
        _: &'a str,
        _: &'a [EvidenceExcerpt],
    ) -> CallerFuture<'a, Vec<Candidate>> {
        ready(Ok(self.candidates.clone()))
    }

    fn metamorphic_flip(&self, claim: &str, premise: &EvidenceExcerpt) -> Option<PremiseFlip> {
        assert_eq!(claim, A);
        assert_eq!(
            premise.text, SOURCE,
            "use the excerpt matched by CRAF, not the first excerpt"
        );
        assert_eq!(premise.sha256, content_sha256(SOURCE));
        if matches!(self.probe, Probe::Skip) {
            return None;
        }
        let start = SOURCE.find("in stock").unwrap();
        Some(PremiseFlip {
            span: if matches!(self.probe, Probe::InvalidFlip) {
                6..7
            } else {
                start..start + "in stock".len()
            },
            inverted_fact: "sold out".into(),
        })
    }

    fn metamorphic_probe<'a>(
        &'a self,
        request: MetamorphicRequest<'a>,
    ) -> CallerFuture<'a, MetamorphicObservation> {
        let MetamorphicRequest {
            claim,
            premise,
            counterfactual,
        } = request;
        assert_eq!(claim, A);
        assert_eq!(premise.text, SOURCE);
        assert_eq!(
            counterfactual,
            "  Café: blue is sold out; red is sold out.\r\n"
        );
        let (after, finding) = match self.probe {
            Probe::Sensitive => ("unavailable", ProbeFinding::Unconfirmed),
            Probe::Confirmed => ("unavailable", ProbeFinding::ContradictionConfirmed),
            Probe::Invariant => ("stocked", ProbeFinding::Unconfirmed),
            Probe::Error => return ready(Err("private transport detail".into())),
            Probe::Skip | Probe::InvalidFlip => panic!("unexpected probe call"),
        };
        ready(Ok(MetamorphicObservation {
            baseline_readout: "stocked".into(),
            counterfactual_readout: after.into(),
            finding,
        }))
    }
}

struct Fixture {
    depth: u8,
    probe: Probe,
    candidates: Vec<Candidate>,
}

impl ColdRoomFalsifier for Fixture {
    fn audit<'a>(&'a self, request: ColdRoomRequest<'a>) -> CallerFuture<'a, AuditVerdict> {
        let digest = content_sha256(SOURCE);
        assert_eq!(
            serde_json::to_value(request.packet().unwrap()).unwrap(),
            json!({
                "claim": request.claim,
                "evidence": [
                    {"text": "Unrelated source.", "sha256": content_sha256("Unrelated source.")},
                    {"text": SOURCE, "sha256": digest},
                ],
            })
        );
        let quote = |text: &str| EvidenceQuote {
            sha256: digest.clone(),
            verbatim: text.into(),
        };
        let verdict = match request.claim {
            A => AuditVerdict::Supports(quote("blue is in stock")),
            B => AuditVerdict::Refutes(quote("red is sold out")),
            claim => panic!("unexpected audit of {claim}"),
        };
        ready(Ok(verdict))
    }
}

async fn drive(fixture: Fixture) -> (RunOutcome, DtRun, Vec<Value>) {
    let mut rows = Vec::new();
    let mut persist = |kind: &str, mut row: Value| {
        row["kind"] = json!(kind);
        row["n"] = json!(rows.len() + 1);
        row["ts"] = json!(1.25);
        rows.push(row.clone());
        Ok(row)
    };
    let mut save = |_: &str| Ok(None);
    let signals = fixture.depth_signals(QUERY);
    let mut controller = Controller::new(
        "turn-w30".into(),
        route_depth(signals),
        &mut persist,
        &mut save,
    );
    let outcome = controller
        .run(QUERY, &fixture, &fixture, signals, std::future::pending())
        .await
        .unwrap();
    let live = controller.view().clone();
    (outcome, live, rows)
}

fn cold_replay(rows: &[Value], live: &DtRun) -> DtRun {
    let encoded = serde_json::to_vec(rows).unwrap();
    let decoded: Vec<Value> = serde_json::from_slice(&encoded).unwrap();
    let mut runs = DtRun::fold(&decoded);
    assert_eq!(runs.len(), 1);
    let cold = runs.pop().unwrap();
    assert_eq!(
        cold.dag, live.dag,
        "including the complete tombstone history"
    );
    assert_eq!(cold.nullspace_tags, live.nullspace_tags);
    assert_eq!(cold.falsifiers, live.falsifiers);
    assert_eq!(cold.critiques, live.critiques);
    assert_eq!(cold.probes, live.probes);
    assert_eq!(cold.sheet, live.sheet);
    cold
}

fn assert_dead(run: &DtRun, id: &str, origin: &str) {
    let dead: Vec<_> = run
        .nullspace_tags
        .iter()
        .filter(|entry| entry.node_id.as_deref() == Some(id))
        .collect();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].tag, "<nullspace>");
    assert!(dead[0].reason.starts_with("DEAD: "));
    assert!(run.critiques.iter().any(|row| row["cid"] == id
        && row["origin"] == origin
        && row["kills_branch"] == true
        && row["note"] == dead[0].reason));
}

#[tokio::test]
async fn craf_refutation_excludes_a_premise_and_its_dependent_from_synthesis() {
    let (outcome, live, rows) = drive(Fixture {
        depth: 2,
        probe: Probe::Skip,
        candidates: vec![
            candidate("a", A, &[]),
            candidate("b", B, &[]),
            candidate("c", C, &["b"]),
        ],
    })
    .await;
    assert_eq!(
        live.phases,
        ["frame", "research", "imagine", "falsify", "synthesize"]
    );
    assert_eq!(outcome.survivors, 1);
    assert_eq!(
        outcome.report.unwrap(),
        format!("- {A} [E:sha256:{}]", content_sha256(SOURCE))
    );
    let cold = cold_replay(&rows, &live);
    assert_eq!(cold.dag.get("a").unwrap().status, Verified);
    // Preserve the w22/w28 distinction: a direct refutation is Refuted;
    // the dependents of that premise are Stale.
    assert_eq!(cold.dag.get("b").unwrap().status, Refuted);
    assert_eq!(cold.dag.get("c").unwrap().status, Stale);
    assert_eq!(cold.falsifiers.len(), 2);
    assert_eq!(
        cold.dag
            .tombstones()
            .iter()
            .map(|t| (t.node_id.as_str(), t.new_status, t.root_cause.as_str()))
            .collect::<Vec<_>>(),
        [("b", Refuted, "b"), ("c", Stale, "b")]
    );
    assert_dead(&cold, "b", "craf");
}

#[tokio::test]
async fn mpipp_divergence_blocks_promotion_and_replays_the_cascade() {
    for (probe, status, verdict) in [
        (Probe::Sensitive, Stale, FalsifierVerdict::Sensitive),
        (Probe::Confirmed, Refuted, FalsifierVerdict::Refuted),
    ] {
        let (outcome, live, rows) = drive(Fixture {
            depth: 2,
            probe,
            candidates: vec![candidate("a", A, &[]), candidate("c", C, &["a"])],
        })
        .await;
        assert_eq!(outcome.reason, "unverified");
        assert_eq!(outcome.survivors, 0);
        assert!(!outcome.report.unwrap().contains(A));
        let cold = cold_replay(&rows, &live);
        assert_eq!(cold.dag.get("a").unwrap().status, status);
        assert_eq!(cold.dag.get("c").unwrap().status, Stale);
        assert_eq!(cold.falsifiers.len(), 2);
        assert_eq!(cold.falsifiers[0].verdict, FalsifierVerdict::Supported);
        assert_eq!(cold.falsifiers[1].verdict, verdict);
        assert_eq!(cold.falsifiers[1].quote_matched, None);
        assert!(cold.accepted_cids().is_empty());
        assert_dead(&cold, "a", "mpipp");
        assert_eq!(cold.dag.tombstones().len(), 2);
        let mpipp = cold
            .probes
            .iter()
            .find(|row| row["origin"] == "mpipp")
            .unwrap();
        assert!(mpipp["metrics"]["similarity"].as_f64().unwrap() < 0.35);
        assert_eq!(mpipp["metrics"]["premise_sha256"], content_sha256(SOURCE));
        let i = rows
            .iter()
            .position(|row| row["kind"] == "dt_falsifier" && row["origin"] == "mpipp")
            .unwrap();
        let interrupted = DtRun::fold(&rows[..=i]).pop().unwrap();
        assert_eq!(
            interrupted.dag, cold.dag,
            "the first durable verdict already drives the cascade"
        );
    }
}

#[tokio::test]
async fn only_a_completed_probe_or_explicit_opt_out_allows_promotion() {
    for (depth, probe, survivors, used) in [
        (0, Probe::Skip, 1, 1),
        (0, Probe::Sensitive, 0, 1),
        (1, Probe::Invariant, 1, 2),
        (1, Probe::InvalidFlip, 0, 1),
        (1, Probe::Error, 0, 2),
    ] {
        let (outcome, live, rows) = drive(Fixture {
            depth,
            probe,
            candidates: vec![candidate("a", A, &[])],
        })
        .await;
        assert_eq!(outcome.survivors, survivors);
        let cold = cold_replay(&rows, &live);
        assert_eq!(cold.budget_snapshot.probes_used, Some(used));
        assert_eq!(cold.probes_used(), used as usize);
        assert_eq!(cold.nullspace_tags.is_empty(), survivors > 0);
        assert!(!serde_json::to_string(&rows)
            .unwrap()
            .contains("private transport detail"));
    }
}
