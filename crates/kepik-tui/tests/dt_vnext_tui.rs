//! DeepThink vNext TUI projection, Reasoning / Sources Inspector tab, and Semantic Tool Cards tests (Lane 4).

use kepik_tui::capability::GlyphTier;
use kepik_tui::state::{DeepThinkDepth, DeepThinkPhase, EntryKind};
use kepik_tui::{ProjectionReducer, Theme, ThemeMode, ViewState};
use kepik_types::WireEvent;
use serde_json::json;
use unicode_width::UnicodeWidthStr;

fn dark_theme() -> Theme {
    Theme::select_mode(ThemeMode::Dark).expect("dark theme loads")
}

fn wire(session_id: &str, event_n: u64, kind: &str, payload: serde_json::Value) -> WireEvent {
    WireEvent::live(session_id, event_n, kind, payload)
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
fn tui_reducer_handles_deepthink_wire_events_without_warning_fallback() {
    let theme = dark_theme();
    let mut view = ViewState::new(120, 36);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-dt-1";

    let events = vec![
        wire(
            session,
            1,
            "dt_route",
            json!({
                "run": "run-001",
                "domain": "code",
                "effort": "high",
                "stakes": "critical",
                "depth": "D3",
                "probes_allowed": 5,
                "seconds_allowed": 120
            }),
        ),
        wire(
            session,
            2,
            "dt_phase",
            json!({
                "run": "run-001",
                "phase": "research",
                "depth": "D3",
                "quota_note": "verified fresh"
            }),
        ),
        wire(
            session,
            3,
            "dt_candidate",
            json!({
                "run": "run-001",
                "cid": "cand-a",
                "claim": "CAS collision check requires O_NOFOLLOW [E:sha256:abc123#10]",
                "status": "proposed"
            }),
        ),
        wire(
            session,
            4,
            "dt_probe",
            json!({
                "run": "run-001",
                "probe_id": "probe-1",
                "cid": "cand-a",
                "verdict": "PASS",
                "summary": "verified O_NOFOLLOW defense [E:sha256:def456#25]",
                "independent_sources": 3,
                "total_sources": 3
            }),
        ),
        wire(
            session,
            5,
            "dt_scratch",
            json!({
                "run": "run-001",
                "path": "scratch/cas_audit.rs",
                "digest": "b52789abcdef",
                "bytes": 1024,
                "note": "scratchpad snapshot [E:sha256:789ghi]"
            }),
        ),
        wire(
            session,
            6,
            "dt_nullspace",
            json!({
                "run": "run-001",
                "tag": "dead_end",
                "branch": "cand-b",
                "reason": "omitted duplicate shingle validation due to MinHash overlap"
            }),
        ),
        wire(
            session,
            7,
            "dt_score",
            json!({
                "run": "run-001",
                "converged": true,
                "survivors": 1,
                "killed_by_probe": 0,
                "summary": "all claims verified via CRAF clean-room audit"
            }),
        ),
    ];

    for event in &events {
        let roundtripped: WireEvent =
            serde_json::from_str(&serde_json::to_string(event).unwrap()).unwrap();
        reducer.reduce(&roundtripped, &mut view, &theme);
    }

    assert_no_unknown_warning_rows(&view);
    assert!(reducer.diagnostics.is_empty(), "{:?}", reducer.diagnostics);
    assert_eq!(view.deepthink.run_id.as_deref(), Some("run-001"));
    assert_eq!(view.deepthink.depth, Some(DeepThinkDepth::D3));
    assert_eq!(view.deepthink.phase, Some(DeepThinkPhase::Synthesize));
    assert!(view.deepthink.closed);
    assert_eq!(view.deepthink.candidates.len(), 1);
    assert_eq!(view.deepthink.probes.len(), 1);
    assert_eq!(view.deepthink.scratch_refs.len(), 1);
    assert_eq!(view.deepthink.nullspace.len(), 1);
    assert!(view.deepthink.provenance.len() >= 2);
}

#[test]
fn inspector_reasoning_tab_renders_provenance_and_nullspace() {
    let theme = dark_theme();
    let mut view = ViewState::new(120, 40);
    let mut reducer = ProjectionReducer::default();
    let session = "sess-dt-insp";

    reducer.reduce(
        &wire(
            session,
            1,
            "dt_route",
            json!({
                "run": "run-insp",
                "depth": "D2",
                "domain": "security"
            }),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &wire(
            session,
            2,
            "dt_scratch",
            json!({
                "run": "run-insp",
                "path": "scratch/audit_log.rs",
                "digest": "1234567890ab",
                "bytes": 512
            }),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &wire(
            session,
            3,
            "dt_nullspace",
            json!({
                "run": "run-insp",
                "tag": "omitted_echo",
                "reason": "syndicated press release filtered by MinHash shingle overlap"
            }),
        ),
        &mut view,
        &theme,
    );

    view.open_reasoning_inspector();

    for (cols, rows) in [(80, 26), (120, 36)] {
        for glyph in [GlyphTier::Ascii, GlyphTier::UnicodeSafe] {
            let rendered = view.render_reasoning_inspector_lines(cols, rows, glyph, &theme);
            let combined = rendered.join("\n");
            assert!(
                combined.contains("Reasoning"),
                "missing tab header at {cols}x{rows} {glyph:?}: {combined}"
            );
            assert!(
                combined.contains("regime D2"),
                "missing regime at {cols}x{rows} {glyph:?}: {combined}"
            );
            assert!(
                combined.contains("scratch/audit_log.rs"),
                "missing scratch ref at {cols}x{rows} {glyph:?}: {combined}"
            );
            assert!(
                combined.contains("omitted_echo"),
                "missing nullspace at {cols}x{rows} {glyph:?}: {combined}"
            );
            for line in &rendered {
                assert!(
                    line.width() <= cols,
                    "line overflow at {cols} cols: width {} > {cols} for {line:?}",
                    line.width()
                );
            }
        }
    }
}

#[test]
fn tool_card_renders_falsification_and_scratchpad_cards() {
    let theme = dark_theme();
    let probe_entry = kepik_tui::state::LedgerEntry {
        id: "dt-probe:probe-1".into(),
        raw_text: "verified O_NOFOLLOW defense [E:sha256:def456#25]".into(),
        label: Some("dt_probe probe-1 [sources:3/3]".into()),
        kind: EntryKind::Activity { marker: '>' },
        status: Some("PASS".into()),
        receipt_id: None,
        diff: None,
        diff_additions: None,
        diff_deletions: None,
        output_omitted_chars: None,
    };
    let lines =
        ViewState::render_tool_card_lines(&probe_entry, 80, GlyphTier::UnicodeSafe, true, &theme);
    let rendered = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.text.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("PASS"), "missing PASS chip: {rendered}");
    assert!(
        rendered.contains("sources 3/3 independent"),
        "missing MinHash independence badge: {rendered}"
    );

    let scratch_entry = kepik_tui::state::LedgerEntry {
        id: "dt-scratch:sess-1".into(),
        raw_text: "cas b52789abcdef · 1024 B · snapshot".into(),
        label: Some("dt_scratch scratch/cas_audit.rs".into()),
        kind: EntryKind::Activity { marker: '>' },
        status: Some("SNAPSHOT".into()),
        receipt_id: None,
        diff: None,
        diff_additions: None,
        diff_deletions: None,
        output_omitted_chars: None,
    };
    let scratch_lines =
        ViewState::render_tool_card_lines(&scratch_entry, 80, GlyphTier::UnicodeSafe, true, &theme);
    let scratch_rendered = scratch_lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.text.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        scratch_rendered.contains("SNAPSHOT"),
        "missing SNAPSHOT chip: {scratch_rendered}"
    );
    assert!(
        scratch_rendered.contains("scratch/cas_audit.rs"),
        "missing scratch path: {scratch_rendered}"
    );
}
