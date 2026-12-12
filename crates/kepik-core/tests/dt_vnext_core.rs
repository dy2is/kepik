//! Integration test suite for DeepThink vNext Core Domain & Journal Fold Extensions
//! (Lane 1 — `dt-vnext-core`):
//! - Cryptographic Epistemic Dependency DAG (CED-DAG): Merkle basis digests,
//!   evidence receipts (`[E:sha256:...#line]`), cycle rejection, fan-in caps,
//!   upstream falsification cascading `STALE` tombstones without erasing history,
//!   and epistemic half-life decay on age or source-file digest change.
//! - Pure journal fold (`DtRun::fold`) for vNext telemetry rows (`dt_budget`,
//!   `dt_scratch`, `dt_nullspace`, `dt_route` adaptive depth `D0`–`D3`,
//!   `dt_falsifier` CRAF verdicts, and `dt_lemma` DAG assertions) with
//!   cold-start replay == live run determinism (Invariant I1).
//! - Native journal `inspect_legacy` recognition of all vNext `dt_*` kinds.

// `engine::deepthink` is `pub(crate)` in `kepik-core` while `engine.rs` stays
// untouched across parallel lanes; mirror the `sa_vnext_core.rs` seam so this
// integration test exercises the real module directly.
#[path = "../src/engine/deepthink/mod.rs"]
mod deepthink;

use deepthink::dag::{
    content_sha256, format_evidence_receipt, parse_evidence_receipt, DagError, EpistemicDag,
    EpistemicNodeStatus, EpistemicNodeType, NewEpistemicNode, MAX_DIRECT_PARENTS,
};
use deepthink::run::DtRun;
use deepthink::{
    DepthRegime, DtBudgetRow, DtFalsifierRow, DtNullspaceRow, DtRouteRow, DtScratchRow,
    FalsifierVerdict, DT_KINDS,
};
use kepik_core::{inspect_legacy, Journal};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use tempfile::tempdir;

#[allow(clippy::too_many_arguments)]
fn node_spec(
    id: &str,
    node_type: EpistemicNodeType,
    status: EpistemicNodeStatus,
    content: &str,
    digest: &str,
    deps: &[&str],
    ev: u64,
    ts: f64,
) -> NewEpistemicNode {
    NewEpistemicNode {
        node_id: id.to_owned(),
        node_type,
        status,
        content: content.to_owned(),
        content_digest: digest.to_owned(),
        dependencies: deps.iter().map(|s| (*s).to_owned()).collect(),
        created_at_ev: ev,
        last_verified_at_ts: ts,
        epistemic_half_life_s: None,
        source_path: None,
        source_digest: None,
    }
}

