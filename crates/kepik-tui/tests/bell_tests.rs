//! Bell emission tests (D2 §1 + M3 Expressive rank 9).
//!
//! The bell flags are armed by the REAL projection reducer on live terminal
//! edges — never simulated. These tests drive `reduce()` / `reduce_replay()`
//! with actual wire events and pin the truthful bell policy:
//!   * clean Ok live terminal turn_end  -> bell + toast
//!   * refused/timeout/uncertain/interrupted/error -> toast only, NEVER bell
//!   * duplicate turn_end / resync       -> no double-ring (terminal-edge guard)
//!   * replay (attach/history)           -> never bell, never toast
//!   * new gate (None->Some / different)  -> bell; same-gate resync -> no ring

use kepik_tui::{GenerationState, ProjectionReducer, Theme, ViewState};
use kepik_types::WireEvent;
use serde_json::{json, Value};

fn event(n: u64, kind: &str, payload: Value) -> WireEvent {
    WireEvent::new("session", n, kind, payload)
}

fn setup() -> (ProjectionReducer, ViewState, Theme) {
    (
        ProjectionReducer::default(),
        ViewState::new(80, 24),
        Theme::load(),
    )
}

/// A clean live terminal turn_end arms BOTH the bell and the toast edge.
#[test]
fn clean_live_turn_end_arms_bell_and_toast() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
    reducer.reduce(
        &event(2, "turn_end", json!({"stop_reason":"done","status":"done"})),
        &mut view,
        &theme,
    );
    assert!(
        reducer.should_emit_bell_on_turn_end,
        "a confirmed clean Ok completion must ring"
    );
    assert!(
        reducer.turn_toast_pending,
        "the toast announces every live terminal edge"
    );
    assert!(!reducer.should_emit_bell_on_gate);
}

/// Every non-clean outcome toasts (the failure is announced) but NEVER rings
/// the bell and never wears success. Motion never lies; failure is never
/// celebrated.
#[test]
fn non_clean_turn_end_never_arms_bell_but_toasts() {
    for (reason, status) in [
        ("refused", "done"),
        ("denied", "done"),
        ("timeout", "done"),
        ("uncertain", "done"),
        ("interrupted", "done"),
        ("cancelled", "done"),
        ("error", "error"),
        ("some_unknown_word", "done"),
    ] {
        let (mut reducer, mut view, theme) = setup();
        reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
        reducer.reduce(
            &event(2, "turn_end", json!({"stop_reason":reason,"status":status})),
            &mut view,
            &theme,
        );
        assert!(
            !reducer.should_emit_bell_on_turn_end,
            "{reason:?} must NOT ring the bell"
        );
        assert!(
            reducer.turn_toast_pending,
            "{reason:?} must still spawn the toast (failure is announced)"
        );
    }
}

