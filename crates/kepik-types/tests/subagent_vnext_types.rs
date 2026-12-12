//! Tests for Sub-Agents vNext versioned wire and domain types.
//!
//! Covers:
//! - Deterministic serde JSON round-trip (exact byte stability) for every new
//!   type and enum variant.
//! - Unknown field preservation (`extra`) and forward tolerance across nested
//!   envelopes.
//! - Judge ban-list invariants enforced by construction and deserialization
//!   (`max_depth <= 2`, `max_children <= 4`, non-zero caps, spawn depth check).
//! - `TerritoryLease` normalization, path coverage, overlap detection,
//!   write-exclusivity conflict detection, revocation, and expiry semantics.
//! - Backwards compatibility with existing `WireEvent` frames carrying vNext
//!   sub-agent payloads.

use std::collections::BTreeMap;

use kepik_types::*;
use serde_json::{json, Value};

fn assert_stable<T>(value: &T)
where
    T: serde::Serialize + for<'de> serde::Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let first = serde_json::to_string(value).unwrap();
    let decoded = serde_json::from_str::<T>(&first).unwrap();
    assert_eq!(&decoded, value, "decoded value diverged from original");
    let second = serde_json::to_string(&decoded).unwrap();
    assert_eq!(first, second, "re-encoding changed the wire bytes");
}

fn sample_lease(subagent_id: &str, prefix: &str, mode: TerritoryAccessMode) -> TerritoryLease {
    TerritoryLease::new(subagent_id, prefix, mode, 10)
}

#[test]
fn territory_lease_round_trips_exact_bytes_and_preserves_unknown_fields() {
    let mut lease = TerritoryLease::new(
        "sub_1",
        "crates/kepik-core/src/engine",
        TerritoryAccessMode::ReadWrite,
        42,
    );
    lease.paths = vec!["crates/kepik-core/tests".into()];
    lease.expires_at = Some(1_700_000_000.5);
    lease.expires_seq = Some(99);
    lease.extra = BTreeMap::from([(
        "future_lease_meta".into(),
        json!({"owner": "parent", "rank": 1}),
    )]);

    assert_stable(&lease);

    // Omitting schema_version on decode defaults to SUBAGENT_VNEXT_SCHEMA_VERSION.
    let decoded: TerritoryLease = serde_json::from_value(json!({
        "subagent_id": "sub_2",
        "prefix": "crates/kepik-types",
        "access_mode": "read_only",
        "issued_seq": 7,
        "future_flag": true
    }))
    .unwrap();
    assert_eq!(decoded.schema_version, SUBAGENT_VNEXT_SCHEMA_VERSION);
    assert_eq!(decoded.access_mode, TerritoryAccessMode::ReadOnly);
    assert!(!decoded.revoked);
    assert_eq!(decoded.extra["future_flag"], json!(true));
}

#[test]
fn evidence_ref_all_kinds_round_trip_and_preserve_unknown_fields() {
    for (kind, wire) in [
        (EvidenceKind::File, "file"),
        (EvidenceKind::Receipt, "receipt"),
        (EvidenceKind::Test, "test"),
        (EvidenceKind::Web, "web"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(wire));
        assert_eq!(
            serde_json::from_value::<EvidenceKind>(json!(wire)).unwrap(),
            kind
        );

        let reference = EvidenceRef {
            kind,
            path_or_uri: match kind {
                EvidenceKind::Web => "https://example.invalid/doc".into(),
                _ => "crates/kepik-types/src/subagents.rs".into(),
            },
            line_range: Some(LineRange::new(10, 25).unwrap()),
            sha256: "sha256:e3b0c44298fc1c149afbf4c8996fb924".into(),
            journal_event_ref: Some("e_journal_s1_17".into()),
            verified: true,
            extra: BTreeMap::from([("future_sig".into(), json!("ok"))]),
        };
        assert_stable(&reference);
    }

    assert!(LineRange::new(0, 5).is_err());
    assert!(LineRange::new(10, 9).is_err());
    assert!(LineRange::new(5, 5).is_ok());
    assert!(serde_json::from_value::<LineRange>(json!({"start": 0, "end": 5})).is_err());
    assert!(serde_json::from_value::<LineRange>(json!({"start": 10, "end": 9})).is_err());
    assert!(serde_json::from_value::<EvidenceKind>(json!("unknown_kind")).is_err());
}

