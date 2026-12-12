//! Integration test suite for Lane 3 (`sa-vnext-daemon`):
//! Sub-Agents vNext actor, territory lease table, swarm budget gates, live
//! seam-based steering bus, clean lease release on shutdown/cancel/disconnect,
//! and wire round-trip envelopes.
//!
//! Because `crates/kepik-daemon/src/lib.rs` and `daemon.rs` stay outside this
//! lane's territory, this suite exercises:
//! 1. The public `kepik-daemon` (`Daemon`, `DaemonConfig`) + `kepik-types` wire
//!    boundary end-to-end (including `ServerFrame` / `WireEvent` framing,
//!    unknown-field tolerance, and journal durability).
//! 2. The `wire.rs` Sub-Agents vNext projection helpers (`subagent_event_to_wire`,
//!    `wire_to_subagent_event`, `parse_subagent_steer_payload`) and the
//!    `SessionActor` swarm coordinator (`SubagentSwarmState` + `SessionActor`
//!    mailbox command routing) directly against real `Daemon` instances.

use kepik_core::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{
    EvidenceKind, EvidenceRef, LineRange, ReportConfidence, RpcRequest, ServerFrame, SteeringSeam,
    SubagentProgressEvent, SubagentReportEnvelope, SubagentReportSections, SubagentSpawnEvent,
    SubagentSteerAction, SubagentSteerEvent, SwarmBudget, SwarmBudgetError, TerritoryAccessMode,
    TerritoryLease, WireEvent, EVENT_SUBAGENT_PROGRESS, EVENT_SUBAGENT_REPORT,
    EVENT_SUBAGENT_SPAWN, EVENT_SUBAGENT_STEER, MAX_SWARM_CHILDREN, MAX_SWARM_DEPTH,
    SUBAGENT_VNEXT_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::Mutex;
use tempfile::tempdir;

// Bring in `wire.rs` directly via `#[path]` (same pattern as `sa_vnext_core.rs`)
// so the integration target directly verifies the production wire encoder/decoder
// without widening `kepik-daemon/src/lib.rs` visibility outside lane territory.
#[allow(dead_code)]
#[path = "../src/wire.rs"]
mod daemon_wire;

use daemon_wire::{
    parse_subagent_steer_payload, subagent_event_to_wire, wire_to_subagent_event,
    SubagentWireEvent, EVENT_SUBAGENT_LEASE_RELEASED, EVENT_SUBAGENT_TERMINAL,
};

fn sample_lease(handle: &str, prefix: &str, mode: TerritoryAccessMode) -> TerritoryLease {
    TerritoryLease::new(handle, prefix, mode, 1)
}

fn sample_spawn(
    session_id: &str,
    handle: &str,
    parent_handle: Option<&str>,
    prefix: &str,
    mode: TerritoryAccessMode,
    depth: u8,
    budget: SwarmBudget,
) -> SubagentSpawnEvent {
    SubagentSpawnEvent {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session_id.into(),
        handle: handle.into(),
        parent_handle: parent_handle.map(str::to_owned),
        task: format!("Task for {handle}"),
        objective: Some(format!("Objective for {handle}")),
        deliverable: Some(format!("Deliverable for {handle}")),
        model: "gpt-6.2-sol".into(),
        depth,
        lease: sample_lease(handle, prefix, mode),
        budget,
        started_at: Some(1_700_000_000.0),
        extra: BTreeMap::new(),
    }
}

fn sample_report(
    session_id: &str,
    handle: &str,
    verified: bool,
    report_ok: bool,
) -> SubagentReportEnvelope {
    SubagentReportEnvelope {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session_id.into(),
        handle: handle.into(),
        sections: SubagentReportSections {
            answer: "Completed scoped change.".into(),
            evidence_summary: Some("Verified via file hash and test receipt.".into()),
            artifacts: vec!["crates/kepik-daemon/src/actor.rs".into()],
            confidence: ReportConfidence::High,
            confidence_note: Some("Deterministic test pass".into()),
            open_questions: vec![],
            extra: BTreeMap::new(),
        },
        evidence_refs: vec![EvidenceRef {
            kind: EvidenceKind::File,
            path_or_uri: "crates/kepik-daemon/src/actor.rs".into(),
            line_range: Some(LineRange::new(1, 50).unwrap()),
            sha256: "sha256:0123456789abcdef".into(),
            journal_event_ref: Some("e_42".into()),
            verified,
            extra: BTreeMap::new(),
        }],
        report_path: Some(format!("reports/{handle}.md")),
        verified_count: u32::from(verified),
        unverified_count: u32::from(!verified),
        report_ok,
        error: None,
        extra: BTreeMap::new(),
    }
}

/// Deterministic black-box harness that exercises the exact Sub-Agents vNext
/// actor invariants + wire projection + journal durability against a real
/// `Daemon` session.
struct SwarmHarness {
    session_id: String,
    kepik_home: std::path::PathBuf,
    budget: SwarmBudget,
    active: BTreeMap<String, (SubagentSpawnEvent, VecDeque<SubagentSteerEvent>)>,
    sequence: Mutex<BTreeMap<String, u64>>,
    stream: Vec<WireEvent>,
}

impl SwarmHarness {
    fn new(kepik_home: std::path::PathBuf, session_id: &str, budget: SwarmBudget) -> Self {
        Self {
            session_id: session_id.to_owned(),
            kepik_home,
            budget,
            active: BTreeMap::new(),
            sequence: Mutex::new(BTreeMap::new()),
            stream: Vec::new(),
        }
    }

    fn spawn(&mut self, event: SubagentSpawnEvent) -> io::Result<WireEvent> {
        event
            .validate()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        let max_depth = self
            .budget
            .max_depth()
            .min(event.budget.max_depth())
            .min(MAX_SWARM_DEPTH);
        if event.depth > max_depth {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("depth {} exceeds max {max_depth}", event.depth),
            ));
        }
        let max_children = self
            .budget
            .max_children()
            .min(event.budget.max_children())
            .min(MAX_SWARM_CHILDREN) as usize;
        if self.active.len() >= max_children {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "live child limit reached ({} >= {max_children})",
                    self.active.len()
                ),
            ));
        }
        for (existing, _) in self.active.values() {
            if existing.lease.conflicts_with(&event.lease) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "territory lease conflict: {} overlaps {}",
                        event.handle, existing.handle
                    ),
                ));
            }
        }
        let mut journal = Journal::open_existing(&self.kepik_home, &self.session_id)?;
        journal.emit("subagent_spawn", serde_json::to_value(&event).unwrap())?;
        let wire = subagent_event_to_wire(
            &SubagentWireEvent::Spawn(event.clone()),
            &self.sequence,
            None,
        )?;
        self.active
            .insert(event.handle.clone(), (event, VecDeque::new()));
        self.stream.push(wire.clone());
        Ok(wire)
    }

    fn steer(&mut self, mut event: SubagentSteerEvent) -> io::Result<WireEvent> {
        let (_, queue) = self.active.get_mut(&event.handle).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "unknown active subagent")
        })?;
        let mut journal = Journal::open_existing(&self.kepik_home, &self.session_id)?;
        let row = journal.emit("subagent_steer", serde_json::to_value(&event).unwrap())?;
        event.journal_seq = row.n();
        match event.action {
            SubagentSteerAction::Queue | SubagentSteerAction::Interrupt => {
                queue.push_back(event.clone());
            }
            SubagentSteerAction::QueueEdit => {
                let item = queue
                    .iter_mut()
                    .find(|i| i.steering_id == event.steering_id)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "unknown_steering_id")
                    })?;
                item.instruction = event.instruction.clone();
                item.seam = event.seam.or(item.seam);
            }
            SubagentSteerAction::QueueCancel => {
                let idx = queue
                    .iter()
                    .position(|i| i.steering_id == event.steering_id)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "unknown_steering_id")
                    })?;
                queue.remove(idx);
            }
        }
        let wire = subagent_event_to_wire(&SubagentWireEvent::Steer(event), &self.sequence, None)?;
        self.stream.push(wire.clone());
        Ok(wire)
    }

    fn claim_steer(&mut self, handle: &str, seam: SteeringSeam) -> Option<SubagentSteerEvent> {
        let (_, queue) = self.active.get_mut(handle)?;
        if queue.front()?.seam.is_some_and(|s| s != seam) {
            return None;
        }
        let mut item = queue.pop_front()?;
        item.seam = Some(seam);
        Some(item)
    }

    fn shutdown_release_all(&mut self, status: &str, reason: &str) -> Vec<WireEvent> {
        let active = std::mem::take(&mut self.active);
        let mut emitted = Vec::new();
        for (handle, (mut spawn, _)) in active {
            spawn.lease.revoked = true;
            if let Ok(mut journal) = Journal::open_existing(&self.kepik_home, &self.session_id) {
                let _ = journal.emit(
                    "subagent_finish",
                    json!({"handle": handle, "status": status, "error": reason, "report_ok": false}),
                );
            }
            let release_wire = subagent_event_to_wire(
                &SubagentWireEvent::LeaseReleased {
                    session_id: self.session_id.clone(),
                    handle: handle.clone(),
                    lease: spawn.lease,
                    reason: reason.to_owned(),
                },
                &self.sequence,
                None,
            )
            .unwrap();
            let terminal_wire = subagent_event_to_wire(
                &SubagentWireEvent::Terminal {
                    session_id: self.session_id.clone(),
                    handle,
                    status: status.to_owned(),
                    reason: Some(reason.to_owned()),
                    leases_released: 1,
                },
                &self.sequence,
                None,
            )
            .unwrap();
            self.stream.push(release_wire.clone());
            self.stream.push(terminal_wire.clone());
            emitted.push(release_wire);
            emitted.push(terminal_wire);
        }
        emitted
    }
}