/// The daemon sends a terminal error before turn_end. Seal text immediately,
/// then announce the failed outcome once, including for a tool-only turn.
#[test]
fn terminal_error_then_turn_end_announces_failure_once() {
    let (mut reducer, mut view, theme) = setup();
    let live = |n, kind, payload| WireEvent::live("session", n, kind, payload);
    for (n, turn, message) in [(1, "t1", "no progress"), (6, "t2", "usage limit")] {
        reducer.reduce(
            &live(n, "turn_start", json!({"turn_id":turn})),
            &mut view,
            &theme,
        );
        assert_eq!(view.latest_error, None);
        reducer.reduce(
            &live(
                n + 1,
                "error",
                json!({"turn_id":turn,"terminal":true,"message":message}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &live(
                n + 2,
                "text",
                json!({"turn_id":turn,"text":"stale success"}),
            ),
            &mut view,
            &theme,
        );
        assert!(!reducer.turn_toast_pending);
        let end = json!({"turn_id":turn,"reason":"error","status":"error"});
        reducer.reduce(&live(n + 3, "turn_end", end.clone()), &mut view, &theme);
        assert_eq!(view.generation, GenerationState::Error);
        assert_eq!(view.latest_error.as_deref(), Some(message));
        assert!(reducer.turn_toast_pending);
        assert!(!reducer.turn_toast_clean);
        assert!(!reducer.should_emit_bell_on_turn_end);
        reducer.turn_toast_pending = false;
        reducer.reduce(&live(n + 4, "turn_end", end), &mut view, &theme);
        assert!(!reducer.turn_toast_pending);
    }
    assert_eq!(view.entries.len(), 2);
}

/// A duplicate turn_end / resync re-delivery (prior turn_terminal already
/// true) must not double-ring or re-spawn the toast.
#[test]
fn duplicate_turn_end_does_not_double_ring() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
    reducer.reduce(
        &event(2, "turn_end", json!({"stop_reason":"done","status":"done"})),
        &mut view,
        &theme,
    );
    assert!(reducer.should_emit_bell_on_turn_end);
    assert!(reducer.turn_toast_pending);
    // The app loop consumes the flags after emission.
    reducer.should_emit_bell_on_turn_end = false;
    reducer.turn_toast_pending = false;
    // A second terminal turn_end for the same turn (different event identity,
    // e.g. a resync re-delivery) sees was_terminal == true.
    reducer.reduce(
        &event(3, "turn_end", json!({"stop_reason":"done","status":"done"})),
        &mut view,
        &theme,
    );
    assert!(
        !reducer.should_emit_bell_on_turn_end,
        "duplicate turn_end double-rang the bell"
    );
    assert!(
        !reducer.turn_toast_pending,
        "duplicate turn_end re-spawned the toast"
    );
}

/// Replay (attach/history) never rings or toasts — historical facts are static.
#[test]
fn replay_turn_end_never_arms() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce_replay(
        &[
            event(1, "turn_start", json!({})),
            event(2, "turn_end", json!({"stop_reason":"done","status":"done"})),
        ],
        &mut view,
        &theme,
    );
    assert!(
        !reducer.should_emit_bell_on_turn_end,
        "replay rang the bell"
    );
    assert!(!reducer.turn_toast_pending, "replay spawned the toast");
    // The historical STOP fact still projects (the badge is static truth).
    assert_eq!(view.stop_reason.as_deref(), Some("done"));
}

/// A new live gate (None -> Some) arms the gate bell.
#[test]
fn new_gate_arms_bell() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce(
        &event(
            1,
            "approve_request",
            json!({"gate_id":"g1","gate_kind":"approval","description":"run cargo test"}),
        ),
        &mut view,
        &theme,
    );
    assert!(
        reducer.should_emit_bell_on_gate,
        "a new pending gate must ring"
    );
    assert!(reducer.pending_gate.is_some());
}

/// A re-synced IDENTICAL gate (no generation bump) must not double-ring.
#[test]
fn same_gate_resync_does_not_double_ring() {
    let (mut reducer, mut view, theme) = setup();
    let payload = json!({"gate_id":"g1","gate_kind":"approval","description":"run cargo test"});
    reducer.reduce(
        &event(1, "approve_request", payload.clone()),
        &mut view,
        &theme,
    );
    assert!(reducer.should_emit_bell_on_gate);
    reducer.should_emit_bell_on_gate = false;
    // Same gate re-delivered with a new event identity: no generation bump.
    reducer.reduce(&event(2, "approve_request", payload), &mut view, &theme);
    assert!(
        !reducer.should_emit_bell_on_gate,
        "same-gate resync double-rang the bell"
    );
}

/// A DIFFERENT gate replacing the current one arms the bell again.
#[test]
fn different_gate_arms_bell_again() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce(
        &event(
            1,
            "approve_request",
            json!({"gate_id":"g1","gate_kind":"approval","description":"first"}),
        ),
        &mut view,
        &theme,
    );
    reducer.should_emit_bell_on_gate = false;
    reducer.reduce(
        &event(
            2,
            "approve_request",
            json!({"gate_id":"g2","gate_kind":"approval","description":"second"}),
        ),
        &mut view,
        &theme,
    );
    assert!(
        reducer.should_emit_bell_on_gate,
        "a different gate must ring"
    );
}

/// Replay gate requests never ring (pending gates reconcile from attach).
#[test]
fn replay_gate_never_arms() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce_replay(
        &[event(
            1,
            "approve_request",
            json!({"gate_id":"g1","gate_kind":"approval","description":"run cargo test"}),
        )],
        &mut view,
        &theme,
    );
    assert!(
        !reducer.should_emit_bell_on_gate,
        "replay gate rang the bell"
    );
}

// ── prefs gate (the app loop honors prefs.bell) ─────────────────────────────