#[test]
fn subagent_telemetry_envelopes_round_trip_and_preserve_unknown_fields() {
    let spawn = SubagentSpawnEvent {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "sess_1".into(),
        handle: "sub_1".into(),
        parent_handle: None,
        task: "Audit lease overlap helpers".into(),
        objective: Some("Verify segment boundary checks".into()),
        deliverable: Some("Structured report with evidence refs".into()),
        model: "gpt-6.2-sol".into(),
        depth: 1,
        lease: sample_lease(
            "sub_1",
            "crates/kepik-types",
            TerritoryAccessMode::ReadWrite,
        ),
        budget: SwarmBudget::default(),
        started_at: Some(123.5),
        extra: BTreeMap::from([("future_spawn".into(), json!({"a": 1}))]),
    };
    assert!(spawn.validate().is_ok());
    assert_stable(&spawn);

    let progress = SubagentProgressEvent {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "sess_1".into(),
        handle: "sub_1".into(),
        step_n: 3,
        tokens_used: 4_200,
        status: "running".into(),
        message: Some("Reading test suite".into()),
        active_tool: Some("read".into()),
        blackboard_hits: Some(2),
        extra: BTreeMap::from([("future_progress".into(), json!(true))]),
    };
    assert_stable(&progress);

    for (action, wire) in [
        (SubagentSteerAction::Queue, "queue"),
        (SubagentSteerAction::QueueEdit, "queue_edit"),
        (SubagentSteerAction::QueueCancel, "queue_cancel"),
        (SubagentSteerAction::Interrupt, "interrupt"),
    ] {
        assert_eq!(serde_json::to_value(action).unwrap(), json!(wire));
        let steer = SubagentSteerEvent {
            schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: "sess_1".into(),
            handle: "sub_1".into(),
            steering_id: "q_1".into(),
            action,
            seam: Some(SteeringSeam::SeamA),
            instruction: Some("Focus on path normalization edge cases".into()),
            journal_seq: Some(88),
            extra: BTreeMap::from([("future_steer".into(), json!(1))]),
        };
        assert_stable(&steer);
    }

    let report = SubagentReportEnvelope {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "sess_1".into(),
        handle: "sub_1".into(),
        sections: SubagentReportSections {
            answer: "Lease overlap helpers enforce segment boundaries.".into(),
            evidence_summary: Some("Verified via unit tests and file hash.".into()),
            artifacts: vec!["crates/kepik-types/src/subagents.rs".into()],
            confidence: ReportConfidence::High,
            confidence_note: Some("All tests passing".into()),
            open_questions: vec!["Should symlinks be normalized in kepik-core?".into()],
            extra: BTreeMap::from([("future_section".into(), json!("kept"))]),
        },
        evidence_refs: vec![
            EvidenceRef {
                kind: EvidenceKind::File,
                path_or_uri: "crates/kepik-types/src/subagents.rs".into(),
                line_range: Some(LineRange::new(1, 50).unwrap()),
                sha256: "sha256:deadbeef".into(),
                journal_event_ref: Some("e_10".into()),
                verified: true,
                extra: BTreeMap::new(),
            },
            EvidenceRef {
                kind: EvidenceKind::Test,
                path_or_uri: "cargo test -p kepik-types".into(),
                line_range: None,
                sha256: "sha256:cafebabe".into(),
                journal_event_ref: Some("e_11".into()),
                verified: true,
                extra: BTreeMap::new(),
            },
        ],
        report_path: Some("scratch/sub_1_report.md".into()),
        verified_count: 2,
        unverified_count: 0,
        report_ok: true,
        error: None,
        extra: BTreeMap::from([("future_report".into(), json!({"v": 2}))]),
    };
    assert_eq!(report.evidence_tally(), (2, 0));
    assert!(report.all_evidence_verified());
    assert_stable(&report);
}