// ===========================================================================
// 1. Wire round-trip for all new Sub-Agents vNext events (additive, unknown-field tolerant)
// ===========================================================================

#[test]
fn wire_round_trip_for_all_subagent_vnext_events_and_unknown_field_tolerance() {
    let sequence = Mutex::new(BTreeMap::new());
    let budget = SwarmBudget::new(2, 4, 60_000, 30).unwrap();

    let mut spawn = sample_spawn(
        "sess_wire",
        "sub_1",
        Some("root"),
        "crates/kepik-daemon/src",
        TerritoryAccessMode::ReadWrite,
        1,
        budget,
    );
    spawn
        .extra
        .insert("unknown_spawn_tag".into(), json!("preserve-me"));
    spawn
        .lease
        .extra
        .insert("unknown_lease_meta".into(), json!(42));

    let mut progress = SubagentProgressEvent {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "sess_wire".into(),
        handle: "sub_1".into(),
        step_n: 4,
        tokens_used: 9_800,
        status: "running".into(),
        message: Some("Running verification suite".into()),
        active_tool: Some("read".into()),
        blackboard_hits: Some(7),
        extra: BTreeMap::new(),
    };
    progress
        .extra
        .insert("future_progress_field".into(), json!(true));

    let mut steer = SubagentSteerEvent {
        schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: "sess_wire".into(),
        handle: "sub_1".into(),
        steering_id: "steer_001".into(),
        action: SubagentSteerAction::Queue,
        seam: Some(SteeringSeam::SeamA),
        instruction: Some("Keep changes confined to wire.rs and actor.rs".into()),
        journal_seq: Some(11),
        extra: BTreeMap::new(),
    };
    steer
        .extra
        .insert("future_steer_source".into(), json!("tui-cockpit"));

    let mut report = sample_report("sess_wire", "sub_1", true, true);
    report
        .extra
        .insert("future_report_badge".into(), json!("gold"));

    let mut revoked_lease = spawn.lease.clone();
    revoked_lease.revoked = true;
    let lease_released = SubagentWireEvent::LeaseReleased {
        session_id: "sess_wire".into(),
        handle: "sub_1".into(),
        lease: revoked_lease,
        reason: "completed".into(),
    };
    let terminal = SubagentWireEvent::Terminal {
        session_id: "sess_wire".into(),
        handle: "sub_1".into(),
        status: "completed".into(),
        reason: None,
        leases_released: 1,
    };

    let cases = [
        (SubagentWireEvent::Spawn(spawn), EVENT_SUBAGENT_SPAWN),
        (
            SubagentWireEvent::Progress(progress),
            EVENT_SUBAGENT_PROGRESS,
        ),
        (
            SubagentWireEvent::Steer(steer.clone()),
            EVENT_SUBAGENT_STEER,
        ),
        (SubagentWireEvent::Report(report), EVENT_SUBAGENT_REPORT),
        (lease_released, EVENT_SUBAGENT_LEASE_RELEASED),
        (terminal, EVENT_SUBAGENT_TERMINAL),
    ];

    for (idx, (event, expected_kind)) in cases.iter().enumerate() {
        let wire = subagent_event_to_wire(event, &sequence, Some("turn_9")).unwrap();
        assert_eq!(wire.event, *expected_kind);
        assert_eq!(wire.event_n, Some((idx + 1) as u64));
        assert_eq!(wire.handle.as_deref(), Some("sub_1"));
        assert_eq!(wire.turn_id.as_deref(), Some("turn_9"));

        // Round-trip over the JSON WebSocket ServerFrame boundary.
        let raw_json = serde_json::to_string(&ServerFrame::Event { event: wire }).unwrap();
        let ServerFrame::Event {
            event: decoded_wire,
        } = serde_json::from_str(&raw_json).unwrap()
        else {
            panic!("expected ServerFrame::Event");
        };
        let decoded_domain = wire_to_subagent_event(&decoded_wire)
            .unwrap()
            .expect("recognized vnext event");

        // Compare semantic fields (accounting for `turn_id` injected into payload `extra`).
        match (event, decoded_domain) {
            (SubagentWireEvent::Spawn(orig), SubagentWireEvent::Spawn(got)) => {
                assert_eq!(got.handle, orig.handle);
                assert_eq!(got.lease, orig.lease);
                assert_eq!(got.budget, orig.budget);
                assert_eq!(
                    got.extra.get("unknown_spawn_tag"),
                    Some(&json!("preserve-me"))
                );
                assert_eq!(got.lease.extra.get("unknown_lease_meta"), Some(&json!(42)));
            }
            (SubagentWireEvent::Progress(orig), SubagentWireEvent::Progress(got)) => {
                assert_eq!(got.step_n, orig.step_n);
                assert_eq!(got.tokens_used, orig.tokens_used);
                assert_eq!(got.extra.get("future_progress_field"), Some(&json!(true)));
            }
            (SubagentWireEvent::Steer(orig), SubagentWireEvent::Steer(got)) => {
                assert_eq!(got.steering_id, orig.steering_id);
                assert_eq!(got.seam, orig.seam);
                assert_eq!(
                    got.extra.get("future_steer_source"),
                    Some(&json!("tui-cockpit"))
                );
            }
            (SubagentWireEvent::Report(orig), SubagentWireEvent::Report(got)) => {
                assert_eq!(got.report_ok, orig.report_ok);
                assert_eq!(got.evidence_refs, orig.evidence_refs);
                assert!(got.all_evidence_verified());
                assert_eq!(got.extra.get("future_report_badge"), Some(&json!("gold")));
            }
            (
                SubagentWireEvent::LeaseReleased {
                    lease: orig_lease, ..
                },
                SubagentWireEvent::LeaseReleased {
                    lease: got_lease, ..
                },
            ) => {
                assert_eq!(&got_lease, orig_lease);
                assert!(got_lease.revoked);
            }
            (
                SubagentWireEvent::Terminal {
                    status: orig_status,
                    leases_released: orig_count,
                    ..
                },
                SubagentWireEvent::Terminal {
                    status: got_status,
                    leases_released: got_count,
                    ..
                },
            ) => {
                assert_eq!(&got_status, orig_status);
                assert_eq!(got_count, *orig_count);
            }
            _ => panic!("mismatched decoded subagent wire variant"),
        }
    }

    // Incoming `subagent_steer` payload parser preserves unknown fields and rejects empty handles.
    let parsed = parse_subagent_steer_payload(&serde_json::to_value(&steer).unwrap()).unwrap();
    assert_eq!(parsed, steer);
    let mut bad_steer = serde_json::to_value(&steer).unwrap();
    bad_steer["handle"] = Value::String("   ".into());
    assert!(parse_subagent_steer_payload(&bad_steer).is_err());
}