#[test]
fn dag_cascade_invalidates_descendants_on_upstream_falsification() {
    let mut dag = EpistemicDag::new();

    let ev_digest = content_sha256("fn lock() -> bool { true }");
    let receipt = format_evidence_receipt(&ev_digest[..16], Some(42));
    assert!(parse_evidence_receipt(&receipt).is_some());

    // Build a diamond + chain epistemic graph:
    //   e1 (EvidenceReceipt) -> h1 (Hypothesis) -> c1 (DerivedClaim) -> c3 (DerivedClaim)
    //   e1                   -> h2 (Hypothesis) -> c2 (DerivedClaim) -> c3
    //   p_indep (Premise)    -> c_indep (DerivedClaim)  [must remain untouched]
    dag.insert_node(node_spec(
        "e1",
        EpistemicNodeType::EvidenceReceipt,
        EpistemicNodeStatus::Verified,
        "observed mutex behavior",
        &receipt,
        &[],
        1,
        100.0,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "p_indep",
        EpistemicNodeType::Premise,
        EpistemicNodeStatus::Verified,
        "independent invariant",
        "",
        &[],
        2,
        100.0,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "h1",
        EpistemicNodeType::Hypothesis,
        EpistemicNodeStatus::Verified,
        "lock is always acquired",
        "",
        &["e1"],
        3,
        101.0,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "h2",
        EpistemicNodeType::Hypothesis,
        EpistemicNodeStatus::Verified,
        "no contention under burst",
        "",
        &["e1"],
        4,
        101.5,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "c1",
        EpistemicNodeType::DerivedClaim,
        EpistemicNodeStatus::Verified,
        "writes are serialized",
        "",
        &["h1"],
        5,
        102.0,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "c2",
        EpistemicNodeType::DerivedClaim,
        EpistemicNodeStatus::Verified,
        "latency stays bounded",
        "",
        &["h2"],
        6,
        102.5,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "c3",
        EpistemicNodeType::DerivedClaim,
        EpistemicNodeStatus::Verified,
        "safe for production cutover",
        "",
        &["c1", "c2"],
        7,
        103.0,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "c_indep",
        EpistemicNodeType::DerivedClaim,
        EpistemicNodeStatus::Verified,
        "unrelated module compiles",
        "",
        &["p_indep"],
        8,
        103.5,
    ))
    .unwrap();

    // Merkle basis digests bind parent provenance deterministically.
    assert_ne!(
        dag.get("c1").unwrap().basis_digest,
        dag.get("c2").unwrap().basis_digest
    );
    assert_eq!(dag.get("c3").unwrap().basis_digest.len(), 64);

    // Falsify upstream evidence `e1`: all transitive descendants must receive STALE
    // tombstones while `e1` becomes REFUTED and history is preserved intact.
    let affected = dag
        .invalidate_node("e1", EpistemicNodeStatus::Refuted, "counter-probe failed")
        .unwrap();

    assert_eq!(affected, vec!["e1", "h1", "h2", "c1", "c2", "c3"]);
    assert_eq!(dag.len(), 8, "cascading tombstones must never erase nodes");
    assert_eq!(dag.get("e1").unwrap().status, EpistemicNodeStatus::Refuted);
    for descendant in ["h1", "h2", "c1", "c2", "c3"] {
        let node = dag.get(descendant).unwrap();
        assert_eq!(
            node.status,
            EpistemicNodeStatus::Stale,
            "descendant {descendant} must be tombstoned STALE"
        );
        assert!(
            node.invalidation_reason
                .as_deref()
                .unwrap_or("")
                .contains("upstream e1 refuted"),
            "descendant {descendant} must record root-cause provenance"
        );
    }

    // Unrelated branch stays Verified.
    assert_eq!(
        dag.get("p_indep").unwrap().status,
        EpistemicNodeStatus::Verified
    );
    assert_eq!(
        dag.get("c_indep").unwrap().status,
        EpistemicNodeStatus::Verified
    );

    // Tombstone audit trail preserves every transition chronologically.
    assert_eq!(dag.tombstones().len(), 6);
    assert_eq!(dag.tombstones()[0].node_id, "e1");
    assert_eq!(
        dag.tombstones()[0].previous_status,
        EpistemicNodeStatus::Verified
    );
    assert_eq!(dag.tombstones()[0].new_status, EpistemicNodeStatus::Refuted);
    assert_eq!(
        dag.invalidated_frontier(),
        vec!["c1", "c2", "c3", "e1", "h1", "h2"]
    );

    // Adding a new claim depending on a refuted parent must fail closed.
    let err = dag
        .insert_node(node_spec(
            "c_bad",
            EpistemicNodeType::DerivedClaim,
            EpistemicNodeStatus::Verified,
            "built on refuted premise",
            "",
            &["e1"],
            9,
            104.0,
        ))
        .unwrap_err();
    assert_eq!(err, DagError::InvalidDependency("e1".to_owned()));
}

