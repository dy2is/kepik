//! Sub-Agents vNext TUI projection and Swarm Inspector Cockpit tests (Lane 4).

use kepik_tui::capability::GlyphTier;
use kepik_tui::state::{EntryKind, SWARM_MAX_AGENTS};
use kepik_tui::{ProjectionReducer, Theme, ThemeMode, ViewState};
use kepik_types::{
    EvidenceKind, EvidenceRef, LineRange, ReportConfidence, SteeringSeam, SubagentProgressEvent,
    SubagentReportEnvelope, SubagentReportSections, SubagentSpawnEvent, SubagentSteerAction,
    SubagentSteerEvent, SwarmBudget, TerritoryAccessMode, TerritoryLease, WireEvent,
    EVENT_SUBAGENT_PROGRESS, EVENT_SUBAGENT_REPORT, EVENT_SUBAGENT_SPAWN, EVENT_SUBAGENT_STEER,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use unicode_width::UnicodeWidthStr;

fn dark_theme() -> Theme {
    Theme::select_mode(ThemeMode::Dark).expect("dark theme loads")
}

fn wire(session_id: &str, event_n: u64, kind: &str, handle: &str, payload: Value) -> WireEvent {
    let mut frame = WireEvent::live(session_id, event_n, kind, payload);
    frame.handle = Some(handle.to_owned());
    frame
}

#[allow(clippy::too_many_arguments)]
fn spawn_event(
    session_id: &str,
    handle: &str,
    parent_handle: Option<&str>,
    depth: u8,
    prefix: &str,
    access_mode: TerritoryAccessMode,
    issued_seq: u64,
    task: &str,
) -> SubagentSpawnEvent {
    SubagentSpawnEvent {
        schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session_id.to_owned(),
        handle: handle.to_owned(),
        parent_handle: parent_handle.map(str::to_owned),
        task: task.to_owned(),
        objective: Some(format!("objective for {handle}")),
        deliverable: Some("verified patch".to_owned()),
        model: "gpt-6.2-sol".to_owned(),
        depth,
        lease: TerritoryLease::new(handle, prefix, access_mode, issued_seq),
        budget: SwarmBudget::new(2, 4, 50_000, 20).expect("valid budget"),
        started_at: Some(1_700_000_000.0),
        extra: BTreeMap::new(),
    }
}

fn assert_no_unknown_warning_rows(view: &ViewState) {
    for entry in &view.entries {
        assert!(
            !matches!(entry.kind, EntryKind::Activity { marker: '!' })
                || entry.status.as_deref() != Some("unknown"),
            "unexpected `!` unknown-event warning row in ledger: {entry:?}"
        );
    }
}

#[test]
fn reducer_projects_spawn_progress_steer_report_deterministically_without_warning_fallback() {
    let theme = dark_theme();
    let mut view = ViewState::new(120, 36);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-swarm-1";

    let root_spawn = spawn_event(
        session,
        "scout-1",
        None,
        1,
        "crates/kepik-core/src",
        TerritoryAccessMode::ReadOnly,
        10,
        "Audit subagent lease checks",
    );
    let child_spawn = spawn_event(
        session,
        "worker-1a",
        Some("scout-1"),
        2,
        "crates/kepik-core/src/engine",
        TerritoryAccessMode::ReadWrite,
        11,
        "Harden CAS lease enforcement",
    );
    let progress = SubagentProgressEvent {
        schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session.to_owned(),
        handle: "worker-1a".to_owned(),
        step_n: 7,
        tokens_used: 12_345,
        status: "running".to_owned(),
        message: Some("verifying lease bounds".to_owned()),
        active_tool: Some("read".to_owned()),
        blackboard_hits: Some(4),
        extra: BTreeMap::new(),
    };
    let steer = SubagentSteerEvent {
        schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session.to_owned(),
        handle: "worker-1a".to_owned(),
        steering_id: "steer-01".to_owned(),
        action: SubagentSteerAction::Queue,
        seam: Some(SteeringSeam::SeamA),
        instruction: Some("Focus on overlap edge cases".to_owned()),
        journal_seq: Some(42),
        extra: BTreeMap::new(),
    };
    let report = SubagentReportEnvelope {
        schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session.to_owned(),
        handle: "worker-1a".to_owned(),
        sections: SubagentReportSections {
            answer: "Lease overlap boundaries verified with zero conflicts.".to_owned(),
            evidence_summary: Some("2 verified receipts".to_owned()),
            artifacts: vec!["crates/kepik-core/src/engine/subagents/mod.rs".to_owned()],
            confidence: ReportConfidence::High,
            confidence_note: Some("All hashes checked".to_owned()),
            open_questions: vec![],
            extra: BTreeMap::new(),
        },
        evidence_refs: vec![
            EvidenceRef {
                kind: EvidenceKind::File,
                path_or_uri: "crates/kepik-core/src/engine/subagents/mod.rs".to_owned(),
                line_range: Some(LineRange::new(10, 40).unwrap()),
                sha256: "abc123".to_owned(),
                journal_event_ref: Some("e_1".to_owned()),
                verified: true,
                extra: BTreeMap::new(),
            },
            EvidenceRef {
                kind: EvidenceKind::Test,
                path_or_uri: "cargo test -p kepik-core".to_owned(),
                line_range: None,
                sha256: "def456".to_owned(),
                journal_event_ref: Some("e_2".to_owned()),
                verified: true,
                extra: BTreeMap::new(),
            },
        ],
        report_path: Some("reports/worker-1a.md".to_owned()),
        verified_count: 2,
        unverified_count: 0,
        report_ok: true,
        error: None,
        extra: BTreeMap::new(),
    };

    // Simulate full flat JSON WireEvent round-trip (WireEvent::deserialize hoists
    // `session_id` and `handle` out of the flat payload object).
    let frames = vec![
        wire(
            session,
            1,
            EVENT_SUBAGENT_SPAWN,
            "scout-1",
            serde_json::to_value(&root_spawn).unwrap(),
        ),
        wire(
            session,
            2,
            EVENT_SUBAGENT_SPAWN,
            "worker-1a",
            serde_json::to_value(&child_spawn).unwrap(),
        ),
        wire(
            session,
            3,
            EVENT_SUBAGENT_PROGRESS,
            "worker-1a",
            serde_json::to_value(&progress).unwrap(),
        ),
        wire(
            session,
            4,
            EVENT_SUBAGENT_STEER,
            "worker-1a",
            serde_json::to_value(&steer).unwrap(),
        ),
        wire(
            session,
            5,
            EVENT_SUBAGENT_REPORT,
            "worker-1a",
            serde_json::to_value(&report).unwrap(),
        ),
    ];

    for frame in &frames {
        let roundtripped: WireEvent =
            serde_json::from_str(&serde_json::to_string(frame).unwrap()).unwrap();
        reducer.reduce(&roundtripped, &mut view, &theme);
    }

    assert_no_unknown_warning_rows(&view);
    assert!(reducer.diagnostics.is_empty(), "{:?}", reducer.diagnostics);
    assert_eq!(view.swarm.total_spawns, 2);
    assert_eq!(view.swarm.total_steers, 1);
    assert_eq!(view.swarm.total_reports, 1);
    assert_eq!(view.swarm.agents.len(), 2);
    assert_eq!(view.swarm.active_agent_count(), 1);
    assert_eq!(view.swarm.active_lease_count(), 1);
    assert_eq!(view.swarm.reported_tokens_used(), 12_345);
    assert_eq!(view.swarm.reported_steps_used(), 7);

    let worker = view.swarm.agent("worker-1a").expect("worker projected");
    assert_eq!(worker.parent_handle.as_deref(), Some("scout-1"));
    assert_eq!(worker.depth, 2);
    assert_eq!(worker.step_n, 7);
    assert_eq!(worker.step_cap, Some(20));
    assert_eq!(worker.tokens_used, 12_345);
    assert_eq!(worker.token_cap, Some(50_000));
    assert_eq!(worker.blackboard_hits, Some(4));
    assert!(worker.terminal);
    assert_eq!(worker.status, "completed");
    assert!(worker.active_tool.is_none());
    assert_eq!(worker.steers.len(), 1);
    assert_eq!(worker.steers[0].seam, Some(SteeringSeam::SeamA));
    let worker_report = worker.report.as_ref().expect("report attached");
    assert_eq!(worker_report.verified_count, 2);
    assert_eq!(worker_report.unverified_count, 0);
    assert_eq!(worker_report.confidence, ReportConfidence::High);
    assert!(worker_report.report_ok);
    // Worker's lease was cleared truthfully upon completion report.
    assert!(worker.leases.iter().all(|lease| !lease.active));
    // Root scout still holds its active read-only lease.
    let scout = view.swarm.agent("scout-1").expect("scout projected");
    assert_eq!(scout.leases.len(), 1);
    assert!(scout.leases[0].active);

    // Replaying identical frames is strictly idempotent.
    let snapshot = view.swarm.clone();
    for frame in &frames {
        reducer.reduce(frame, &mut view, &theme);
    }
    assert_eq!(view.swarm, snapshot);
}

#[test]
fn terminal_and_lease_release_events_clear_active_leases_truthfully() {
    let theme = dark_theme();
    let mut view = ViewState::new(100, 30);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-swarm-cleanup";

    let spawn_a = spawn_event(
        session,
        "writer-a",
        None,
        1,
        "crates/kepik-tui/src",
        TerritoryAccessMode::ReadWrite,
        1,
        "Update inspector layout",
    );
    let spawn_b = spawn_event(
        session,
        "writer-b",
        None,
        1,
        "crates/kepik-daemon/src",
        TerritoryAccessMode::ReadWrite,
        2,
        "Wire steering bus",
    );

    reducer.reduce(
        &wire(
            session,
            1,
            EVENT_SUBAGENT_SPAWN,
            "writer-a",
            serde_json::to_value(&spawn_a).unwrap(),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &wire(
            session,
            2,
            EVENT_SUBAGENT_SPAWN,
            "writer-b",
            serde_json::to_value(&spawn_b).unwrap(),
        ),
        &mut view,
        &theme,
    );
    assert_eq!(view.swarm.active_lease_count(), 2);
    assert_eq!(view.swarm.active_agent_count(), 2);

    // Explicit lease release clears writer-a's lease while writer-a keeps running.
    let released_lease = TerritoryLease {
        revoked: true,
        ..spawn_a.lease.clone()
    };
    reducer.reduce(
        &wire(
            session,
            3,
            "subagent_lease_released",
            "writer-a",
            json!({
                "session_id": session,
                "handle": "writer-a",
                "lease": released_lease,
                "reason": "explicit_release",
            }),
        ),
        &mut view,
        &theme,
    );
    assert_eq!(view.swarm.active_lease_count(), 1);
    let agent_a = view.swarm.agent("writer-a").unwrap();
    assert!(!agent_a.terminal);
    assert!(!agent_a.leases[0].active);
    assert_eq!(
        agent_a.leases[0].release_reason.as_deref(),
        Some("explicit_release")
    );

    // Terminal shutdown clears writer-b's active lease and marks it terminal.
    reducer.reduce(
        &wire(
            session,
            4,
            "subagent_terminal",
            "writer-b",
            json!({
                "session_id": session,
                "handle": "writer-b",
                "status": "cancelled",
                "reason": "operator_shutdown",
                "leases_released": 1,
            }),
        ),
        &mut view,
        &theme,
    );
    assert_no_unknown_warning_rows(&view);
    assert_eq!(view.swarm.active_lease_count(), 0);
    assert_eq!(view.swarm.active_agent_count(), 1);
    let agent_b = view.swarm.agent("writer-b").unwrap();
    assert!(agent_b.terminal);
    assert_eq!(agent_b.status, "cancelled");
    assert_eq!(
        agent_b.terminal_reason.as_deref(),
        Some("operator_shutdown")
    );
    assert!(agent_b.leases.iter().all(|lease| !lease.active));

    // Rendered inspector truthfully reflects zero active leases.
    let lines = view.render_swarm_inspector_lines(100, 30, GlyphTier::Ascii, &theme);
    let rendered = lines.join("\n");
    assert!(
        rendered.contains("TERRITORY LEASES (0 active)"),
        "{rendered}"
    );
    assert!(
        rendered.contains("no active territory leases"),
        "{rendered}"
    );
}

#[test]
fn malformed_subagent_frames_are_diagnosed_and_never_emit_unknown_warning_rows() {
    let theme = dark_theme();
    let mut view = ViewState::new(80, 24);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-bad";

    // Depth 3 violates hard MAX_SWARM_DEPTH = 2.
    let bad_spawn = wire(
        session,
        1,
        EVENT_SUBAGENT_SPAWN,
        "deep-child",
        json!({
            "session_id": session,
            "handle": "deep-child",
            "task": "illegal recursion",
            "model": "gpt-6.2-sol",
            "depth": 3,
            "lease": TerritoryLease::new("deep-child", "src", TerritoryAccessMode::ReadOnly, 1),
            "budget": { "max_depth": 2, "max_children": 4, "token_cap": 1000, "step_cap": 5 },
        }),
    );
    reducer.reduce(&bad_spawn, &mut view, &theme);

    assert_no_unknown_warning_rows(&view);
    assert!(view.swarm.is_empty());
    assert!(
        reducer
            .diagnostics
            .iter()
            .any(|msg| msg.contains("subagent_spawn ignored")),
        "{:?}",
        reducer.diagnostics
    );
}

#[test]
fn swarm_inspector_renders_cleanly_at_40_80_120_columns_and_ascii_mode_with_zero_overflow() {
    let theme = dark_theme();
    let mut view = ViewState::new(120, 40);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-render";

    let root = spawn_event(
        session,
        "scout-alpha",
        None,
        1,
        "crates/kepik-core",
        TerritoryAccessMode::ReadOnly,
        1,
        "Inspect journal invariants and summarize evidence",
    );
    let child = spawn_event(
        session,
        "patch-beta",
        Some("scout-alpha"),
        2,
        "crates/kepik-tui/src",
        TerritoryAccessMode::ReadWrite,
        2,
        "Render calm swarm cockpit without overflow",
    );
    let child_progress = SubagentProgressEvent {
        schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session.to_owned(),
        handle: "patch-beta".to_owned(),
        step_n: 5,
        tokens_used: 8_420,
        status: "running".to_owned(),
        message: None,
        active_tool: Some("edit".to_owned()),
        blackboard_hits: Some(3),
        extra: BTreeMap::new(),
    };
    let root_report = SubagentReportEnvelope {
        schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session.to_owned(),
        handle: "scout-alpha".to_owned(),
        sections: SubagentReportSections {
            answer: "Journal invariants confirmed.".to_owned(),
            evidence_summary: None,
            artifacts: vec![],
            confidence: ReportConfidence::Medium,
            confidence_note: None,
            open_questions: vec![],
            extra: BTreeMap::new(),
        },
        evidence_refs: vec![EvidenceRef {
            kind: EvidenceKind::Receipt,
            path_or_uri: "receipt-77".to_owned(),
            line_range: None,
            sha256: "998877".to_owned(),
            journal_event_ref: Some("e_77".to_owned()),
            verified: true,
            extra: BTreeMap::new(),
        }],
        report_path: None,
        verified_count: 1,
        unverified_count: 0,
        report_ok: true,
        error: None,
        extra: BTreeMap::new(),
    };

    reducer.reduce(
        &wire(
            session,
            1,
            EVENT_SUBAGENT_SPAWN,
            "scout-alpha",
            serde_json::to_value(&root).unwrap(),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &wire(
            session,
            2,
            EVENT_SUBAGENT_SPAWN,
            "patch-beta",
            serde_json::to_value(&child).unwrap(),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &wire(
            session,
            3,
            EVENT_SUBAGENT_PROGRESS,
            "patch-beta",
            serde_json::to_value(&child_progress).unwrap(),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &wire(
            session,
            4,
            EVENT_SUBAGENT_REPORT,
            "scout-alpha",
            serde_json::to_value(&root_report).unwrap(),
        ),
        &mut view,
        &theme,
    );

    for cols in [40usize, 80, 120] {
        for glyph in [GlyphTier::UnicodeSafe, GlyphTier::Ascii] {
            let first = view.render_swarm_inspector_lines(cols, 36, glyph, &theme);
            let second = view.render_swarm_inspector_lines(cols, 36, glyph, &theme);
            // Strictly deterministic rendering.
            assert_eq!(
                first, second,
                "non-deterministic render at {cols}/{glyph:?}"
            );
            // Zero horizontal overflow on every cell row.
            for (row_idx, line) in first.iter().enumerate() {
                assert!(
                    line.width() <= cols,
                    "row {row_idx} overflowed {cols} cols ({} cells): {line:?}",
                    line.width()
                );
                assert!(
                    !line.contains('\u{1b}'),
                    "raw escape leaked at {cols}/{glyph:?}: {line:?}"
                );
                if glyph == GlyphTier::Ascii {
                    assert!(
                        line.is_ascii(),
                        "non-ASCII output in ASCII mode at {cols} cols: {line:?}"
                    );
                }
            }

            let joined = first.join("\n");
            assert!(joined.contains("Swarm"), "{joined}");
            assert!(joined.contains("scout-alpha"), "{joined}");
            assert!(joined.contains("patch-beta"), "{joined}");
            // Never fabricate percentage progress bars or percentages.
            assert!(
                !joined.contains('%'),
                "swarm inspector must report measured counters, never invented %: {joined}"
            );
            if cols >= 80 {
                // Hierarchy indentation, measured meters, evidence badge, active lease.
                let branch = if glyph == GlyphTier::Ascii {
                    "`- "
                } else {
                    "└─ "
                };
                assert!(joined.contains(branch), "{joined}");
                assert!(joined.contains("steps 5/20"), "{joined}");
                assert!(joined.contains("tokens 8420/50000"), "{joined}");
                assert!(joined.contains("conf medium"), "{joined}");
                assert!(joined.contains("evidence 1 verified"), "{joined}");
                assert!(joined.contains("TERRITORY LEASES (1 active)"), "{joined}");
                assert!(
                    joined.contains("[rw] patch-beta -> crates/kepik-tui/src"),
                    "{joined}"
                );
            }
        }
    }
}

#[test]
fn engine_child_frames_project_the_engine_facts_without_a_vnext_envelope() {
    let theme = dark_theme();
    let mut view = ViewState::new(120, 40);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-engine-child";

    // The engine's live spawn projection: no `lease`, no `budget`, and the
    // resolved caps/mode instead. This is the exact shape
    // `kepik_daemon::wire::event_to_wire` emits for `EngineEvent::SubagentSpawn`.
    let spawn = json!({
        "session_id": "sess-engine-child--sub-t1-1",
        "handle": "sub_1",
        "task": "Audit the settlement predicate",
        "objective": "Name every in-doubt write",
        "deliverable": "a named list",
        "model": "gpt-6.2-sol",
        "mode": "ro",
        "max_steps": 50,
        "timeout_s": 600.0,
        "max_tokens": 40000,
        "source": "engine",
    });
    reducer.reduce(
        &wire(session, 1, EVENT_SUBAGENT_SPAWN, "sub_1", spawn),
        &mut view,
        &theme,
    );

    assert_no_unknown_warning_rows(&view);
    assert!(reducer.diagnostics.is_empty(), "{:?}", reducer.diagnostics);
    assert_eq!(view.swarm.total_spawns, 1);
    let agent = view.swarm.agent("sub_1").expect("engine child projected");
    assert_eq!(agent.status, "running");
    assert!(!agent.terminal);
    assert_eq!(agent.task, "Audit the settlement predicate");
    assert_eq!(
        agent.objective.as_deref(),
        Some("Name every in-doubt write")
    );
    assert_eq!(agent.mode.as_deref(), Some("ro"));
    assert_eq!(
        agent.child_session_id.as_deref(),
        Some("sess-engine-child--sub-t1-1")
    );
    assert_eq!(agent.step_cap, Some(50));
    assert_eq!(agent.token_cap, Some(40_000));
    // The engine frame states no vNext budget or lease; nothing is invented.
    assert!(agent.leases.is_empty());
    assert!(agent.max_depth.is_none());
    assert!(agent.max_children.is_none());
    // The frame states the model the child runs; the projection keeps it.
    assert_eq!(agent.model, "gpt-6.2-sol");

    // The child's reported progress advances the meters. A provider that
    // reports nothing leaves them at zero; these are observations.
    reducer.reduce(
        &wire(
            session,
            2,
            EVENT_SUBAGENT_PROGRESS,
            "sub_1",
            json!({
                "session_id": "sess-engine-child--sub-t1-1",
                "handle": "sub_1",
                "step_n": 3,
                "tokens_used": 12_000,
                "status": "running",
                "active_tool": "read",
                "source": "engine",
            }),
        ),
        &mut view,
        &theme,
    );
    let running = view.swarm.agent("sub_1").expect("engine child retained");
    assert_eq!(running.step_n, 3);
    assert_eq!(running.tokens_used, 12_000);
    assert_eq!(running.active_tool.as_deref(), Some("read"));

    // The engine's one terminal row.
    reducer.reduce(
        &wire(
            session,
            3,
            "subagent_finish",
            "sub_1",
            json!({
                "session_id": "sess-engine-child--sub-t1-1",
                "handle": "sub_1",
                "status": "completed",
                "report_ok": true,
                "error": null,
                "source": "engine",
            }),
        ),
        &mut view,
        &theme,
    );
    assert_no_unknown_warning_rows(&view);
    let agent = view.swarm.agent("sub_1").expect("engine child retained");
    assert!(agent.terminal);
    assert_eq!(agent.status, "completed");
    assert!(agent.terminal_reason.is_none());

    // A stopped child names its cause and never claims success.
    reducer.reduce(
        &wire(
            session,
            3,
            EVENT_SUBAGENT_SPAWN,
            "sub_2",
            json!({
                "session_id": "sess-engine-child--sub-t1-2",
                "handle": "sub_2",
                "task": "second child",
                "mode": "ro",
                "max_steps": 20,
                "source": "engine",
            }),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &wire(
            session,
            4,
            "subagent_finish",
            "sub_2",
            json!({
                "session_id": "sess-engine-child--sub-t1-2",
                "handle": "sub_2",
                "status": "aborted",
                "report_ok": false,
                "error": "subagent turn was cancelled by the parent turn; its partial work is in the child journal",
                "source": "engine",
            }),
        ),
        &mut view,
        &theme,
    );
    let stopped = view.swarm.agent("sub_2").expect("stopped child projected");
    assert!(stopped.terminal);
    assert_eq!(stopped.status, "aborted");
    assert!(
        stopped
            .terminal_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("cancelled by the parent")),
        "{:?}",
        stopped.terminal_reason
    );

    // The inspector renders the engine facts: mode, caps, and the child journal.
    let rendered = view
        .render_swarm_inspector_lines(120, 40, GlyphTier::Ascii, &theme)
        .join("\n");
    assert!(rendered.contains("sub_1"), "{rendered}");
    assert!(rendered.contains("mode ro"), "{rendered}");
    assert!(rendered.contains("steps 3/50"), "{rendered}");
    assert!(rendered.contains("tokens 12000/40000"), "{rendered}");
    assert!(
        rendered.contains("journal: sess-engine-child--sub-t1-1"),
        "{rendered}"
    );
    assert!(rendered.contains("aborted"), "{rendered}");

    // Replaying the same rows is strictly idempotent.
    let snapshot = view.swarm.clone();
    for frame in [
        wire(
            session,
            1,
            EVENT_SUBAGENT_SPAWN,
            "sub_1",
            json!({
                "session_id": "sess-engine-child--sub-t1-1",
                "handle": "sub_1",
                "task": "Audit the settlement predicate",
                "mode": "ro",
                "max_steps": 50,
                "source": "engine",
            }),
        ),
        wire(
            session,
            2,
            "subagent_finish",
            "sub_1",
            json!({
                "session_id": "sess-engine-child--sub-t1-1",
                "handle": "sub_1",
                "status": "completed",
                "source": "engine",
            }),
        ),
    ] {
        reducer.reduce(&frame, &mut view, &theme);
    }
    assert_eq!(view.swarm, snapshot);
}

/// A client that attaches after the turn sees only the durable journal rows,
/// which carry no `source` marker and no vNext envelope. The same projection
/// must come out of that path, or a reconnecting operator would lose every
/// child the engine ran.
#[test]
fn replayed_durable_child_rows_project_the_same_facts() {
    let theme = dark_theme();
    let mut view = ViewState::new(120, 40);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-replay-child";

    let spawn_row = WireEvent::new(
        session,
        7,
        EVENT_SUBAGENT_SPAWN,
        json!({
            "handle": "sub_1",
            "task": "Audit the settlement predicate",
            "session_id": "sess-replay-child-sub-t1-1",
            "model": "gpt-6.2-sol",
            "max_steps": 50,
            "timeout_s": 600.0,
            "max_tokens": 40000,
            "started": 1_700_000_000.0,
            "mode": "ro",
            "objective": "Name every in-doubt write",
            "deliverable": "a named list",
        }),
    );
    reducer.reduce(&spawn_row, &mut view, &theme);

    let agent = view.swarm.agent("sub_1").expect("replayed child projected");
    assert_eq!(agent.task, "Audit the settlement predicate");
    assert_eq!(agent.mode.as_deref(), Some("ro"));
    assert_eq!(
        agent.child_session_id.as_deref(),
        Some("sess-replay-child-sub-t1-1")
    );
    assert_eq!(agent.step_cap, Some(50));
    assert_eq!(agent.token_cap, Some(40_000));
    assert!(agent.leases.is_empty());
    assert!(!agent.terminal);

    let finish_row = WireEvent::new(
        session,
        9,
        "subagent_finish",
        json!({
            "handle": "sub_1",
            "result": "## Answer\nok",
            "report_ok": true,
            "status": "completed",
        }),
    );
    reducer.reduce(&finish_row, &mut view, &theme);

    let agent = view.swarm.agent("sub_1").expect("child retained");
    assert!(agent.terminal);
    assert_eq!(agent.status, "completed");
    assert!(reducer.diagnostics.is_empty(), "{:?}", reducer.diagnostics);
    assert_no_unknown_warning_rows(&view);
}

/// A finish row from before the runner recorded the terminal word still ends
/// the child. The client says "finished" — never "completed", which the row did
/// not claim — while a PRESENT but blank status is malformed and refused.
#[test]
fn a_finish_row_without_a_status_ends_the_child_without_claiming_success() {
    let theme = dark_theme();
    let mut view = ViewState::new(100, 30);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-legacy-finish";

    reducer.reduce(
        &WireEvent::new(
            session,
            1,
            EVENT_SUBAGENT_SPAWN,
            json!({"handle": "sub_1", "task": "legacy", "mode": "ro", "max_steps": 10}),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &WireEvent::new(
            session,
            2,
            "subagent_finish",
            json!({"handle": "sub_1", "error": "budget timeout: 600s"}),
        ),
        &mut view,
        &theme,
    );

    let agent = view.swarm.agent("sub_1").expect("child projected");
    assert!(agent.terminal);
    assert_eq!(agent.status, "finished");
    assert_eq!(
        agent.terminal_reason.as_deref(),
        Some("budget timeout: 600s")
    );
    assert_no_unknown_warning_rows(&view);
    assert!(reducer.diagnostics.is_empty(), "{:?}", reducer.diagnostics);

    // A present-but-blank status is malformed, not "absent".
    reducer.reduce(
        &WireEvent::new(
            session,
            3,
            "subagent_finish",
            json!({"handle": "sub_2", "status": "   "}),
        ),
        &mut view,
        &theme,
    );
    assert!(view.swarm.agent("sub_2").is_none());
    assert!(
        reducer
            .diagnostics
            .iter()
            .any(|msg| msg.contains("subagent_finish ignored")),
        "{:?}",
        reducer.diagnostics
    );
}

#[test]
fn an_engine_child_frame_with_a_blank_handle_is_diagnosed_not_projected() {
    let theme = dark_theme();
    let mut view = ViewState::new(80, 24);
    let mut reducer = ProjectionReducer::default();

    reducer.reduce(
        &wire(
            "sess-bad-engine",
            1,
            "subagent_finish",
            "",
            json!({"handle": "   ", "status": "completed", "source": "engine"}),
        ),
        &mut view,
        &theme,
    );
    assert_no_unknown_warning_rows(&view);
    assert!(view.swarm.is_empty());
    assert!(
        reducer
            .diagnostics
            .iter()
            .any(|msg| msg.contains("subagent_finish ignored")),
        "{:?}",
        reducer.diagnostics
    );
}

#[test]
fn swarm_projection_stays_bounded_under_large_spawn_stream() {
    let theme = dark_theme();
    let mut view = ViewState::new(100, 30);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-bounded";

    for i in 0..(SWARM_MAX_AGENTS + 10) {
        let handle = format!("agent-{i}");
        let spawn = spawn_event(
            session,
            &handle,
            None,
            1,
            &format!("crates/mod-{i}"),
            TerritoryAccessMode::ReadOnly,
            i as u64 + 1,
            "bounded stress check",
        );
        reducer.reduce(
            &wire(
                session,
                (i as u64) * 2 + 1,
                EVENT_SUBAGENT_SPAWN,
                &handle,
                serde_json::to_value(&spawn).unwrap(),
            ),
            &mut view,
            &theme,
        );
        // Complete earlier agents so eviction can replace terminal entries cleanly.
        if i < 10 {
            reducer.reduce(
                &wire(
                    session,
                    (i as u64) * 2 + 2,
                    "subagent_terminal",
                    &handle,
                    json!({
                        "session_id": session,
                        "handle": handle,
                        "status": "completed",
                        "leases_released": 1,
                    }),
                ),
                &mut view,
                &theme,
            );
        }
    }

    assert_no_unknown_warning_rows(&view);
    assert!(view.swarm.agents.len() <= SWARM_MAX_AGENTS);
    assert_eq!(view.swarm.total_spawns, (SWARM_MAX_AGENTS + 10) as u64);
    assert_eq!(view.swarm.omitted_agents, 10);
}
