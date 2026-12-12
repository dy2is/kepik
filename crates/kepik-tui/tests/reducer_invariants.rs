use kepik_tui::{GenerationState, ProjectionReducer, Theme, ViewState};
use kepik_types::WireEvent;
use serde_json::json;

fn live(n: u64, event: &str, payload: serde_json::Value) -> WireEvent {
    WireEvent::live("session", n, event, payload)
}

/// A deterministic projection signature for whole-state comparisons. It covers
/// every field the reducer owns, so two runs over the same sequence must match.
fn signature(view: &ViewState, reducer: &ProjectionReducer) -> String {
    let mut out = String::new();
    out.push_str(&format!("gen={:?};", view.generation));
    out.push_str(&format!("stop={:?};", view.stop_reason));
    out.push_str(&format!("error={:?};", view.latest_error));
    out.push_str(&format!("model={:?};", view.model));
    out.push_str(&format!("queue={};", view.queue_depth));
    out.push_str(&format!("pending={:?};", reducer.pending_gate));
    for turn in &view.turns {
        out.push_str(&format!("T[{}|{}];", turn.is_user, turn.text));
    }
    for entry in &view.entries {
        out.push_str(&format!(
            "E[{}|{:?}|{}|{:?}];",
            entry.id, entry.kind, entry.raw_text, entry.status
        ));
    }
    out
}

#[test]
fn replaying_the_attach_snapshot_twice_is_idempotent() {
    let theme = Theme::load();
    let mut view = ViewState::new(80, 24);
    let mut reducer = ProjectionReducer::default();
    let attach = json!({
        "model": "native-model",
        "running": false,
        "replay": [
            WireEvent::new("session", 1, "turn_start", json!({"turn_id":"t1"})),
            WireEvent::new("session", 2, "user", json!({"text":"hello","turn_id":"t1"})),
            WireEvent::new("session", 3, "assistant_committed", json!({"text":"answer","turn_id":"t1"})),
            WireEvent::new("session", 4, "turn_end", json!({"reason":"done","turn_id":"t1"})),
        ],
        "pending_gates": [],
        "queue": [],
        "queue_revision": 4,
        "todo": [{"text": "ship it", "status": "open"}],
    });

    reducer
        .apply_attach_result(&attach, &mut view, &theme)
        .unwrap();
    let once = signature(&view, &reducer);
    let diagnostics_once = reducer.diagnostics.len();

    reducer
        .apply_attach_result(&attach, &mut view, &theme)
        .unwrap();

    assert_eq!(
        signature(&view, &reducer),
        once,
        "replay must be idempotent"
    );
    assert_eq!(
        reducer.diagnostics.len(),
        diagnostics_once,
        "a clean duplicate replay must not add diagnostics"
    );
}

#[test]
fn the_same_live_sequence_produces_the_same_projection() {
    let theme = Theme::load();
    let sequence = [
        live(1, "turn_start", json!({"turn_id":"t1"})),
        live(
            2,
            "user",
            json!({"text":"hello","turn_id":"t1","accepted_event_n":2}),
        ),
        live(
            3,
            "action",
            json!({"turn_id":"t1","call_id":"c1","tool":"read","arguments":{"path":"a.txt"}}),
        ),
        live(
            4,
            "tool_result",
            json!({"turn_id":"t1","call_id":"c1","status":"ok","text":"body"}),
        ),
        live(5, "assistant_delta", json!({"turn_id":"t1","text":"ans"})),
        live(6, "assistant_delta", json!({"turn_id":"t1","text":"wer"})),
        live(
            7,
            "turn_end",
            json!({"reason":"done","status":"done","turn_id":"t1","reply":"answer"}),
        ),
    ];

    let mut first_view = ViewState::new(80, 24);
    let mut first = ProjectionReducer::default();
    for event in &sequence {
        first.reduce(event, &mut first_view, &theme);
    }

    let mut second_view = ViewState::new(80, 24);
    let mut second = ProjectionReducer::default();
    for event in &sequence {
        second.reduce(event, &mut second_view, &theme);
    }

    assert_eq!(
        signature(&first_view, &first),
        signature(&second_view, &second)
    );
}

#[test]
fn unknown_events_are_retained_once_and_deduped_on_replay() {
    let theme = Theme::load();
    let mut view = ViewState::new(80, 24);
    let mut reducer = ProjectionReducer::default();
    let unknown = live(1, "future_status", json!({"new": true}));

    reducer.reduce(&unknown, &mut view, &theme);
    reducer.reduce(&unknown, &mut view, &theme);

    let unknown_rows = view
        .entries
        .iter()
        .filter(|entry| entry.id.starts_with("unknown:"))
        .count();
    assert_eq!(unknown_rows, 1, "one unknown frame is one diagnostic row");
    assert_eq!(
        reducer
            .diagnostics
            .iter()
            .filter(|line| line.contains("unknown daemon event"))
            .count(),
        1,
        "the duplicate unknown frame must not warn twice"
    );
}

