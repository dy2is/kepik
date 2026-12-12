//! CRAF and MPIPP boundary and journal-replay regressions.

// The production APIs are tested through kepik-core. The source import exposes
// the crate-private journal fold so we can verify replay of those public rows.
#[path = "../src/engine/deepthink/mod.rs"]
mod deepthink;

use kepik_core::engine::deepthink::dag::{
    content_sha256, DagError, EpistemicDag, EpistemicNodeStatus, EpistemicNodeType,
    NewEpistemicNode,
};
use kepik_core::engine::deepthink::falsifier::{
    ColdRoomPacket, ColdRoomPacketError, MetamorphicProbe, MetamorphicVerdict, ProbeFinding,
    MPIPP_SIMILARITY_THRESHOLD,
};
use kepik_core::engine::deepthink::{
    AuditVerdict, ColdRoomRequest, EvidenceExcerpt, EvidenceQuote, FalsifierVerdict,
};
use serde_json::{json, Value};

const EXCERPT: &str = "  Café: \"ready\".\r\n";
const SHA256: &str = "6db08b03ce5b9156ccb9e7a890e12d674c3881fb689a578b223842707a95f2c3";

fn excerpt(text: &str) -> EvidenceExcerpt {
    EvidenceExcerpt {
        sha256: content_sha256(text),
        text: text.into(),
    }
}

#[test]
fn cold_room_packet_serializes_only_the_claim_and_exact_source_excerpts() {
    let conversation = json!({
        "messages": [{"role": "user", "content": "prior user turn"}],
        "prior_rationale": "earlier assistant rationale",
        "claim": "The café is not ready.",
    });
    let claim = conversation["claim"].as_str().unwrap();
    let evidence = [EvidenceExcerpt {
        sha256: SHA256.into(),
        text: EXCERPT.into(),
    }];
    let request = ColdRoomRequest {
        claim,
        falsification_criterion: "Do not leak this internal criterion.",
        evidence: &evidence,
    };
    let packet = request.packet().unwrap();
    assert_eq!(packet.claim(), claim);
    assert_eq!(packet.evidence(), evidence);
    assert_eq!(
        serde_json::to_value(packet).unwrap(),
        json!({
            "claim": claim,
            "evidence": [{"text": EXCERPT, "sha256": SHA256}],
        })
    );
}

#[test]
fn cold_room_packet_fails_closed_on_missing_or_nonverbatim_evidence() {
    let evidence = [excerpt(EXCERPT)];
    assert_eq!(
        ColdRoomPacket::new(" ", &evidence),
        Err(ColdRoomPacketError::BlankClaim)
    );
    assert_eq!(
        ColdRoomPacket::new("claim", &[]),
        Err(ColdRoomPacketError::NoEvidence)
    );
    assert_eq!(
        ColdRoomPacket::new("claim", &[excerpt(" \r\n")]),
        Err(ColdRoomPacketError::BlankEvidence { index: 0 })
    );
    for bad in [
        EvidenceExcerpt {
            text: EXCERPT.trim().into(),
            sha256: SHA256.into(),
        },
        EvidenceExcerpt {
            text: EXCERPT.replace("é", "e\u{301}"),
            sha256: SHA256.into(),
        },
        EvidenceExcerpt {
            text: EXCERPT.replace("\r\n", "\n"),
            sha256: SHA256.into(),
        },
        EvidenceExcerpt {
            text: EXCERPT.into(),
            sha256: SHA256[..16].into(),
        },
    ] {
        assert_eq!(
            ColdRoomPacket::new("claim", &[evidence[0].clone(), bad]),
            Err(ColdRoomPacketError::DigestMismatch { index: 1 })
        );
    }
}

#[test]
fn cold_room_quote_must_match_the_source_identified_by_its_digest() {
    let evidence = [excerpt(EXCERPT), excerpt("The shop is closed.")];
    let packet = ColdRoomPacket::new("The café is not ready.", &evidence).unwrap();
    for verbatim in ["The shop is closed.", "OK", "  "] {
        let result = packet.adjudicate(Ok(AuditVerdict::Refutes(EvidenceQuote {
            sha256: SHA256.into(),
            verbatim: verbatim.into(),
        })));
        assert_eq!(result.verdict(), FalsifierVerdict::DisputedQuoteMismatch);
        assert_eq!(result.quote_matched(), Some(false));
        assert_eq!(result.digest(), None);
        assert!(result.disqualification().is_none());
    }
    let failed = packet.adjudicate(Err("private transport detail".into()));
    assert_eq!(failed.verdict(), FalsifierVerdict::Inconclusive);
    assert_eq!(failed.quote_matched(), None);
    assert!(!failed.reason().contains("private transport detail"));
    assert!(failed.disqualification().is_none());
}