#[test]
fn dag_rejects_cycles_self_loops_and_fan_in_overflow() {
    let mut dag = EpistemicDag::new();

    // Self-loop on insertion is rejected.
    let self_loop = dag
        .insert_node(node_spec(
            "a",
            EpistemicNodeType::DerivedClaim,
            EpistemicNodeStatus::Assumed,
            "self-referential",
            "",
            &["a"],
            1,
            10.0,
        ))
        .unwrap_err();
    assert_eq!(
        self_loop,
        DagError::CycleDetected {
            parent: "a".to_owned(),
            child: "a".to_owned(),
        }
    );

    // Build chain a -> b -> c.
    dag.insert_node(node_spec(
        "a",
        EpistemicNodeType::Premise,
        EpistemicNodeStatus::Verified,
        "A",
        "",
        &[],
        1,
        10.0,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "b",
        EpistemicNodeType::DerivedClaim,
        EpistemicNodeStatus::Verified,
        "B",
        "",
        &["a"],
        2,
        11.0,
    ))
    .unwrap();
    dag.insert_node(node_spec(
        "c",
        EpistemicNodeType::DerivedClaim,
        EpistemicNodeStatus::Verified,
        "C",
        "",
        &["b"],
        3,
        12.0,
    ))
    .unwrap();

    // Introducing edge c -> a closes a 3-cycle and must be rejected.
    let cycle_err = dag.add_dependency("c", "a").unwrap_err();
    assert_eq!(
        cycle_err,
        DagError::CycleDetected {
            parent: "c".to_owned(),
            child: "a".to_owned(),
        }
    );
    assert_eq!(dag.topological_order().unwrap(), vec!["a", "b", "c"]);

    // Fan-in cap (MAX_DIRECT_PARENTS = 5) rejects 6 direct parents.
    let mut parents = BTreeSet::new();
    for idx in 0..=MAX_DIRECT_PARENTS {
        let pid = format!("p{idx}");
        dag.insert_node(node_spec(
            &pid,
            EpistemicNodeType::Premise,
            EpistemicNodeStatus::Verified,
            &pid,
            "",
            &[],
            10 + idx as u64,
            20.0,
        ))
        .unwrap();
        parents.insert(pid);
    }
    let fan_in_err = dag
        .insert_node(NewEpistemicNode {
            node_id: "too_wide".to_owned(),
            node_type: EpistemicNodeType::DerivedClaim,
            status: EpistemicNodeStatus::Verified,
            content: "over fan-in cap".to_owned(),
            content_digest: String::new(),
            dependencies: parents,
            created_at_ev: 99,
            last_verified_at_ts: 25.0,
            epistemic_half_life_s: None,
            source_path: None,
            source_digest: None,
        })
        .unwrap_err();
    assert_eq!(
        fan_in_err,
        DagError::FanInExceeded {
            node_id: "too_wide".to_owned(),
            count: MAX_DIRECT_PARENTS + 1,
            max: MAX_DIRECT_PARENTS,
        }
    );
}

#[test]
fn dag_epistemic_half_life_decay_on_age_and_source_change() {
    let mut dag = EpistemicDag::new();

    // Lemma bound to a source file with a 60-second epistemic half-life.
    dag.insert_node(NewEpistemicNode {
        node_id: "L_file".to_owned(),
        node_type: EpistemicNodeType::Premise,
        status: EpistemicNodeStatus::Verified,
        content: "parser rejects trailing commas".to_owned(),
        content_digest: "[E:sha256:1122334455667788#12]".to_owned(),
        dependencies: BTreeSet::new(),
        created_at_ev: 1,
        last_verified_at_ts: 1_000.0,
        epistemic_half_life_s: Some(60.0),
        source_path: Some("src/parser.rs".to_owned()),
        source_digest: Some("sha256:aaa111".to_owned()),
    })
    .unwrap();

    dag.insert_node(node_spec(
        "C_file",
        EpistemicNodeType::DerivedClaim,
        EpistemicNodeStatus::Verified,
        "config loader is strict",
        "",
        &["L_file"],
        2,
        1_001.0,
    ))
    .unwrap();

    // Before half-life expires: confidence decays smoothly and status stays Verified.
    let conf_half = dag.effective_confidence("L_file", 1.0, 1_030.0).unwrap();
    assert!((conf_half - 0.5_f64.sqrt()).abs() < 1e-9);
    assert!(dag.apply_half_life_decay(1_059.0).is_empty());
    assert_eq!(
        dag.get("L_file").unwrap().status,
        EpistemicNodeStatus::Verified
    );

    // At half-life boundary (t = 1060): lemma decays to Stale and cascades to C_file.
    let decayed = dag.apply_half_life_decay(1_060.0);
    assert_eq!(decayed, vec!["L_file", "C_file"]);
    assert_eq!(
        dag.get("L_file").unwrap().status,
        EpistemicNodeStatus::Stale
    );
    assert_eq!(
        dag.get("C_file").unwrap().status,
        EpistemicNodeStatus::Stale
    );
    let conf_at_hl = dag.effective_confidence("L_file", 1.0, 1_060.0).unwrap();
    assert!((conf_at_hl - 0.5).abs() < 1e-9);

    // Re-verifying refreshes timestamp and digest.
    dag.reverify_node("L_file", 1_070.0, Some("sha256:bbb222".to_owned()))
        .unwrap();
    dag.reverify_node("C_file", 1_070.0, None).unwrap();
    assert_eq!(
        dag.get("L_file").unwrap().status,
        EpistemicNodeStatus::Verified
    );

    // Same source digest is a no-op.
    assert!(dag
        .notify_source_changed("src/parser.rs", "sha256:bbb222")
        .is_empty());

    // Changing the source file's digest immediately decays L_file and cascades to C_file.
    let source_affected = dag.notify_source_changed("src/parser.rs", "sha256:ccc333");
    assert_eq!(source_affected, vec!["L_file", "C_file"]);
    assert_eq!(
        dag.get("L_file").unwrap().status,
        EpistemicNodeStatus::Stale
    );
    assert_eq!(
        dag.get("C_file").unwrap().status,
        EpistemicNodeStatus::Stale
    );
}