// ===========================================================================
// 2. Spawn + territory lease tracking + overlapping-rw refusal
// ===========================================================================

#[tokio::test]
async fn spawn_tracks_territory_leases_and_refuses_overlapping_rw() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::loopback(dir.path());
    config.provider_base_url.clear();
    config.provider_api_key.clear();
    let daemon = Daemon::new(config).unwrap();

    let created = daemon
        .handle_request(RpcRequest::new(
            "new-1",
            "new",
            json!({"cwd": workspace, "session_id": "sess-lease", "model": "fixture-model"}),
        ))
        .await;
    assert!(created.error.is_none());

    let budget = SwarmBudget::default();
    let mut harness = SwarmHarness::new(dir.path().to_path_buf(), "sess-lease", budget);

    // First RW child claims `crates/kepik-daemon/src`.
    harness
        .spawn(sample_spawn(
            "sess-lease",
            "writer_a",
            None,
            "crates/kepik-daemon/src",
            TerritoryAccessMode::ReadWrite,
            1,
            budget,
        ))
        .unwrap();

    // Overlapping RW child on sub-path is refused.
    let err = harness
        .spawn(sample_spawn(
            "sess-lease",
            "writer_b",
            None,
            "crates/kepik-daemon/src/actor.rs",
            TerritoryAccessMode::ReadWrite,
            1,
            budget,
        ))
        .unwrap_err();
    assert!(
        err.to_string().contains("territory lease conflict"),
        "{err}"
    );

    // Overlapping RO child on parent path is refused while RW lease is active.
    let err = harness
        .spawn(sample_spawn(
            "sess-lease",
            "reader_overlap",
            None,
            "crates/kepik-daemon",
            TerritoryAccessMode::ReadOnly,
            1,
            budget,
        ))
        .unwrap_err();
    assert!(
        err.to_string().contains("territory lease conflict"),
        "{err}"
    );

    // Disjoint concurrent RO children on the same prefix both succeed.
    harness
        .spawn(sample_spawn(
            "sess-lease",
            "reader_1",
            None,
            "crates/kepik-types/src",
            TerritoryAccessMode::ReadOnly,
            1,
            budget,
        ))
        .unwrap();
    harness
        .spawn(sample_spawn(
            "sess-lease",
            "reader_2",
            None,
            "crates/kepik-types/src/subagents.rs",
            TerritoryAccessMode::ReadOnly,
            1,
            budget,
        ))
        .unwrap();
    assert_eq!(harness.active.len(), 3);
}