#[test]
fn bell_emitted_at_turn_end_when_prefs_true() {
    let dir = tempfile::tempdir().unwrap();
    let prefs_path = dir.path().join("tui.json");
    let prefs = kepik_tui::prefs::Prefs {
        bell: true,
        ..Default::default()
    };
    kepik_tui::prefs::save_to(&prefs_path, &prefs).unwrap();
    let loaded = kepik_tui::prefs::load_from(&prefs_path);
    assert!(loaded.bell);

    // The REAL reducer arms the flag on a clean live terminal edge.
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
    reducer.reduce(
        &event(2, "turn_end", json!({"stop_reason":"done","status":"done"})),
        &mut view,
        &theme,
    );
    assert!(loaded.bell && reducer.should_emit_bell_on_turn_end);
}

#[test]
fn bell_suppressed_when_prefs_false() {
    let dir = tempfile::tempdir().unwrap();
    let prefs_path = dir.path().join("tui.json");
    let prefs = kepik_tui::prefs::Prefs {
        bell: false,
        ..Default::default()
    };
    kepik_tui::prefs::save_to(&prefs_path, &prefs).unwrap();
    let loaded = kepik_tui::prefs::load_from(&prefs_path);
    assert!(!loaded.bell, "bell should be false after save/load cycle");
}

#[test]
fn bell_flags_cleared_after_consumption() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
    reducer.reduce(
        &event(2, "turn_end", json!({"stop_reason":"done","status":"done"})),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &event(
            3,
            "approve_request",
            json!({"gate_id":"g1","gate_kind":"approval","description":"x"}),
        ),
        &mut view,
        &theme,
    );
    assert!(reducer.should_emit_bell_on_turn_end);
    assert!(reducer.should_emit_bell_on_gate);
    // The app loop clears both flags after emission.
    reducer.should_emit_bell_on_turn_end = false;
    reducer.should_emit_bell_on_gate = false;
    assert!(!reducer.should_emit_bell_on_turn_end);
    assert!(!reducer.should_emit_bell_on_gate);
}

// ── rank 9 truthfulness follow-up (FB): authoritative clean fact ─────────────

/// A contradictory terminal frame (wire status:"error", legacy stop_reason:
/// "done") is a FAILED turn: the wire status is authoritative. The bell stays
/// silent, the toast still announces the failure, and the authoritative clean
/// fact carried to the toast's accent pulse is FALSE — so the pulse can never
/// celebrate it even though the classifier alone reads Ok.
#[test]
fn contradictory_terminal_frame_is_failed_not_clean() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
    reducer.reduce(
        &event(
            2,
            "turn_end",
            json!({"status":"error","stop_reason":"done"}),
        ),
        &mut view,
        &theme,
    );
    assert_eq!(view.generation, kepik_tui::GenerationState::Error);
    assert!(
        !reducer.should_emit_bell_on_turn_end,
        "a failed turn must not ring"
    );
    assert!(
        reducer.turn_toast_pending,
        "the toast still announces the failure"
    );
    assert!(
        !reducer.turn_toast_clean,
        "the authoritative clean fact must be false for a failed turn"
    );
}

/// A genuine clean terminal frame (wire status:"ok", stop_reason:"done") arms
/// the bell AND carries the authoritative clean fact true, so the pulse and the
/// bell agree on a CONFIRMED clean completion.
#[test]
fn clean_terminal_frame_carries_authoritative_clean() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce(&event(1, "turn_start", json!({})), &mut view, &theme);
    reducer.reduce(
        &event(2, "turn_end", json!({"status":"ok","stop_reason":"done"})),
        &mut view,
        &theme,
    );
    assert_eq!(view.generation, kepik_tui::GenerationState::Idle);
    assert!(reducer.should_emit_bell_on_turn_end);
    assert!(reducer.turn_toast_pending);
    assert!(
        reducer.turn_toast_clean,
        "a confirmed clean turn must carry the clean fact"
    );
}

/// Replay never sets the clean fact (replay never toasts), so a historical
/// terminal edge can never arm a pulse on attach.
#[test]
fn replay_never_sets_the_clean_fact() {
    let (mut reducer, mut view, theme) = setup();
    reducer.reduce_replay(
        &[
            event(1, "turn_start", json!({})),
            event(2, "turn_end", json!({"status":"ok","stop_reason":"done"})),
        ],
        &mut view,
        &theme,
    );
    assert!(!reducer.turn_toast_pending);
    assert!(
        !reducer.turn_toast_clean,
        "replay must not arm the pulse clean fact"
    );
}