#[test]
fn swarm_budget_enforces_judge_ban_list_on_construction_and_deserialization() {
    // Valid boundary values succeed.
    let boundary = SwarmBudget::new(MAX_SWARM_DEPTH, MAX_SWARM_CHILDREN, 1, 1).unwrap();
    assert_eq!(boundary.max_depth(), 2);
    assert_eq!(boundary.max_children(), 4);
    assert_stable(&boundary);

    let minimal = SwarmBudget::new(0, 0, 1000, 5).unwrap();
    assert_eq!(minimal.max_depth(), 0);
    assert_eq!(minimal.max_children(), 0);
    assert_stable(&minimal);

    // Depth > 2 rejected on construction and on JSON decode.
    assert_eq!(
        SwarmBudget::new(3, 4, 10_000, 20),
        Err(SwarmBudgetError::DepthExceedsLimit {
            requested: 3,
            max: MAX_SWARM_DEPTH,
        })
    );
    assert!(serde_json::from_value::<SwarmBudget>(json!({
        "max_depth": 3,
        "max_children": 4,
        "token_cap": 10_000,
        "step_cap": 20
    }))
    .is_err());

    // Children > 4 rejected on construction and on JSON decode.
    assert_eq!(
        SwarmBudget::new(2, 5, 10_000, 20),
        Err(SwarmBudgetError::ChildrenExceedLimit {
            requested: 5,
            max: MAX_SWARM_CHILDREN,
        })
    );
    assert!(serde_json::from_value::<SwarmBudget>(json!({
        "max_depth": 2,
        "max_children": 5,
        "token_cap": 10_000,
        "step_cap": 20
    }))
    .is_err());

    // Zero caps rejected.
    assert_eq!(
        SwarmBudget::new(2, 4, 0, 20),
        Err(SwarmBudgetError::ZeroTokenCap)
    );
    assert_eq!(
        SwarmBudget::new(2, 4, 10_000, 0),
        Err(SwarmBudgetError::ZeroStepCap)
    );
    assert!(serde_json::from_value::<SwarmBudget>(json!({
        "max_depth": 2,
        "max_children": 4,
        "token_cap": 0,
        "step_cap": 20
    }))
    .is_err());

    // Forward tolerance: unknown JSON fields on SwarmBudget are ignored rather than failing decode.
    let tolerant: SwarmBudget = serde_json::from_value(json!({
        "max_depth": 2,
        "max_children": 4,
        "token_cap": 50_000,
        "step_cap": 30,
        "future_budget_hint": "ignored"
    }))
    .unwrap();
    assert_eq!(tolerant.token_cap(), 50_000);

    // SpawnEvent rejects depth exceeding its budget's max_depth.
    let spawn = SubagentSpawnEvent {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "s1".into(),
        handle: "sub_deep".into(),
        parent_handle: Some("sub_1".into()),
        task: "Too deep".into(),
        objective: None,
        deliverable: None,
        model: "gpt-6.2-sol".into(),
        depth: 2,
        lease: sample_lease(
            "sub_deep",
            "crates/kepik-types",
            TerritoryAccessMode::ReadOnly,
        ),
        budget: SwarmBudget::new(1, 4, 10_000, 10).unwrap(),
        started_at: None,
        extra: BTreeMap::new(),
    };
    assert_eq!(
        spawn.validate(),
        Err(SwarmBudgetError::DepthExceedsLimit {
            requested: 2,
            max: 1,
        })
    );
}