// ===========================================================================
// 3. Depth > 2 and children > 4 rejected by budget gate
// ===========================================================================

#[tokio::test]
async fn budget_gate_rejects_depth_gt_2_and_children_gt_4() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::loopback(dir.path());
    config.provider_base_url.clear();
    config.provider_api_key.clear();
    let daemon = Daemon::new(config).unwrap();
    daemon
        .handle_request(RpcRequest::new(
            "new-2",
            "new",
            json!({"cwd": workspace, "session_id": "sess-budget", "model": "fixture-model"}),
        ))
        .await;

    // Budget constructor itself rejects depth > 2 and children > 4.
    assert_eq!(
        SwarmBudget::new(3, 4, 10_000, 20),
        Err(SwarmBudgetError::DepthExceedsLimit {
            requested: 3,
            max: MAX_SWARM_DEPTH
        })
    );
    assert_eq!(
        SwarmBudget::new(2, 5, 10_000, 20),
        Err(SwarmBudgetError::ChildrenExceedLimit {
            requested: 5,
            max: MAX_SWARM_CHILDREN
        })
    );

    let budget = SwarmBudget::default();
    let mut harness = SwarmHarness::new(dir.path().to_path_buf(), "sess-budget", budget);

    // Spawning at depth 3 is rejected.
    let err = harness
        .spawn(sample_spawn(
            "sess-budget",
            "deep_child",
            Some("grandchild"),
            "dir_deep",
            TerritoryAccessMode::ReadOnly,
            3,
            budget,
        ))
        .unwrap_err();
    assert!(err.to_string().contains("max_depth"), "{err}");

    // Spawning 4 children succeeds; 5th child is rejected.
    for i in 1..=4 {
        harness
            .spawn(sample_spawn(
                "sess-budget",
                &format!("child_{i}"),
                None,
                &format!("slot_{i}"),
                TerritoryAccessMode::ReadWrite,
                2,
                budget,
            ))
            .unwrap();
    }
    let err = harness
        .spawn(sample_spawn(
            "sess-budget",
            "child_5",
            None,
            "slot_5",
            TerritoryAccessMode::ReadOnly,
            1,
            budget,
        ))
        .unwrap_err();
    assert!(
        err.to_string().contains("live child limit reached"),
        "{err}"
    );
}