#[test]
fn mpipp_uses_unit_cost_normalized_levenshtein() {
    let cases = [
        ("same", "same", 0, 1.0, MetamorphicVerdict::Invariant),
        (
            "kitten",
            "sitting",
            3,
            4.0 / 7.0,
            MetamorphicVerdict::Invariant,
        ),
        ("rises", "risen", 1, 0.8, MetamorphicVerdict::Invariant),
        ("", "", 0, 1.0, MetamorphicVerdict::Invariant),
        ("🦔", "", 1, 0.0, MetamorphicVerdict::Sensitive),
        ("é🦔", "é🐢", 1, 0.5, MetamorphicVerdict::Invariant),
        ("é", "e\u{301}", 2, 0.0, MetamorphicVerdict::Sensitive),
    ];
    for (e0, e1, distance, similarity, verdict) in cases {
        for (left, right) in [(e0, e1), (e1, e0)] {
            let result = MetamorphicProbe::compare("claim", left, right, ProbeFinding::Unconfirmed);
            assert_eq!(result.distance(), distance, "{left:?} vs {right:?}");
            assert_eq!(result.similarity(), similarity);
            assert_eq!(result.verdict(), verdict);
            assert!(result.disqualification().is_none());
        }
    }
}

#[test]
fn mpipp_threshold_is_strict_and_low_similarity_is_not_a_refutation() {
    let compare =
        |e0, e1| MetamorphicProbe::compare("claim", e0, e1, ProbeFinding::ContradictionConfirmed);
    let at_threshold = compare("aaaaaaabbbbbbbbbbbbb", "aaaaaaaccccccccccccc");
    assert_eq!(at_threshold.distance(), 13);
    assert_eq!(at_threshold.similarity(), MPIPP_SIMILARITY_THRESHOLD);
    assert_eq!(at_threshold.verdict(), MetamorphicVerdict::Invariant);
    let below = compare("aaaaaabbbbbbbbbbbbbb", "aaaaaacccccccccccccc");
    assert_eq!(below.similarity(), 0.3);
    assert_eq!(below.verdict(), MetamorphicVerdict::Falsified);
    let no_corroboration =
        MetamorphicProbe::compare("claim", "there is gas", "empty", ProbeFinding::Unconfirmed);
    assert!(no_corroboration.similarity() < MPIPP_SIMILARITY_THRESHOLD);
    assert_eq!(no_corroboration.verdict(), MetamorphicVerdict::Sensitive);
    assert!(no_corroboration.disqualification().is_none());
    assert_eq!(
        compare("empty", " \t").verdict(),
        MetamorphicVerdict::Sensitive
    );
    assert!(compare("empty", "").disqualification().is_none());
}

#[test]
fn mpipp_flips_only_the_requested_byte_span() {
    let e0 = "Café: sealed; backup: sealed.";
    let start = e0.find("sealed").unwrap();
    let span = start..start + "sealed".len();
    assert_eq!(
        MetamorphicProbe::flip_premise(e0, span.clone(), "open").as_deref(),
        Some("Café: open; backup: sealed.")
    );
    assert_eq!(
        MetamorphicProbe::flip_premise(e0, span.clone(), "sealed"),
        None
    );
    assert_eq!(MetamorphicProbe::flip_premise(e0, span, " \t"), None);
    assert_eq!(MetamorphicProbe::flip_premise(e0, 4..5, "open"), None);
    assert_eq!(
        MetamorphicProbe::flip_premise(e0, e0.len()..e0.len() + 1, "open"),
        None
    );
}

const ROOT_CLAIM: &str = "The café is not ready.";
const GRAPH: [(&str, &str, &[&str]); 6] = [
    ("p", ROOT_CLAIM, &[]),
    ("d1", "First dependent", &["p"]),
    ("d2", "Second dependent", &["p"]),
    ("join", "Shared dependent", &["d1", "d2"]),
    ("independent", "Separate premise", &[]),
    ("independent_leaf", "Separate dependent", &["independent"]),
];

fn fixture() -> (EpistemicDag, Vec<Value>) {
    let mut dag = EpistemicDag::new();
    let mut rows = Vec::new();
    for (index, (id, claim, deps)) in GRAPH.into_iter().enumerate() {
        let n = index as u64 + 1;
        let (node_type, name) = if deps.is_empty() {
            (EpistemicNodeType::Premise, "premise")
        } else {
            (EpistemicNodeType::DerivedClaim, "derived_claim")
        };
        dag.insert_node(NewEpistemicNode {
            node_id: id.into(),
            node_type,
            status: EpistemicNodeStatus::Verified,
            content: claim.into(),
            content_digest: String::new(),
            dependencies: deps.iter().map(|d| (*d).into()).collect(),
            created_at_ev: n,
            last_verified_at_ts: 1.0,
            epistemic_half_life_s: None,
            source_path: None,
            source_digest: None,
        })
        .unwrap();
        rows.push(json!({
            "kind": "dt_lemma", "action": "propose", "run": "r", "n": n, "ts": 1.0,
            "id": id, "node_type": name, "statement": claim, "depends_on": deps,
            "status": "verified",
        }));
    }
    (dag, rows)
}