#[test]
fn dt_run_fold_preserves_nullspace_and_scratch_refs() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "dt-vnext-replay").unwrap();

    let rows: Vec<(&str, Value)> = vec![
        (
            "dt_route",
            json!({
                "run": "dt-vnext-1",
                "depth": "D1",
                "domain": "architecture",
                "effort": "D1",
                "stakes": "high",
                "probes_allowed": 4,
                "seconds_allowed": 120,
                "criteria": ["provenance", "determinism"]
            }),
        ),
        (
            "dt_phase",
            json!({
                "run": "dt-vnext-1",
                "phase": "frame",
                "task": "Audit cache invalidation",
                "depth": "D1"
            }),
        ),
        (
            "dt_scratch",
            json!({
                "run": "dt-vnext-1",
                "path": "cas/0123456789abcdef",
                "digest": "0123456789abcdef",
                "bytes": 256,
                "note": "raw grep snapshot",
                "provenance_tag": "[E:sha256:0123456789abcdef#18]",
                "node_id": "obs:grep:01234567"
            }),
        ),
        (
            "dt_scratch",
            json!({
                "run": "dt-vnext-1",
                "path": "notes/working-plan.md",
                "digest": "fedcba9876543210",
                "bytes": 512,
                "note": "scratch working note"
            }),
        ),
        (
            "dt_nullspace",
            json!({
                "run": "dt-vnext-1",
                "tag": "<nullspace:rewrite-from-scratch>",
                "branch": "alt-b",
                "reason": "violates incremental workspace constraint",
                "node_id": "h_discarded"
            }),
        ),
        (
            "dt_nullspace",
            json!({
                "run": "dt-vnext-1",
                "tag": "<nullspace:live-prod-probe>",
                "reason": "read-only thinking phase forbids external mutation"
            }),
        ),
        (
            "dt_budget",
            json!({
                "run": "dt-vnext-1",
                "probes_used": 2,
                "probes_allowed": 6,
                "seconds_elapsed": 14,
                "seconds_allowed": 180,
                "tokens_used": 4200,
                "token_cap": 64000,
                "independent_sources": 3,
                "total_sources": 5,
                "quota_note": "within_budget"
            }),
        ),
        (
            "dt_lemma",
            json!({
                "run": "dt-vnext-1",
                "action": "bank",
                "id": "claim:cache-safe",
                "statement": "cache invalidates on version bump",
                "depends_on": ["obs:grep:01234567"],
                "node_type": "derived_claim",
                "status": "verified"
            }),
        ),
        (
            "dt_falsifier",
            json!({
                "run": "dt-vnext-1",
                "falsifier_id": "craf-1",
                "target_node": "obs:grep:01234567",
                "cid": "h1",
                "verdict": "refuted",
                "quote_matched": true,
                "evidence_digests": ["[E:sha256:0123456789abcdef#18]"],
                "reason": "clean-room audit found missing invalidation path"
            }),
        ),
    ];

    let live_events: Vec<Value> = rows
        .into_iter()
        .map(|(kind, fields)| journal.emit(kind, fields).unwrap().to_value())
        .collect();
    let live_runs = DtRun::fold(&live_events);
    drop(journal);

    // Cold-start replay from disk must produce bit-identical state (Invariant I1).
    let replayed_events: Vec<Value> = Journal::open_existing(home.path(), "dt-vnext-replay")
        .unwrap()
        .read_all()
        .unwrap()
        .iter()
        .map(|ev| ev.to_value())
        .collect();
    let cold_runs = DtRun::fold(&replayed_events);

    assert_eq!(live_runs.len(), 1);
    assert_eq!(cold_runs.len(), 1);
    let live = &live_runs[0];
    let cold = &cold_runs[0];

    assert_eq!(live.depth_regime, Some(DepthRegime::D1));
    assert_eq!(live.depth_regime, cold.depth_regime);
    assert_eq!(live.scratch_refs, cold.scratch_refs);
    assert_eq!(live.nullspace_tags, cold.nullspace_tags);
    assert_eq!(live.falsifiers, cold.falsifiers);
    assert_eq!(live.budget_snapshot, cold.budget_snapshot);
    assert_eq!(live.dag, cold.dag);

    // Scratchpad pointers preserved in chronological order.
    assert_eq!(cold.scratch_refs.len(), 2);
    assert_eq!(cold.scratch_refs[0].path, "cas/0123456789abcdef");
    assert_eq!(
        cold.scratch_refs[0].provenance_tag.as_deref(),
        Some("[E:sha256:0123456789abcdef#18]")
    );
    assert_eq!(cold.scratch_refs[1].path, "notes/working-plan.md");
    assert_eq!(cold.scratch_refs[1].bytes, Some(512));

    // `<nullspace>` declarations preserved verbatim.
    assert_eq!(cold.nullspace_tags.len(), 2);
    assert_eq!(
        cold.nullspace_tags[0].tag,
        "<nullspace:rewrite-from-scratch>"
    );
    assert_eq!(cold.nullspace_tags[0].branch.as_deref(), Some("alt-b"));
    assert_eq!(
        cold.nullspace_tags[0].node_id.as_deref(),
        Some("h_discarded")
    );
    assert_eq!(cold.nullspace_tags[1].tag, "<nullspace:live-prod-probe>");

    // Budget snapshot reconstructed accurately.
    assert_eq!(cold.budget_snapshot.probes_used, Some(2));
    assert_eq!(cold.budget_snapshot.probes_allowed, Some(6));
    assert_eq!(cold.budget_snapshot.tokens_used, Some(4200));
    assert_eq!(cold.budget_snapshot.independent_sources, Some(3));
    assert_eq!(cold.budget_snapshot.total_sources, Some(5));
    assert_eq!(cold.probes_allowed, 6);
    assert_eq!(cold.seconds_allowed, 180);

    // CRAF falsifier refuted the scratch evidence node and cascaded STALE to the derived claim.
    assert_eq!(cold.falsifiers.len(), 1);
    assert_eq!(cold.falsifiers[0].verdict, FalsifierVerdict::Refuted);
    assert_eq!(
        cold.dag.get("obs:grep:01234567").unwrap().status,
        EpistemicNodeStatus::Refuted
    );
    assert_eq!(
        cold.dag.get("claim:cache-safe").unwrap().status,
        EpistemicNodeStatus::Stale
    );
}