#[test]
fn territory_lease_overlap_conflict_normalization_and_lifecycle() {
    // Segment-boundary overlap: `crates/kepik-core` vs `crates/kepik-core-extra` do NOT overlap.
    assert!(!normalized_prefixes_overlap(
        "crates/kepik-core",
        "crates/kepik-core-extra"
    ));
    assert!(normalized_prefixes_overlap(
        "./crates/kepik-core/",
        "crates/kepik-core/src/engine.rs"
    ));
    assert!(normalized_prefixes_overlap(".", "crates/kepik-tui"));
    assert!(normalized_prefixes_overlap("", "crates/kepik-tui"));

    // Parent traversal is rejected (never matches any prefix).
    assert_eq!(normalize_lease_prefix("../etc/passwd"), None);
    assert!(!normalized_prefix_covers(
        "crates/kepik-types",
        "crates/kepik-types/../../secret"
    ));

    let rw_core = sample_lease(
        "sub_1",
        "crates/kepik-core/src",
        TerritoryAccessMode::ReadWrite,
    );
    let rw_nested = sample_lease(
        "sub_2",
        "crates/kepik-core/src/engine/",
        TerritoryAccessMode::ReadWrite,
    );
    let ro_nested = sample_lease(
        "sub_3",
        "crates/kepik-core/src/engine",
        TerritoryAccessMode::ReadOnly,
    );
    let ro_sibling = sample_lease(
        "sub_4",
        "crates/kepik-core/src/engine",
        TerritoryAccessMode::ReadOnly,
    );
    let rw_disjoint = sample_lease("sub_5", "crates/kepik-tui", TerritoryAccessMode::ReadWrite);

    // Direct overlap checks.
    assert!(rw_core.overlaps(&rw_nested));
    assert!(rw_nested.overlaps(&rw_core));
    assert!(!rw_core.overlaps(&rw_disjoint));
    assert!(rw_core.covers_path("crates/kepik-core/src/lib.rs"));
    assert!(!rw_core.covers_path("crates/kepik-core/tests/foo.rs"));

    // Conflict checks: RW+RW and RW+RO overlap conflict; RO+RO do not conflict.
    assert!(rw_core.conflicts_with(&rw_nested));
    assert!(rw_core.conflicts_with(&ro_nested));
    assert!(!ro_nested.conflicts_with(&ro_sibling));
    assert!(!rw_core.conflicts_with(&rw_disjoint));

    // Same sub-agent renewing or holding two leases does not conflict with itself.
    let same_agent = sample_lease(
        "sub_1",
        "crates/kepik-core/src",
        TerritoryAccessMode::ReadWrite,
    );
    assert!(!rw_core.conflicts_with(&same_agent));

    // Multi-path lease detects conflict through secondary `paths`.
    let mut multi = sample_lease("sub_6", "crates/kepik-cli", TerritoryAccessMode::ReadWrite);
    multi.paths.push("crates/kepik-tui/src".into());
    assert!(multi.overlaps(&rw_disjoint));
    assert!(multi.conflicts_with(&rw_disjoint));

    // Revoked leases never overlap or conflict.
    let mut revoked = rw_nested.clone();
    revoked.revoked = true;
    assert!(!revoked.is_active(None, None));
    assert!(!rw_core.overlaps(&revoked));
    assert!(!rw_core.conflicts_with(&revoked));

    // Expiry semantics.
    let mut timed = rw_core.clone();
    timed.expires_at = Some(500.0);
    timed.expires_seq = Some(50);
    assert!(timed.is_active(Some(499.9), Some(49)));
    assert!(!timed.is_active(Some(500.0), Some(49)));
    assert!(!timed.is_active(Some(499.9), Some(50)));

    // Batch conflict helper.
    let conflicts = find_lease_conflicts(&[ro_nested, ro_sibling, rw_disjoint, rw_core, rw_nested]);
    // Indices: 0=ro_nested, 1=ro_sibling, 2=rw_disjoint, 3=rw_core, 4=rw_nested
    // Conflicts: (0, 3), (0, 4), (1, 3), (1, 4), (3, 4)
    assert_eq!(conflicts, vec![(0, 3), (0, 4), (1, 3), (1, 4), (3, 4)]);
}