fn assert_cascade_and_replay(
    disqualification: &kepik_core::engine::deepthink::falsifier::Disqualification<'_>,
    origin: &str,
    digest: Option<&str>,
) {
    let (mut dag, mut rows) = fixture();
    let initial = dag.clone();
    assert_eq!(
        disqualification
            .record(&mut dag, "missing", "probe")
            .unwrap_err(),
        DagError::NodeNotFound("missing".into())
    );
    assert_eq!(
        disqualification
            .record(&mut dag, "independent", "probe")
            .unwrap_err(),
        DagError::ClaimMismatch("independent".into())
    );
    assert_eq!(dag, initial);

    let recorded = disqualification.record(&mut dag, "p", "probe").unwrap();
    assert_eq!(recorded.affected, ["p", "d1", "d2", "join"]);
    assert_eq!(dag.tombstones().len(), 4);
    for (index, (id, tombstone)) in recorded.affected.iter().zip(dag.tombstones()).enumerate() {
        let expected = if index == 0 {
            EpistemicNodeStatus::Refuted
        } else {
            EpistemicNodeStatus::Stale
        };
        assert_eq!(tombstone.node_id, *id);
        assert_eq!(tombstone.previous_status, EpistemicNodeStatus::Verified);
        assert_eq!(tombstone.new_status, expected);
        assert_eq!(tombstone.root_cause, "p");
        let node = dag.get(id).unwrap();
        assert_eq!(node.status, expected);
        assert_eq!(node.basis_digest, initial.get(id).unwrap().basis_digest);
    }
    for id in ["independent", "independent_leaf"] {
        assert_eq!(dag.get(id), initial.get(id));
    }

    let with_entry = |(kind, mut row): (&str, Value), n: usize| {
        row["kind"] = json!(kind);
        row["run"] = json!("r");
        row["n"] = json!(n);
        row["ts"] = json!(2.0);
        row
    };
    let offset = rows.len() + 1;
    rows.extend(
        recorded
            .rows
            .into_iter()
            .enumerate()
            .map(|(i, row)| with_entry(row, offset + i)),
    );
    assert_eq!(rows[offset - 1]["origin"], origin);
    assert_eq!(
        rows[offset - 1]["evidence_digests"],
        json!(digest.into_iter().collect::<Vec<_>>())
    );
    assert_eq!(
        rows[offset - 1]["quote_matched"],
        json!(digest.map(|_| true))
    );
    assert_eq!(rows[offset]["accepted"], false);
    assert!(!serde_json::to_string(&rows[offset - 1..])
        .unwrap()
        .contains("Café"));

    // The authoritative first row must replay the cascade even if publication
    // is interrupted before the probe, critique, and nullspace summaries.
    let partial = deepthink::run::DtRun::fold(&rows[..offset]).pop().unwrap();
    let folded = deepthink::run::DtRun::fold(&rows).pop().unwrap();
    let expected_dag = serde_json::to_value(dag).unwrap();
    assert_eq!(serde_json::to_value(partial.dag).unwrap(), expected_dag);
    assert_eq!(serde_json::to_value(folded.dag).unwrap(), expected_dag);
    assert_eq!(folded.falsifiers.len(), 1);
    assert_eq!(folded.nullspace_tags.len(), 1);
    assert_eq!(folded.nullspace_tags[0].tag, "<nullspace>");
    assert_eq!(folded.nullspace_tags[0].node_id.as_deref(), Some("p"));
    assert!(folded.nullspace_tags[0].reason.starts_with("DEAD: "));
    assert_eq!(folded.critiques[0]["kills_branch"], true);
    assert_eq!(folded.critiques[0]["note"], folded.nullspace_tags[0].reason);
}

#[test]
fn craf_refutation_cascades_across_a_diamond_and_replays() {
    let evidence = [excerpt(EXCERPT)];
    let packet = ColdRoomPacket::new(ROOT_CLAIM, &evidence).unwrap();
    let result = packet.adjudicate(Ok(AuditVerdict::Refutes(EvidenceQuote {
        sha256: SHA256.into(),
        verbatim: "\"ready\"".into(),
    })));
    assert_eq!(result.verdict(), FalsifierVerdict::Refuted);
    assert_eq!(result.digest(), Some(SHA256));
    assert_cascade_and_replay(&result.disqualification().unwrap(), "craf", Some(SHA256));
}

#[test]
fn mpipp_confirmed_counterexample_uses_the_same_cascade_without_a_craf_quote() {
    let e0 = "closed";
    let e1 = MetamorphicProbe::flip_premise(e0, 0..e0.len(), "ready").unwrap();
    let result =
        MetamorphicProbe::compare(ROOT_CLAIM, e0, &e1, ProbeFinding::ContradictionConfirmed);
    assert!(result.similarity() < MPIPP_SIMILARITY_THRESHOLD);
    assert_eq!(result.verdict(), MetamorphicVerdict::Falsified);
    assert_cascade_and_replay(&result.disqualification().unwrap(), "mpipp", None);
}