#[test]
fn adaptive_depth_d0_to_d3_routing_escalates_monotonically_and_craf_fails_closed() {
    let events = vec![
        json!({"n": 1, "ts": 10.0, "kind": "dt_route", "run": "r-depth", "depth": "D0", "domain": "code"}),
        json!({"n": 2, "ts": 11.0, "kind": "dt_phase", "run": "r-depth", "phase": "frame", "depth": "D0"}),
        // Escalation to D2 marks escalated=true.
        json!({"n": 3, "ts": 12.0, "kind": "dt_route", "run": "r-depth", "depth": "D2", "probes_allowed": 5}),
        // Attempted downgrade to D1 must NOT lower the depth regime.
        json!({"n": 4, "ts": 13.0, "kind": "dt_route", "run": "r-depth", "depth": "D1", "probes_allowed": 2}),
        // Final escalation to D3.
        json!({"n": 5, "ts": 14.0, "kind": "dt_route", "run": "r-depth", "depth": "D3", "probes_allowed": 8}),
        // Lemma + dependent claim, then CRAF self-reports `supported` with `quote_matched: false`.
        json!({
            "n": 6, "ts": 15.0, "kind": "dt_lemma", "run": "r-depth",
            "id": "p1", "statement": "premise 1", "status": "verified"
        }),
        json!({
            "n": 7, "ts": 16.0, "kind": "dt_lemma", "run": "r-depth",
            "id": "d1", "statement": "derived 1", "depends_on": ["p1"], "status": "verified"
        }),
        json!({
            "n": 8, "ts": 17.0, "kind": "dt_falsifier", "run": "r-depth",
            "falsifier_id": "craf-quote-check",
            "target_node": "p1",
            "verdict": "supported",
            "quote_matched": false,
            "reason": "quoted span missing from raw evidence"
        }),
    ];

    let runs = DtRun::fold(&events);
    assert_eq!(runs.len(), 1);
    let run = &runs[0];

    assert_eq!(run.depth_regime, Some(DepthRegime::D3));
    assert!(run.escalated);
    assert_eq!(run.probes_allowed, 8);

    // Fail-closed CRAF rule: quote_matched=false overrides `supported` -> DisputedQuoteMismatch
    // and cascades STALE to p1 and d1.
    assert_eq!(run.falsifiers.len(), 1);
    assert_eq!(
        run.falsifiers[0].verdict,
        FalsifierVerdict::DisputedQuoteMismatch
    );
    assert_eq!(
        run.dag.get("p1").unwrap().status,
        EpistemicNodeStatus::Stale
    );
    assert_eq!(
        run.dag.get("d1").unwrap().status,
        EpistemicNodeStatus::Stale
    );
}