#[test]
fn territory_lease_rejects_non_finite_expiry_regardless_of_clock() {
    let mut lease = sample_lease(
        "sub_exp",
        "crates/kepik-types",
        TerritoryAccessMode::ReadWrite,
    );

    // Unchanged semantics: a finite deadline with no clock sample stays active,
    // because the caller simply has no time context to compare against.
    lease.expires_at = Some(500.0);
    assert!(lease.is_active(None, None));
    assert!(lease.is_active(None, Some(0)));

    // Unchanged optional sequence semantics: `expires_seq` binds only when the
    // caller supplies `current_seq`, and time comparison stays exclusive at the
    // deadline (`now >= expires_at` expires the lease).
    lease.expires_seq = Some(50);
    assert!(lease.is_active(None, None));
    assert!(lease.is_active(Some(499.9), None));
    assert!(lease.is_active(Some(499.9), Some(49)));
    assert!(!lease.is_active(Some(500.0), Some(49)));
    assert!(!lease.is_active(Some(499.9), Some(50)));
    lease.expires_seq = None;

    // Regression: a non-finite deadline carries no ordering information, so it
    // must fail closed even when the caller has no clock sample instead of
    // silently granting the lease forever.
    for deadline in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        lease.expires_at = Some(deadline);
        for now in [None, Some(0.0), Some(499.9), Some(f64::INFINITY)] {
            assert!(
                !lease.is_active(now, None),
                "non-finite expires_at {deadline:?} must be inactive at now={now:?}"
            );
        }

        // Sequence context never resurrects a broken deadline either.
        lease.expires_seq = Some(50);
        assert!(!lease.is_active(None, Some(0)));
        assert!(!lease.is_active(Some(499.9), Some(49)));
        lease.expires_seq = None;
    }
}

#[test]
fn vnext_envelopes_interoperate_with_existing_wire_event_frames() {
    let report = SubagentReportEnvelope {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "s1".into(),
        handle: "sub_1".into(),
        sections: SubagentReportSections {
            answer: "Done".into(),
            evidence_summary: None,
            artifacts: vec![],
            confidence: ReportConfidence::Medium,
            confidence_note: None,
            open_questions: vec![],
            extra: BTreeMap::new(),
        },
        evidence_refs: vec![EvidenceRef {
            kind: EvidenceKind::Receipt,
            path_or_uri: "receipt://call-1".into(),
            line_range: None,
            sha256: "sha256:abc".into(),
            journal_event_ref: Some("e_5".into()),
            verified: false,
            extra: BTreeMap::new(),
        }],
        report_path: None,
        verified_count: 0,
        unverified_count: 1,
        report_ok: false,
        error: None,
        extra: BTreeMap::new(),
    };
    assert!(!report.all_evidence_verified());
    assert_eq!(report.evidence_tally(), (0, 1));

    let payload: Value = serde_json::to_value(&report).unwrap();
    let mut wire = WireEvent::live("s1", 12, EVENT_SUBAGENT_REPORT, payload);
    wire.handle = Some("sub_1".into());

    let encoded = serde_json::to_string(&ServerFrame::Event {
        event: wire.clone(),
    })
    .unwrap();
    let decoded: ServerFrame = serde_json::from_str(&encoded).unwrap();
    let ServerFrame::Event { event } = decoded else {
        panic!("expected event frame");
    };
    assert_eq!(event.event, EVENT_SUBAGENT_REPORT);
    assert_eq!(event.handle.as_deref(), Some("sub_1"));
    assert_eq!(event.payload["unverified_count"], 1);
    assert_eq!(event.payload["report_ok"], false);
}