#[test]
fn late_older_turn_start_does_not_reset_current_projection() {
    let theme = Theme::load();
    let mut view = ViewState::new(80, 24);
    let mut reducer = ProjectionReducer::default();

    reducer.reduce(
        &live(20, "turn_start", json!({"turn_id": "turn-current"})),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &live(
            21,
            "assistant_delta",
            json!({"turn_id": "turn-current", "text": "current answer"}),
        ),
        &mut view,
        &theme,
    );

    // This frame belongs to an older turn whose start was not observed before
    // the current projection. Its lower transport position must not reset the
    // current response anchor or turn state.
    reducer.reduce(
        &live(10, "turn_start", json!({"turn_id": "turn-older"})),
        &mut view,
        &theme,
    );

    reducer.reduce(
        &live(
            11,
            "assistant_delta",
            json!({"turn_id": "turn-older", "text": "stale answer"}),
        ),
        &mut view,
        &theme,
    );

    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.turns[0].text, "current answer");
    assert!(!view.turns[0].is_user);
    // The current turn is still streaming; the stale boundary must not have
    // reset it back to `Waiting`, and the stale delta must not append a row.
    assert_eq!(view.generation, GenerationState::Generating);
    assert_eq!(
        reducer.diagnostics,
        [
            "turn frame older than the current turn boundary ignored",
            "turn frame older than the current turn boundary ignored"
        ]
    );
}

#[test]
fn late_older_turn_end_cannot_close_current_projection() {
    let theme = Theme::load();
    let mut view = ViewState::new(80, 24);
    let mut reducer = ProjectionReducer::default();

    reducer.reduce(
        &live(20, "turn_start", json!({"turn_id": "turn-current"})),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &live(
            21,
            "assistant_delta",
            json!({"turn_id": "turn-current", "text": "current answer"}),
        ),
        &mut view,
        &theme,
    );

    // A delayed terminal frame from an older turn must not stop the active
    // response or replace its answer with the stale reply.
    reducer.reduce(
        &live(
            10,
            "turn_end",
            json!({
                "turn_id": "turn-older",
                "reason": "done",
                "status": "done",
                "reply": "stale answer"
            }),
        ),
        &mut view,
        &theme,
    );

    assert_eq!(view.generation, GenerationState::Generating);
    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.turns[0].text, "current answer");
    assert_eq!(view.stop_reason, None);
    assert_eq!(
        reducer.diagnostics,
        ["turn frame older than the current turn boundary ignored"]
    );
}

#[test]
fn rejected_turn_start_does_not_advance_the_live_boundary() {
    let theme = Theme::load();
    let mut view = ViewState::new(80, 24);
    let mut reducer = ProjectionReducer::default();
    reducer
        .apply_attach_result(
            &json!({
                "running": true,
                "context": {
                    "request_id": "r-current", "turn_id": "current", "context_n": 15,
                    "context_window": 200, "context_usage": {"input_tokens": 100}
                }
            }),
            &mut view,
            &theme,
        )
        .unwrap();

    reducer.reduce(
        &live(
            50,
            "turn_start",
            json!({"turn_id": "old", "context_boundary_n": 5}),
        ),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &live(
            42,
            "assistant_delta",
            json!({"turn_id": "current", "text": "current answer"}),
        ),
        &mut view,
        &theme,
    );

    assert_eq!(view.generation, GenerationState::Generating);
    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.turns[0].text, "current answer");
    assert_eq!(
        reducer.diagnostics,
        ["turn_start for an older request boundary ignored"]
    );
}

#[test]
fn reconnect_with_restarted_live_counters_does_not_fence_current_frames() {
    let theme = Theme::load();
    let mut view = ViewState::new(80, 24);
    let mut reducer = ProjectionReducer::default();

    // First connection pushes the live boundary high with its own counters.
    reducer.reduce(
        &live(900, "turn_start", json!({"turn_id": "t-before-disconnect"})),
        &mut view,
        &theme,
    );

    // Reconnect replays an authoritative journal prefix whose positions are
    // journal numbers, then a live tail whose socket counters restart low.
    reducer
        .apply_attach_result(
            &json!({
                "running": true,
                "replay": [
                    WireEvent::new("session", 41, "turn_start", json!({"turn_id":"t-replay"})),
                    WireEvent::new("session", 42, "assistant_delta", json!({"turn_id":"t-replay","text":"replayed"}))
                ],
                "live_tail": [
                    WireEvent::new("session", 43, "turn_start", json!({"turn_id":"t-live"})),
                    WireEvent::new("session", 44, "assistant_delta", json!({"turn_id":"t-live","text":"tail"}))
                ]
            }),
            &mut view,
            &theme,
        )
        .unwrap();

    // New live frames on the fresh socket restart at a low transport counter.
    reducer.reduce(
        &live(1, "turn_start", json!({"turn_id": "t-current"})),
        &mut view,
        &theme,
    );
    reducer.reduce(
        &live(
            2,
            "assistant_delta",
            json!({"turn_id": "t-current", "text": "current answer"}),
        ),
        &mut view,
        &theme,
    );

    // The restarted counter must not be mistaken for a stale frame and fenced.
    assert_eq!(view.generation, GenerationState::Generating);
    assert!(view
        .turns
        .iter()
        .any(|turn| !turn.is_user && turn.text == "current answer"));
}