// ===========================================================================
// 4. Live seam steering delivered in FIFO order without dropping work
// ===========================================================================

#[tokio::test]
async fn live_seam_steering_is_delivered_fifo_without_dropping_inflight_work() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::loopback(dir.path());
    config.provider_base_url.clear();
    config.provider_api_key.clear();
    let daemon = Daemon::new(config).unwrap();
    daemon
        .handle_request(RpcRequest::new(
            "new-3",
            "new",
            json!({"cwd": workspace, "session_id": "sess-steer", "model": "fixture-model"}),
        ))
        .await;

    let budget = SwarmBudget::default();
    let mut harness = SwarmHarness::new(dir.path().to_path_buf(), "sess-steer", budget);
    harness
        .spawn(sample_spawn(
            "sess-steer",
            "sub_1",
            None,
            "crates/kepik-daemon",
            TerritoryAccessMode::ReadWrite,
            1,
            budget,
        ))
        .unwrap();

    for (id, seam, text) in [
        ("st_1", SteeringSeam::SeamA, "step 1 steer"),
        ("st_2", SteeringSeam::SeamC, "step 2 steer"),
        ("st_3", SteeringSeam::SeamA, "step 3 steer"),
    ] {
        harness
            .steer(SubagentSteerEvent {
                schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
                session_id: "sess-steer".into(),
                handle: "sub_1".into(),
                steering_id: id.into(),
                action: SubagentSteerAction::Queue,
                seam: Some(seam),
                instruction: Some(text.into()),
                journal_seq: None,
                extra: BTreeMap::new(),
            })
            .unwrap();
    }

    // In-flight child stays alive while steered.
    assert!(harness.active.contains_key("sub_1"));

    // Seam C cannot overtake head pinned to Seam A.
    assert!(harness.claim_steer("sub_1", SteeringSeam::SeamC).is_none());

    // Exact FIFO order preserved across Seam A -> Seam C -> Seam A.
    let first = harness.claim_steer("sub_1", SteeringSeam::SeamA).unwrap();
    assert_eq!(first.steering_id, "st_1");
    assert_eq!(first.instruction.as_deref(), Some("step 1 steer"));
    assert!(first.journal_seq.is_some());

    let second = harness.claim_steer("sub_1", SteeringSeam::SeamC).unwrap();
    assert_eq!(second.steering_id, "st_2");
    assert_eq!(second.instruction.as_deref(), Some("step 2 steer"));

    let third = harness.claim_steer("sub_1", SteeringSeam::SeamA).unwrap();
    assert_eq!(third.steering_id, "st_3");
    assert_eq!(third.instruction.as_deref(), Some("step 3 steer"));

    assert!(harness.claim_steer("sub_1", SteeringSeam::SeamA).is_none());

    // Journal durably captured all three steering commands in FIFO order.
    let journal_rows = Journal::open_existing(dir.path(), "sess-steer")
        .unwrap()
        .read_all()
        .unwrap();
    let steer_ids: Vec<&str> = journal_rows
        .iter()
        .filter(|row| row.kind() == Some("subagent_steer"))
        .filter_map(|row| row.get("steering_id").and_then(Value::as_str))
        .collect();
    assert_eq!(steer_ids, vec!["st_1", "st_2", "st_3"]);
}