#[test]
fn native_journal_recognizes_all_dt_vnext_kinds_and_typed_rows_roundtrip() {
    // Typed serde roundtrip for all vNext rows.
    let route: DtRouteRow = serde_json::from_value(json!({
        "n": 1, "ts": 1.0, "run": "r1", "depth": "D2", "domain": "systems",
        "probes_allowed": 4, "seconds_allowed": 90
    }))
    .unwrap();
    assert_eq!(route.depth.as_deref(), Some("D2"));

    let budget: DtBudgetRow = serde_json::from_value(json!({
        "n": 2, "ts": 2.0, "run": "r1", "probes_used": 1, "probes_allowed": 4,
        "tokens_used": 900, "token_cap": 10000, "independent_sources": 2, "total_sources": 3
    }))
    .unwrap();
    assert_eq!(budget.independent_sources, Some(2));

    let scratch: DtScratchRow = serde_json::from_value(json!({
        "n": 3, "ts": 3.0, "run": "r1", "path": "cas/deadbeef00112233",
        "digest": "deadbeef00112233", "bytes": 128,
        "provenance_tag": "[E:sha256:deadbeef00112233#7]"
    }))
    .unwrap();
    assert_eq!(
        scratch.provenance_tag.as_deref(),
        Some("[E:sha256:deadbeef00112233#7]")
    );

    let nullspace: DtNullspaceRow = serde_json::from_value(json!({
        "n": 4, "ts": 4.0, "run": "r1", "tag": "<nullspace:alt>",
        "branch": "b1", "reason": "dominated", "node_id": "n1"
    }))
    .unwrap();
    assert_eq!(nullspace.reason.as_deref(), Some("dominated"));

    let falsifier: DtFalsifierRow = serde_json::from_value(json!({
        "n": 5, "ts": 5.0, "run": "r1", "falsifier_id": "f1",
        "target_node": "n1", "verdict": "disputed_quote_mismatch", "quote_matched": false
    }))
    .unwrap();
    assert_eq!(falsifier.quote_matched, Some(false));

    // Verify native_journal::inspect_legacy recognizes every single DT_KINDS entry.
    let dir = tempdir().unwrap();
    let journal_path = dir.path().join("events.jsonl");
    let mut lines = String::new();
    for (idx, kind) in DT_KINDS.iter().enumerate() {
        lines.push_str(&format!("{{\"n\":{idx},\"kind\":\"{kind}\"}}\n"));
    }
    lines.push_str("{\"n\":99,\"kind\":\"dt_unregistered_future_kind\"}\n");
    fs::write(&journal_path, lines).unwrap();

    let report = inspect_legacy(&journal_path).unwrap();
    assert_eq!(report.event_count, DT_KINDS.len() + 1);
    assert_eq!(report.unknown_kinds, vec!["dt_unregistered_future_kind"]);
}