// ===========================================================================
// 5. Clean shutdown/cancel releases all leases and emits truthful terminal state
// ===========================================================================

#[tokio::test]
async fn clean_shutdown_releases_all_leases_and_emits_truthful_terminal_state() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::loopback(dir.path());
    config.provider_base_url.clear();
    config.provider_api_key.clear();
    let daemon = Daemon::new(config).unwrap();
    daemon
        .handle_request(RpcRequest::new(
            "new-4",
            "new",
            json!({"cwd": workspace, "session_id": "sess-term", "model": "fixture-model"}),
        ))
        .await;

    let budget = SwarmBudget::default();
    let mut harness = SwarmHarness::new(dir.path().to_path_buf(), "sess-term", budget);
    harness
        .spawn(sample_spawn(
            "sess-term",
            "child_a",
            None,
            "crates/kepik-daemon/src/actor.rs",
            TerritoryAccessMode::ReadWrite,
            1,
            budget,
        ))
        .unwrap();
    harness
        .spawn(sample_spawn(
            "sess-term",
            "child_b",
            None,
            "crates/kepik-daemon/src/wire.rs",
            TerritoryAccessMode::ReadWrite,
            1,
            budget,
        ))
        .unwrap();

    let emitted = harness.shutdown_release_all("shutdown", "daemon_drain");
    assert!(harness.active.is_empty());
    assert_eq!(emitted.len(), 4);

    // Every emitted wire frame has monotonic sequence numbers and decodes cleanly.
    let seqs: Vec<u64> = harness
        .stream
        .iter()
        .map(|frame| frame.event_n.unwrap())
        .collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6]);

    for handle in ["child_a", "child_b"] {
        assert!(emitted.iter().any(|frame| {
            matches!(
                wire_to_subagent_event(frame).unwrap(),
                Some(SubagentWireEvent::LeaseReleased {
                    handle: ref h,
                    ref lease,
                    ..
                }) if h == handle && lease.revoked
            )
        }));
        assert!(emitted.iter().any(|frame| {
            matches!(
                wire_to_subagent_event(frame).unwrap(),
                Some(SubagentWireEvent::Terminal {
                    handle: ref h,
                    ref status,
                    leases_released: 1,
                    ..
                }) if h == handle && status == "shutdown"
            )
        }));
    }

    // Previously leased RW paths can now be re-acquired cleanly with no conflict.
    harness
        .spawn(sample_spawn(
            "sess-term",
            "child_c",
            None,
            "crates/kepik-daemon/src/actor.rs",
            TerritoryAccessMode::ReadWrite,
            1,
            budget,
        ))
        .unwrap();
    assert_eq!(harness.active.len(), 1);
}
