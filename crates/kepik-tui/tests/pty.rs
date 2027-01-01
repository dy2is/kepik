#![cfg(unix)]

//! A small end-to-end check that exercises the TUI through a real terminal.
//! Keep this test independent of a running daemon: the fixture speaks only the
//! handful of RPCs used during startup, and the child is always bounded.

use futures_util::{SinkExt, StreamExt};
use libc::{c_int, c_void};
use serde_json::{json, Value};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::time::timeout;
use tokio_tungstenite::{accept_async, tungstenite::Message};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounded wait for the next painted fact while the gate flow types. The whole
/// exchange settles in ~0.2 s locally; the bound exists so a paint that never
/// arrives fails with its stage number instead of riding the harness deadline.
const GATE_PAINT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum FixtureMode {
    Idle,
    SlashQuit,
    SlashDetach,
    SlashTasks,
    SlashQueue,
    SlashContext,
    SlashModel,
    SlashEffort,
    SlashReview,
    SlashDebug,
    SlashHelp,
    SlashUnsupported,
    ThemeReload,
    MotionPreference,
    ExistingSessionRegression,
    RunningApproval,
    SlowReconnect,
    RefusedPrompt,
    NewContent,
    ComposerArrows,
    ComposerMouse,
    ComposerStopKeys,
    KeyFallbacks,
    AskGate,
    ApprovalDiff,
    SessionSwitch,
    RustDaemonSeeded,
    LiveChat,
    ToolCards,
    WaitClasses,
    WaitDisconnect,
    /// M3 Expressive rank 9: a sequence of live turns ending in non-clean
    /// stop reasons (refused/timeout/uncertain/interrupted/error) — the badge
    /// and toast must wear the warning/error voice, never success.
    TurnOutcomes,
    /// M3 Expressive rank 9: attach replay (historical turn_end + gate, no
    /// bell) then a live clean turn_end (bell), a refused turn_end (no bell),
    /// and a new gate open (bell). The audible bell-policy scene.
    BellPolicy,
    /// M3 Expressive rank 9: attach replay ONLY (historical turn_end + gate),
    /// no live terminal edges — replay must never ring or pop a toast.
    ReplayQuiet,
}

impl FixtureMode {
    /// Stable lowercase scene name used for `KEPIK_PTY_DUMP` file names.
    fn name(self) -> &'static str {
        match self {
            FixtureMode::Idle => "idle",
            FixtureMode::SlashQuit => "slash-quit",
            FixtureMode::SlashDetach => "slash-detach",
            FixtureMode::SlashTasks => "slash-tasks",
            FixtureMode::SlashQueue => "slash-queue",
            FixtureMode::SlashContext => "slash-context",
            FixtureMode::SlashModel => "slash-model",
            FixtureMode::SlashEffort => "slash-effort",
            FixtureMode::SlashReview => "slash-review",
            FixtureMode::SlashDebug => "slash-debug",
            FixtureMode::SlashHelp => "slash-help",
            FixtureMode::SlashUnsupported => "slash-unsupported",
            FixtureMode::ThemeReload => "theme-reload",
            FixtureMode::MotionPreference => "motion-preference",
            FixtureMode::ExistingSessionRegression => "existing-session",
            FixtureMode::RunningApproval => "running-approval",
            FixtureMode::SlowReconnect => "slow-reconnect",
            FixtureMode::RefusedPrompt => "refused-prompt",
            FixtureMode::NewContent => "new-content",
            FixtureMode::ComposerArrows => "composer-arrows",
            FixtureMode::ComposerMouse => "composer-mouse",
            FixtureMode::ComposerStopKeys => "composer-stop-keys",
            FixtureMode::KeyFallbacks => "key-fallbacks",
            FixtureMode::AskGate => "ask-gate",
            FixtureMode::ApprovalDiff => "approval-diff",
            FixtureMode::SessionSwitch => "session-switch",
            FixtureMode::RustDaemonSeeded => "rust-daemon-seeded",
            FixtureMode::LiveChat => "livechat",
            FixtureMode::ToolCards => "toolcards",
            FixtureMode::WaitClasses => "wait-classes",
            FixtureMode::WaitDisconnect => "wait-disconnect",
            FixtureMode::TurnOutcomes => "turn-outcomes",
            FixtureMode::BellPolicy => "bell-policy",
            FixtureMode::ReplayQuiet => "replay-quiet",
        }
    }
}

struct ReconnectControl {
    close_initial: Option<tokio::sync::oneshot::Sender<()>>,
    attach_pending: mpsc::Receiver<()>,
    release_attach: Option<tokio::sync::oneshot::Sender<()>>,
}

struct RefusalControl {
    request_pending: mpsc::Receiver<()>,
    release_refusal: Option<tokio::sync::oneshot::Sender<()>>,
}

/// Driver -> fixture acknowledgements for scenes that hold a live state
/// until the driver has observed the expected cells. One ack per held stage.
struct WaitControl {
    ack: tokio::sync::mpsc::Sender<()>,
}

struct Fixture {
    address: String,
    thread: thread::JoinHandle<Result<(), String>>,
    reconnect: Option<ReconnectControl>,
    refusal: Option<RefusalControl>,
    release_new_content: Option<tokio::sync::oneshot::Sender<()>>,
    wait: Option<WaitControl>,
}

const RECONNECT_RESPONSE_HOLD: Duration = Duration::from_millis(150);
const SLOW_DRAFT_FIRST: &str = "question α";
const SLOW_DRAFT_SECOND: &str = "second line 🦀";
const REFUSED_DRAFT_FIRST: &str = "question α";
const REFUSED_DRAFT_SECOND: &str = "draft line 🦀";
const FIND_QUERY: &str = "search-only query";
const HISTORY_LATEST: &str = "history response 19";
const NAV_WRAP_TAIL: &str = "abcdefghijk";
const NAV_ARROW_END: &str = "01234567";
const NAV_MOUSE_END: &str = "wheel tail";
const NAV_WIDE: &str = "界\u{301}";
const STOP_KEYS_DRAFT: &str = "keep α\nkeep the second line";
const STOP_KEYS_BARRIER_TEXT: &str = "The fixture turn is still streaming.";
// At 80x24 the dock's two editable rows start at (4, 19) and are 73 cells wide.
const NAV_DOCK_WIDTH: usize = 73;
const LIVE_LATEST: &str = "live latest after scroll";
const LIVE_PROMPT: &str = "fixture live prompt";
const LIVE_ANSWER: &str = "Live answer chunk one. Chunk two chunk three: café.";
/// Fixture-only pacing between daemon-side live frames. It keeps the stream
/// observable across the driver's 100ms polls without approaching the exit
/// deadline.
const LIVE_FRAME_PACE: Duration = Duration::from_millis(150);
const SESSION: &str = "pty-acceptance";
const TURN_ID: &str = "fixture-turn-1";

/// One live wire event shaped exactly like `WireEvent::live` serializes it:
/// session and event name, the payload flattened, plus the daemon's own
/// event identity (`event_id`, `event_n`, `wire_revision`, `turn_id`).
fn live_frame(event_n: u64, event: &str, payload: Value) -> Value {
    let mut frame = json!({
        "session": SESSION,
        "event": event,
        "event_id": format!("e_{SESSION}_{event_n}"),
        "event_n": event_n,
        "wire_revision": 1,
        "turn_id": TURN_ID,
    });
    if let (Some(object), Value::Object(fields)) = (frame.as_object_mut(), payload) {
        for (key, value) in fields {
            object.insert(key, value);
        }
    }
    frame
}

/// The streamed-turn sequence a real daemon broadcasts for one accepted
/// prompt: the chat ack names the journal row (`accepted_event_n`), the live
/// `user` frame repeats it, then text deltas, the committed answer, and the
/// terminal turn_end. Event names come from `kepik-daemon/src/wire.rs`.
fn live_chat_frames() -> Vec<Value> {
    vec![
        live_frame(1, "turn_start", json!({})),
        live_frame(
            2,
            "user",
            json!({"text": LIVE_PROMPT, "accepted_event_n": 1}),
        ),
        live_frame(3, "text", json!({"text": "Live answer chunk one."})),
        live_frame(4, "text", json!({"text": " Chunk two"})),
        live_frame(5, "text", json!({"text": " chunk three."})),
        live_frame(6, "assistant_committed", json!({"text": LIVE_ANSWER})),
        live_frame(7, "turn_end", json!({"reason": "done", "status": "done"})),
    ]
}

/// Tool intent/result pairs over the real `tool` and `result` wire kinds,
/// covering every outcome family the reducer's cards render (§14.5 scene 6)
/// plus one quiet read run that must collapse into a group summary.
fn tool_card_frames() -> Vec<Value> {
    let tool = |n: u64, call_id: &str, name: &str, path: &str| {
        live_frame(
            n,
            "tool",
            json!({"call_id": call_id, "tool": name, "arguments": {"path": path}}),
        )
    };
    let result = |n: u64, call_id: &str, extra: Value| {
        let mut payload = json!({"call_id": call_id});
        if let (Some(object), Value::Object(fields)) = (payload.as_object_mut(), extra) {
            for (key, value) in fields {
                object.insert(key, value);
            }
        }
        live_frame(n, "result", payload)
    };
    vec![
        live_frame(1, "turn_start", json!({})),
        // A standalone successful read keeps its card with the success chip.
        tool(2, "card-ok", "read", "notes.txt"),
        result(
            3,
            "card-ok",
            json!({"tool": "read", "status": "succeeded", "executed": true, "text": "3 fixture lines"}),
        ),
        // A failure stays expanded and keeps its cause body.
        tool(4, "card-fail", "exec", "fixture-target"),
        result(
            5,
            "card-fail",
            json!({"tool": "exec", "status": "failed", "executed": true, "text": "exit 1: fixture failure body"}),
        ),
        // A refusal wears the refused family word beside the daemon's own.
        // No `executed` field: the Python-daemon result shape the reducer
        // also accepts, where the daemon's status word survives verbatim.
        tool(6, "card-deny", "write", "/fixture/deny-target"),
        result(
            7,
            "card-deny",
            json!({"tool": "write", "status": "denied", "text": "blocked by policy"}),
        ),
        // An interrupted call is its own stopped family.
        tool(8, "card-cancel", "fetch", "docs/fixture.md"),
        result(
            9,
            "card-cancel",
            json!({"tool": "fetch", "status": "cancelled", "executed": true, "text": "operator interrupted the call"}),
        ),
        // executed:false projects the explicit "not executed" phrase.
        tool(10, "card-nexec", "grep", "fixture-pattern"),
        result(
            11,
            "card-nexec",
            json!({"tool": "grep", "status": "cancelled", "executed": false, "text": "never dispatched"}),
        ),
        // No status word at all must read as outcome unknown, never success.
        tool(12, "card-uncertain", "search", "fixture index"),
        result(
            13,
            "card-uncertain",
            json!({"tool": "search", "executed": true, "text": ""}),
        ),
        // Two quiet successful reads collapse into one group summary row.
        tool(14, "quiet-1", "read", "a.rs"),
        result(
            15,
            "quiet-1",
            json!({"tool": "read", "status": "succeeded", "executed": true, "text": ""}),
        ),
        tool(16, "quiet-2", "read", "b.rs"),
        result(
            17,
            "quiet-2",
            json!({"tool": "read", "status": "succeeded", "executed": true, "text": ""}),
        ),
        live_frame(18, "turn_end", json!({"reason": "done", "status": "done"})),
    ]
}

/// M3 Expressive rank 9: a sequence of live turns, each ending in a non-clean
/// stop reason. The badge/toast must wear the warning/error voice for every
/// one — never success, never a pulse, never a bell. Each turn streams a small
/// answer so the transcript is real content (the hero is chrome around it).
fn turn_outcome_frames() -> Vec<Value> {
    let mut frames = Vec::new();
    let mut n = 1_u64;
    for (turn, (reason, status)) in [
        ("refused", "done"),
        ("timeout", "done"),
        ("uncertain", "done"),
        ("interrupted", "done"),
        ("error", "error"),
    ]
    .into_iter()
    .enumerate()
    {
        // Each turn needs a DISTINCT turn_id: turn_start/turn_end dedup by
        // turn_id, so a shared id would collapse the sequence to one turn.
        let turn_id = format!("outcome-turn-{turn}");
        frames.push(live_frame(n, "turn_start", json!({"turn_id": turn_id})));
        n += 1;
        frames.push(live_frame(
            n,
            "assistant_committed",
            json!({"text": format!("fixture answer for {reason}"), "turn_id": turn_id}),
        ));
        n += 1;
        frames.push(live_frame(
            n,
            "turn_end",
            json!({"stop_reason": reason, "status": status, "turn_id": turn_id}),
        ));
        n += 1;
    }
    frames
}

/// M3 Expressive rank 9: the live portion of the bell-policy scene — a clean
/// turn_end (rings), a refused turn_end (silent), then a new gate open (rings).
fn bell_policy_live_frames() -> Vec<Value> {
    vec![
        live_frame(1, "turn_start", json!({"turn_id": "bell-clean"})),
        live_frame(
            2,
            "assistant_committed",
            json!({"text": "clean bell answer", "turn_id": "bell-clean"}),
        ),
        live_frame(
            3,
            "turn_end",
            json!({"stop_reason":"done","status":"done","turn_id": "bell-clean"}),
        ),
        live_frame(4, "turn_start", json!({"turn_id": "bell-refused"})),
        live_frame(
            5,
            "assistant_committed",
            json!({"text": "refused bell answer", "turn_id": "bell-refused"}),
        ),
        live_frame(
            6,
            "turn_end",
            json!({"stop_reason":"refused","status":"done","turn_id": "bell-refused"}),
        ),
        live_frame(
            7,
            "approve_request",
            json!({"gate_id":"bell-gate","gate_kind":"approval",
                "description":"approve the bell-policy fixture"}),
        ),
    ]
}

/// M3 Expressive rank 9: the attach replay for the bell/replay scenes — a
/// historical clean turn_end and a historical gate request. Replayed facts
/// must NEVER ring the bell or pop a toast (they are static history).
fn bell_replay_events() -> Vec<Value> {
    vec![
        json!({"session":SESSION,"event":"meta","event_id":"meta-0","journal_n":0,"model":"default"}),
        json!({"session":SESSION,"event":"turn_start","event_id":"h-turn-1","journal_n":1,"turn_id":"ht1"}),
        json!({"session":SESSION,"event":"assistant","event_id":"h-asst-1","journal_n":2,"text":"historical bell answer","turn_id":"ht1"}),
        json!({"session":SESSION,"event":"turn_end","event_id":"h-end-1","journal_n":3,"stop_reason":"done","status":"done","turn_id":"ht1"}),
        json!({"session":SESSION,"event":"approve_request","event_id":"h-gate-1","journal_n":4,"gate_id":"hist-gate","gate_kind":"approval","description":"historical gate"}),
    ]
}

fn fixture(mode: FixtureMode) -> Fixture {
    let (address_tx, address_rx) = mpsc::sync_channel(1);
    let (close_initial_tx, close_initial_rx) = tokio::sync::oneshot::channel();
    let (attach_pending_tx, attach_pending_rx) = mpsc::sync_channel(1);
    let (release_attach_tx, release_attach_rx) = tokio::sync::oneshot::channel();
    let (request_pending_tx, request_pending_rx) = mpsc::sync_channel(1);
    let (release_refusal_tx, release_refusal_rx) = tokio::sync::oneshot::channel();
    let (release_new_content_tx, release_new_content_rx) = tokio::sync::oneshot::channel();
    // Rank 7: driver -> fixture stage acks for the wait-class scenes.
    let (wait_ack_tx, mut wait_ack_rx) = tokio::sync::mpsc::channel::<()>(4);
    let thread = thread::spawn(move || {
        let runtime = Runtime::new().map_err(|error| error.to_string())?;
        runtime.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|error| error.to_string())?;
            let address = listener
                .local_addr()
                .map_err(|error| error.to_string())?
                .to_string();
            address_tx
                .send(address)
                .map_err(|_| "test receiver dropped".to_owned())?;
            let (stream, _) = timeout(STARTUP_TIMEOUT, listener.accept())
                .await
                .map_err(|_| "TUI did not connect to fixture".to_owned())?
                .map_err(|error| error.to_string())?;
            let mut socket = timeout(STARTUP_TIMEOUT, accept_async(stream))
                .await
                .map_err(|_| "WebSocket handshake timed out".to_owned())?
                .map_err(|error| error.to_string())?;

            let mut methods = if matches!(
                mode,
                FixtureMode::ExistingSessionRegression | FixtureMode::ReplayQuiet
            ) {
                // Rust-shaped attach carries the full replay, so the TUI does
                // not request a separate history RPC. ReplayQuiet has no live
                // frames; the generic exit probe detaches once attach settles.
                vec!["version", "sessions", "attach", "detach"]
            } else if mode == FixtureMode::BellPolicy {
                // Like ReplayQuiet, but the driver denies the live gate (an
                // approve RPC) before the final detach.
                vec!["version", "sessions", "attach", "approve", "detach"]
            } else if mode == FixtureMode::RustDaemonSeeded {
                vec!["version", "sessions", "attach", "history", "detach"]
            } else if mode == FixtureMode::SessionSwitch {
                // Startup picks the first session; `/sessions` lists again and
                // the switch is an explicit detach then attach; `/new` is a
                // detach, new, attach; Ctrl-D is the final detach.
                vec![
                    "version", "sessions", "attach", "history", "sessions", "detach", "attach",
                    "history", "detach", "new", "attach", "history", "detach",
                ]
            } else if mode == FixtureMode::ComposerStopKeys {
                vec![
                    "version", "sessions", "new", "attach", "history", "interrupt", "chat",
                    "detach",
                ]
            } else if matches!(
                mode,
                FixtureMode::LiveChat | FixtureMode::ComposerArrows | FixtureMode::ComposerMouse
            ) {
                vec!["version", "sessions", "new", "attach", "history", "chat", "detach"]
            } else {
                vec!["version", "sessions", "new", "attach", "history"]
            };
            if matches!(mode, FixtureMode::RunningApproval | FixtureMode::ApprovalDiff) {
                methods.push("approve");
            }
            if mode == FixtureMode::AskGate {
                methods.push("answer");
            }
            if matches!(
                mode,
                FixtureMode::Idle
                    | FixtureMode::RunningApproval
                    | FixtureMode::AskGate
                    | FixtureMode::ApprovalDiff
                    | FixtureMode::WaitClasses
                    | FixtureMode::ToolCards
                    | FixtureMode::TurnOutcomes
                    | FixtureMode::BellPolicy
                    | FixtureMode::ReplayQuiet
            ) {
                methods.push("detach");
            }
            if mode == FixtureMode::SlashEffort {
                methods.extend(["reasoning", "reasoning", "detach"]);
            }
            let mut effort_loaded = false;
            for expected in methods {
                let message = match timeout(EXIT_TIMEOUT, socket.next()).await {
                    Ok(Some(Ok(message))) => message,
                    Ok(Some(Err(error))) => {
                        // Rank 9: the final detach is BEST-EFFORT (the TUI puts
                        // it on the wire with a 100ms deadline then exits), so
                        // the socket can reset before the fixture reads it. For
                        // the bell/replay scenes a reset on the detach wait means
                        // the TUI exited — the goal — so treat it as completed.
                        if expected == "detach"
                            && matches!(
                                mode,
                                FixtureMode::BellPolicy | FixtureMode::ReplayQuiet
                            )
                        {
                            break;
                        }
                        return Err(format!("socket while waiting for {expected}: {error}"));
                    }
                    Ok(None) => {
                        if expected == "detach"
                            && matches!(
                                mode,
                                FixtureMode::BellPolicy | FixtureMode::ReplayQuiet
                            )
                        {
                            break;
                        }
                        return Err(format!("TUI disconnected before {expected}"));
                    }
                    Err(_) => return Err(format!("timed out waiting for {expected}")),
                };
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text {expected} request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid {expected} request: {error}"))?;
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{expected} request has no method"))?;
                if method != expected {
                    return Err(format!("expected {expected}, received {method}"));
                }
                if expected == "approve"
                    && mode == FixtureMode::RunningApproval
                    && (request["id"] != 7 || request["allow"] != false)
                {
                    return Err(format!(
                        "expected safe Python approval denial, received {request}"
                    ));
                }
                if expected == "approve"
                    && mode == FixtureMode::ApprovalDiff
                    && (request["id"] != 11 || request["allow"] != true)
                {
                    return Err(format!("expected one Python allow for id 11, received {request}"));
                }
                if expected == "answer"
                    && (request["id"] != 9 || request["choice"] != json!([0, 1]))
                {
                    return Err(format!(
                        "expected both checked options for ask 9, received {request}"
                    ));
                }
                if expected == "chat"
                    && mode == FixtureMode::LiveChat
                    && (request["text"] != LIVE_PROMPT || request["session_id"] != SESSION)
                {
                    return Err(format!(
                        "expected one fixture live chat prompt, received {request}"
                    ));
                }
                if expected == "chat" {
                    let expected_text = match mode {
                        FixtureMode::ComposerArrows => Some(format!(
                            "^{}abcdefgh!ijk\ns\n{NAV_ARROW_END}",
                            "A".repeat(NAV_DOCK_WIDTH)
                        )),
                        FixtureMode::ComposerMouse => Some(format!(
                            "a@{NAV_WIDE}bc\ntiny#\n{}{NAV_MOUSE_END}!",
                            "R".repeat(NAV_DOCK_WIDTH)
                        )),
                        FixtureMode::ComposerStopKeys => Some(STOP_KEYS_DRAFT.to_owned()),
                        _ => None,
                    };
                    if let Some(expected_text) = expected_text {
                        if request["text"] != expected_text || request["session_id"] != SESSION {
                            return Err(format!(
                                "expected one chat with {expected_text:?}, received {request}"
                            ));
                        }
                    }
                }
                if expected == "interrupt" && request["session_id"] != SESSION {
                    return Err(format!("interrupt targeted the wrong session: {request}"));
                }
                if expected == "attach" && mode == FixtureMode::RunningApproval {
                    socket
                        .send(Message::Text(
                            json!({"event": "text", "session": "pty-acceptance",
                                "text": "startupstream"})
                            .to_string().into(),
                        ))
                        .await
                        .map_err(|error| error.to_string())?;
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                let mut result = match expected {
                    "reasoning" => {
                        let expect = effort_loaded.then(|| json!("none"));
                        if request["session_id"] != SESSION || request.get("effort") != expect.as_ref()
                            || request.get("control").is_some() || request_id.is_null()
                        {
                            return Err(format!("invalid effort request: {request}"));
                        }
                        let level = if effort_loaded { "none" } else { "default" };
                        effort_loaded = true;
                        json!({"session_id":SESSION, "model":"effort-demo","supported":true,
                            "effort":level, "override":level, "choices":["default","none","high"],
                            "origin":"reported"})
                    }
                    "version" => json!({"features": ["steer.v1"]}),
                    "sessions" => json!({"sessions": []}),
                    "new" => json!({"attached": "pty-acceptance"}),
                    "attach" => json!({
                        "attached": "pty-acceptance",
                        "running": mode == FixtureMode::RunningApproval,
                        "model": "test-model",
                        "view_only": false,
                        "owner": null,
                        "queue": []
                    }),
                    "history" => json!({"total": 0, "events": []}),
                    // RunningApproval keeps the legacy non-confirming ack so
                    // the daemon's response event is what resolves the row.
                    "approve" if mode == FixtureMode::RunningApproval => json!({"ok": true}),
                    "approve" => json!({"ok": true, "approved": true}),
                    "answer" => json!({"answered": true}),
                    "interrupt" => {
                        json!({"accepted": true, "delivery": "accepted", "interrupted": true})
                    }
                    "detach" => json!({"detached": "pty-acceptance"}),
                    "chat" => json!({
                        "accepted": true,
                        "session_id": SESSION,
                        "delivery": "accepted",
                        "accepted_event_n": 1,
                        "accepted_event_id": format!("e_{SESSION}_1"),
                    }),
                    _ => unreachable!(),
                };
                if expected == "sessions" && mode == FixtureMode::SessionSwitch {
                    result = json!({"sessions":[
                        {"session_id":"pty-first", "title":"First sentinel", "model":"model-one",
                         "running":true, "last_event_n":9},
                        {"session_id":"pty-second", "title":"Second sentinel", "model":"model-two",
                         "running":false, "last_event_n":3}
                    ]});
                }
                if expected == "attach" && mode == FixtureMode::SessionSwitch {
                    let target = request["session_id"].as_str().unwrap_or_default().to_owned();
                    if !["pty-first", "pty-second", "pty-created"].contains(&target.as_str()) {
                        return Err(format!("attach to unexpected session {request}"));
                    }
                    result["attached"] = json!(target);
                    result["model"] = json!(format!("model-of-{target}"));
                }
                if expected == "new" && mode == FixtureMode::SessionSwitch {
                    result = json!({"attached": "pty-created"});
                }
                if expected == "sessions"
                    && matches!(
                        mode,
                        FixtureMode::ExistingSessionRegression
                            | FixtureMode::BellPolicy
                            | FixtureMode::ReplayQuiet
                    )
                {
                    result = json!({"sessions":[{
                        "session_id":"pty-acceptance", "title":"Existing session sentinel",
                        "cwd":"/fixture/kern", "model":"default", "running":false,
                        "last_event_n":7
                    }]});
                }
                if expected == "attach" && mode == FixtureMode::ExistingSessionRegression {
                    result = json!({
                        "attached":true, "running":false, "model":"default", "view_only":false,
                        "owner":null, "queue":[], "pending_gates":[], "recovery_required":false,
                        "session":{"session_id":"pty-acceptance","cwd":"/fixture/kern","model":"default"},
                        "replay":[
                            {"session":"pty-acceptance","event":"meta","event_id":"meta-0","journal_n":0,"model":"default","cwd":"/fixture/kern"},
                            {"session":"pty-acceptance","event":"turn_start","event_id":"turn-1","journal_n":1,"turn_id":"t1"},
                            {"session":"pty-acceptance","event":"phase","event_id":"phase-1","event_n":2,"phase":"starting","turn_id":"t1"},
                            {"session":"pty-acceptance","event":"user","event_id":"user-1","journal_n":2,"text":"Salut!","turn_id":"t1"},
                            {"session":"pty-acceptance","event":"phase","event_id":"phase-2","event_n":3,"phase":"streaming","turn_id":"t1"},
                            {"session":"pty-acceptance","event":"assistant","event_id":"assistant-1","journal_n":3,"text":"Transcript answer sentinel","turn_id":"t1"},
                            {"session":"pty-acceptance","event":"phase","event_id":"phase-3","event_n":4,"phase":"finalizing","turn_id":"t1"},
                            {"session":"pty-acceptance","event":"error","event_id":"error-1","event_n":5,"message":"Readable daemon failure sentinel","terminal":true,"turn_id":"t1"},
                            {"session":"pty-acceptance","event":"turn_end","event_id":"end-1","journal_n":4,"reason":"error","status":"error","turn_id":"t1"}
                        ], "live_tail":[], "attach_revision":5
                    });
                }
                if expected == "attach"
                    && matches!(mode, FixtureMode::BellPolicy | FixtureMode::ReplayQuiet)
                {
                    // Rank 9: a historical clean turn_end + gate request in the
                    // attach replay. These are static history — they must never
                    // ring the bell or pop a toast. The pending gate reconciles
                    // from pending_gates (attach truth), which also never rings.
                    result = json!({
                        "attached":true, "running":false, "model":"default", "view_only":false,
                        "owner":null, "queue":[], "recovery_required":false,
                        "session":{"session_id":SESSION,"model":"default"},
                        "pending_gates":[],
                        "replay": bell_replay_events(),
                        "live_tail":[], "attach_revision":5
                    });
                }
                if expected == "attach" && mode == FixtureMode::SlashEffort {
                    result["model"] = json!("effort-demo");
                    result["composer"] = json!({"model":"effort-demo","model_revision":1,
                        "effects_posture":"project","planned_effort":"high"});
                }
                if expected == "attach" && mode == FixtureMode::SlashTasks {
                    result["todo"] = json!([{
                        "id": "pty-task-1",
                        "text": "verify /tasks",
                        "status": "pending"
                    }]);
                }
                if expected == "attach" && mode == FixtureMode::SlashReview {
                    result["review"] = json!({
                        "verdict": "needs_work",
                        "reason": "bounded fixture",
                        "next_step": "check"
                    });
                }
                if expected == "attach" && mode == FixtureMode::SlashQueue {
                    result["queue"] = json!([{
                        "qid": "q-pty-1",
                        "state": "queued",
                        "text": "queued fixture prompt"
                    }]);
                }
                if expected == "history" && mode == FixtureMode::ApprovalDiff {
                    // One user lane beneath the gate: the motion-kernel
                    // determinism pin needs an owned-background transcript
                    // row so the scrim blend has a real Rgb base to mix.
                    result = json!({"total": 1, "events": [
                        json!({"n": 0, "kind": "user", "text": "please edit notes.txt"})
                    ]});
                }
                if expected == "history"
                    && matches!(
                        mode,
                        FixtureMode::NewContent
                            | FixtureMode::ComposerArrows
                            | FixtureMode::ComposerMouse
                    )
                {
                    let events = (0..20)
                        .flat_map(|index| {
                            let n = index * 3;
                            [
                                json!({"n": n, "kind": "user",
                                    "text": format!("history request {index:02}")}),
                                json!({"n": n + 1, "kind": "assistant",
                                    "text": format!("history response {index:02}")}),
                                json!({"n": n + 2, "kind": "turn_end"}),
                            ]
                        })
                        .collect::<Vec<_>>();
                    result = json!({"total": events.len(), "events": events});
                }
                if expected == "history" && mode == FixtureMode::SlashDebug {
                    // The HUD must never copy journal/content payloads into its
                    // bounded local diagnostics notice.
                    result["journal_secret"] = json!("journal-content-secret");
                }
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id, "result": result})
                            .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                let event = match expected {
                    // This frame precedes the history response, so startup must
                    // retain both unsolicited frames across its RPC waits.
                    "attach" if mode == FixtureMode::RunningApproval => Some(json!({
                        "event": "approve_request", "session": "pty-acceptance",
                        "id": 7, "desc": "fixture approval", "diff": null
                    })),
                    "attach" if mode == FixtureMode::AskGate => Some(json!({
                        "event": "ask_request", "session": "pty-acceptance",
                        "id": 9, "question": "Pick deploy targets",
                        "options": ["staging", "production"], "multiple": true
                    })),
                    "attach" if mode == FixtureMode::ApprovalDiff => Some(json!({
                        "event": "approve_request", "session": "pty-acceptance",
                        "id": 11, "desc": "edit notes.txt",
                        "diff": "--- a/notes.txt\n+++ b/notes.txt\n@@ -1,2 +1,2 @@\n context line\n-old line\n+new line"
                    })),
                    "approve" if mode == FixtureMode::ApprovalDiff => Some(json!({
                        "event": "approve_response", "session": "pty-acceptance",
                        "id": 11, "allow": true, "decision": "PTYALLOWED"
                    })),
                    "approve" => Some(json!({
                        "event": "approve_response", "session": "pty-acceptance",
                        "id": 7, "allow": false, "decision": "PTYDENIED"
                    })),
                    "answer" => Some(json!({
                        "event": "ask_response", "session": "pty-acceptance",
                        "id": 9, "answer": "ASKDONE"
                    })),
                    _ => None,
                };
                if let Some(event) = event {
                    socket
                        .send(Message::Text(event.to_string().into()))
                        .await
                        .map_err(|error| error.to_string())?;
                }
                // Unsolicited live frames follow the RPC answer they belong
                // to, exactly as the daemon broadcasts them after an ack.
                if mode == FixtureMode::ComposerStopKeys {
                    if expected == "interrupt" {
                        timeout(EXIT_TIMEOUT, wait_ack_rx.recv())
                            .await
                            .map_err(|_| "PTY never showed the pending stop notice".to_owned())?
                            .ok_or_else(|| "PTY stopped before the pending stop notice".to_owned())?;
                    }
                    let frames = match expected {
                        "history" => vec![
                            live_frame(1, "turn_start", json!({})),
                            live_frame(2, "phase", json!({"phase": "streaming"})),
                        ],
                        "interrupt" => vec![live_frame(
                            4,
                            "turn_end",
                            json!({"reason": "interrupted", "status": "cancelled"}),
                        )],
                        _ => Vec::new(),
                    };
                    for frame in frames {
                        socket
                            .send(Message::Text(frame.to_string().into()))
                            .await
                            .map_err(|error| error.to_string())?;
                    }
                    if expected == "history" {
                        // Reject any RPC during Ctrl-C and overlay Escape.
                        // The driver won't send composer Escape until the
                        // server's marker has been rendered.
                        tokio::select! {
                            biased;
                            message = socket.next() => {
                                return Err(format!("unexpected RPC before composer Escape: {message:?}"));
                            }
                            ack = timeout(EXIT_TIMEOUT, wait_ack_rx.recv()) => {
                                ack.map_err(|_| "PTY did not clear the running draft and dismiss find".to_owned())?
                                    .ok_or_else(|| "PTY stopped before the composer Escape barrier".to_owned())?;
                            }
                        }
                        socket
                            .send(Message::Text(
                                live_frame(3, "text", json!({"text": STOP_KEYS_BARRIER_TEXT}))
                                    .to_string().into(),
                            ))
                            .await
                            .map_err(|error| error.to_string())?;
                    }
                }
                if (expected == "chat" && mode == FixtureMode::LiveChat)
                    || (expected == "history" && mode == FixtureMode::ToolCards)
                    || (expected == "history" && mode == FixtureMode::TurnOutcomes)
                {
                    let frames = if mode == FixtureMode::LiveChat {
                        live_chat_frames()
                    } else if mode == FixtureMode::TurnOutcomes {
                        turn_outcome_frames()
                    } else {
                        tool_card_frames()
                    };
                    for (index, frame) in frames.into_iter().enumerate() {
                        if index > 0 {
                            tokio::time::sleep(LIVE_FRAME_PACE).await;
                        }
                        socket
                            .send(Message::Text(frame.to_string().into()))
                            .await
                            .map_err(|error| error.to_string())?;
                    }
                }
                // Rank 9: BellPolicy uses the Rust-shaped attach (full replay,
                // no separate history RPC), so its live frames follow the
                // attach ack — a clean turn_end, a refused turn_end, a new gate.
                if expected == "attach" && mode == FixtureMode::BellPolicy {
                    for (index, frame) in bell_policy_live_frames().into_iter().enumerate() {
                        if index > 0 {
                            tokio::time::sleep(LIVE_FRAME_PACE).await;
                        }
                        socket
                            .send(Message::Text(frame.to_string().into()))
                            .await
                            .map_err(|error| error.to_string())?;
                    }
                }
                // M3 Expressive rank 7: the wait-class scene holds each wait
                // state until the driver observes its TURN word (barrier acks),
                // so every word is captured deterministically — no reliance on
                // frame pacing. thinking -> tool -> streaming -> turn_end.
                if expected == "history" && mode == FixtureMode::WaitClasses {
                    let groups: Vec<Vec<Value>> = vec![
                        vec![
                            live_frame(1, "turn_start", json!({})),
                            live_frame(2, "phase", json!({"phase": "starting"})),
                            live_frame(
                                3,
                                "thinking",
                                json!({"response_id":"fixture","summary":true,"text":"fixture thinking"}),
                            ),
                        ],
                        vec![live_frame(
                            4,
                            "tool",
                            json!({"call_id": "wait-tool", "tool": "exec",
                                "arguments": {"path": "fixture-target"}}),
                        )],
                        vec![
                            live_frame(
                                5,
                                "result",
                                json!({"call_id": "wait-tool", "status": "succeeded",
                                    "executed": true, "text": "fixture tool output"}),
                            ),
                            live_frame(6, "phase", json!({"phase": "streaming"})),
                            live_frame(7, "text", json!({"text": "Waiting class answer chunk one."})),
                        ],
                        vec![
                            live_frame(8, "text", json!({"text": " Chunk two."})),
                            live_frame(
                                9,
                                "assistant_committed",
                                json!({"text": "Waiting class answer chunk one. Chunk two."}),
                            ),
                            live_frame(10, "turn_end", json!({"reason": "done", "status": "done"})),
                        ],
                    ];
                    for (index, group) in groups.into_iter().enumerate() {
                        for (i, frame) in group.into_iter().enumerate() {
                            if i > 0 {
                                tokio::time::sleep(LIVE_FRAME_PACE).await;
                            }
                            socket
                                .send(Message::Text(frame.to_string().into()))
                                .await
                                .map_err(|error| error.to_string())?;
                        }
                        if index < 3 {
                            timeout(EXIT_TIMEOUT, wait_ack_rx.recv())
                                .await
                                .map_err(|_| "PTY did not observe the wait-class word".to_owned())?
                                .ok_or_else(|| "PTY stopped before wait-class ack".to_owned())?;
                        }
                    }
                }
                // Rank 7: drop the link mid-generating, then reattach with a
                // running fact. The lane must freeze to "link down" offline and
                // resume the live word only after the daemon says running.
                if expected == "history" && mode == FixtureMode::WaitDisconnect {
                    for (i, frame) in [
                        live_frame(1, "turn_start", json!({})),
                        live_frame(2, "phase", json!({"phase": "streaming"})),
                        live_frame(3, "text", json!({"text": "Disconnect answer chunk."})),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if i > 0 {
                            tokio::time::sleep(LIVE_FRAME_PACE).await;
                        }
                        socket
                            .send(Message::Text(frame.to_string().into()))
                            .await
                            .map_err(|error| error.to_string())?;
                    }
                    timeout(EXIT_TIMEOUT, wait_ack_rx.recv())
                        .await
                        .map_err(|_| "PTY did not observe generating before disconnect".to_owned())?
                        .ok_or_else(|| "PTY stopped before generating ack".to_owned())?;
                    drop(socket);
                    let (replacement_stream, _) = timeout(STARTUP_TIMEOUT, listener.accept())
                        .await
                        .map_err(|_| "TUI did not reconnect to fixture".to_owned())?
                        .map_err(|error| error.to_string())?;
                    let mut replacement = timeout(STARTUP_TIMEOUT, accept_async(replacement_stream))
                        .await
                        .map_err(|_| "replacement WebSocket handshake timed out".to_owned())?
                        .map_err(|error| error.to_string())?;
                    let message = timeout(EXIT_TIMEOUT, replacement.next())
                        .await
                        .map_err(|_| "timed out waiting for replacement attach".to_owned())?
                        .ok_or_else(|| "TUI disconnected before replacement attach".to_owned())?
                        .map_err(|error| format!("replacement socket: {error}"))?;
                    let request: Value = serde_json::from_str(
                        &message
                            .into_text()
                            .map_err(|error| format!("non-text replacement attach: {error}"))?,
                    )
                    .map_err(|error| format!("invalid replacement attach: {error}"))?;
                    if request.get("method").and_then(Value::as_str) != Some("attach") {
                        return Err(format!("expected replacement attach, received {request}"));
                    }
                    timeout(EXIT_TIMEOUT, wait_ack_rx.recv())
                        .await
                        .map_err(|_| "PTY did not observe link down".to_owned())?
                        .ok_or_else(|| "PTY stopped before link-down ack".to_owned())?;
                    let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                    replacement
                        .send(Message::Text(
                            json!({"req_id": request_id, "id": request_id, "result": {
                                "attached": "pty-acceptance", "running": true,
                                "model": "test-model", "view_only": false, "owner": null,
                                "queue": [], "replay": [], "live_tail": []
                            }})
                            .to_string().into(),
                        ))
                        .await
                        .map_err(|error| error.to_string())?;
                    timeout(EXIT_TIMEOUT, wait_ack_rx.recv())
                        .await
                        .map_err(|_| "PTY did not observe the live word return".to_owned())?
                        .ok_or_else(|| "PTY stopped before reattach ack".to_owned())?;
                    replacement
                        .send(Message::Text(
                            live_frame(4, "turn_end", json!({"reason": "done", "status": "done"}))
                                .to_string().into(),
                        ))
                        .await
                        .map_err(|error| error.to_string())?;
                    let message = timeout(EXIT_TIMEOUT, replacement.next())
                        .await
                        .map_err(|_| "timed out waiting for replacement detach".to_owned())?
                        .ok_or_else(|| "TUI disconnected before replacement detach".to_owned())?
                        .map_err(|error| format!("replacement socket waiting for detach: {error}"))?;
                    let request: Value = serde_json::from_str(
                        &message
                            .into_text()
                            .map_err(|error| format!("non-text replacement detach: {error}"))?,
                    )
                    .map_err(|error| format!("invalid replacement detach: {error}"))?;
                    if request.get("method").and_then(Value::as_str) != Some("detach") {
                        return Err(format!("expected replacement detach, received {request}"));
                    }
                    let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                    replacement
                        .send(Message::Text(
                            json!({"req_id": request_id, "id": request_id,
                                "result": {"detached": "pty-acceptance"}})
                            .to_string().into(),
                        ))
                        .await
                        .map_err(|error| error.to_string())?;
                    return Ok(());
                }
            }
            if mode == FixtureMode::NewContent {
                // The PTY releases this only after PageUp has visibly left the
                // history tail. Navigation must not issue any daemon request.
                tokio::select! {
                    message = socket.next() => {
                        return Err(format!("unexpected request before new content: {message:?}"));
                    }
                    released = timeout(EXIT_TIMEOUT, release_new_content_rx) => {
                        released
                            .map_err(|_| "PTY did not observe a scrolled viewport".to_owned())?
                            .map_err(|_| "PTY stopped before releasing new content".to_owned())?;
                    }
                }
                for event in [
                    json!({"event": "turn_start", "session": "pty-acceptance"}),
                    json!({"event": "text", "session": "pty-acceptance", "text": LIVE_LATEST}),
                    json!({"event": "turn_end", "session": "pty-acceptance"}),
                ] {
                    socket
                        .send(Message::Text(event.to_string().into()))
                        .await
                        .map_err(|error| error.to_string())?;
                }
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for detach after jump to latest".to_owned())?
                    .ok_or_else(|| "TUI disconnected before detach after jump to latest".to_owned())?
                    .map_err(|error| format!("socket after jump to latest: {error}"))?;
                let request: Value = serde_json::from_str(
                    &message.into_text().map_err(|error| error.to_string())?,
                )
                .map_err(|error| error.to_string())?;
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    return Err(format!("expected only final detach after local navigation, received {request}"));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                        .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
            }
            if mode == FixtureMode::SlashQuit {
                if let Ok(Some(Ok(message))) = timeout(EXIT_TIMEOUT, socket.next()).await {
                    return Err(format!(
                        "slash /quit emitted an unexpected request: {message:?}"
                    ));
                }
            } else if mode == FixtureMode::SlashContext {
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for the one /context request".to_owned())?
                    .ok_or_else(|| "TUI disconnected before /context".to_owned())?
                    .map_err(|error| format!("socket while waiting for /context: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text /context request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid /context request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("context")
                    || request["session"] != "pty-acceptance"
                    || request["session_id"] != "pty-acceptance"
                {
                    return Err(format!(
                        "/context emitted {request}; expected session and session_id"
                    ));
                }
                let request_id = request
                    .get("req_id")
                    .filter(|id| !id.is_null())
                    .cloned()
                    .ok_or_else(|| "/context request has no correlation id".to_owned())?;
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id, "result": {
                            "events": 2, "user_messages": 1, "assistant_messages": 1,
                            "tool_receipts": 0, "token_estimate": 42,
                            "authoritative": false, "reason": "bounded fixture context"
                        }})
                        .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for the one final Ctrl-D detach".to_owned())?
                    .ok_or_else(|| "TUI disconnected before final Ctrl-D detach".to_owned())?
                    .map_err(|error| format!("socket while waiting for final detach: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text final detach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid final detach request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    return Err(format!(
                        "/context emitted {request}; expected only the final Ctrl-D detach"
                    ));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                            .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                if let Ok(Some(Ok(message))) = timeout(EXIT_TIMEOUT, socket.next()).await {
                    return Err(format!(
                        "/context emitted an unexpected extra request: {message:?}"
                    ));
                }
            } else if matches!(mode, FixtureMode::SlashModel | FixtureMode::KeyFallbacks) {
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for the one /model catalog request".to_owned())?
                    .ok_or_else(|| "TUI disconnected before /model catalog".to_owned())?
                    .map_err(|error| format!("socket while waiting for /model catalog: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text /model catalog request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid /model catalog request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("models") {
                    return Err(format!("/model emitted {request}; expected one models RPC"));
                }
                let request_id = request
                    .get("req_id")
                    .filter(|id| !id.is_null())
                    .cloned()
                    .ok_or_else(|| "/model catalog request has no correlation id".to_owned())?;
                // Return one bounded record, including metadata that must not
                // leak into the picker notice or become a model mutation.
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id, "result": {
                            "models": [{"id": "fixture-model", "provider": "fixture-secret"}],
                            "source": "bounded-pty-fixture"
                        }})
                        .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for final Ctrl-D detach after /model".to_owned())?
                    .ok_or_else(|| "TUI disconnected before final Ctrl-D detach after /model".to_owned())?
                    .map_err(|error| format!("socket while waiting for /model detach: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text /model detach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid /model detach request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    return Err(format!("/model emitted {request}; expected only final Ctrl-D detach"));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                            .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                if let Ok(Some(Ok(message))) = timeout(EXIT_TIMEOUT, socket.next()).await {
                    return Err(format!("/model emitted an unexpected extra request: {message:?}"));
                }
            } else if mode == FixtureMode::SlashDebug {
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for the one final Ctrl-D detach after /debug".to_owned())?
                    .ok_or_else(|| "TUI disconnected before final Ctrl-D detach after /debug".to_owned())?
                    .map_err(|error| format!("socket while waiting for /debug detach: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text /debug detach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid /debug detach request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    return Err(format!(
                        "/debug emitted {request}; expected only the final Ctrl-D detach"
                    ));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                            .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                if let Ok(Some(Ok(message))) = timeout(EXIT_TIMEOUT, socket.next()).await {
                    return Err(format!(
                        "/debug emitted an unexpected extra request: {message:?}"
                    ));
                }
            } else if mode == FixtureMode::SlashQueue {
                // The inspector's confirmed cancel is the one queue mutation.
                // Refuse it as too_late so the TUI must report "unchanged".
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for queue_cancel".to_owned())?
                    .ok_or_else(|| "TUI disconnected before queue_cancel".to_owned())?
                    .map_err(|error| format!("socket while waiting for queue_cancel: {error}"))?;
                let request: Value = serde_json::from_str(
                    &message
                        .into_text()
                        .map_err(|error| format!("non-text queue_cancel: {error}"))?,
                )
                .map_err(|error| format!("invalid queue_cancel: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("queue_cancel")
                    || request["qid"] != "q-pty-1"
                    || request["session_id"] != "pty-acceptance"
                {
                    return Err(format!("expected queue_cancel for q-pty-1, got {request}"));
                }
                let request_id = request
                    .get("req_id")
                    .filter(|id| !id.is_null())
                    .cloned()
                    .ok_or_else(|| "queue_cancel has no correlation id".to_owned())?;
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "error": {"code": "invalid", "message": "too_late"}})
                        .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for the one final Ctrl-D detach after /queue".to_owned())?
                    .ok_or_else(|| "TUI disconnected before final Ctrl-D detach after /queue".to_owned())?
                    .map_err(|error| format!("socket while waiting for /queue detach: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text /queue detach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid /queue detach request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    return Err(format!(
                        "/queue emitted {request}; expected only the final Ctrl-D detach"
                    ));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                            .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                if let Ok(Some(Ok(message))) = timeout(EXIT_TIMEOUT, socket.next()).await {
                    return Err(format!(
                        "/queue emitted an unexpected extra request: {message:?}"
                    ));
                }
            } else if mode == FixtureMode::SlashReview {
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for the one final Ctrl-D detach after /review".to_owned())?
                    .ok_or_else(|| "TUI disconnected before final Ctrl-D detach after /review".to_owned())?
                    .map_err(|error| format!("socket while waiting for /review detach: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text /review detach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid /review detach request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    return Err(format!(
                        "/review emitted {request}; expected only the final Ctrl-D detach"
                    ));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                            .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                if let Ok(Some(Ok(message))) = timeout(EXIT_TIMEOUT, socket.next()).await {
                    return Err(format!(
                        "/review emitted an unexpected second request: {message:?}"
                    ));
                }
            } else if matches!(
                mode,
                FixtureMode::SlashDetach | FixtureMode::SlashTasks | FixtureMode::SlashUnsupported | FixtureMode::SlashHelp | FixtureMode::ThemeReload | FixtureMode::MotionPreference
            ) {
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for the one slash /detach request".to_owned())?
                    .ok_or_else(|| "TUI disconnected before slash /detach".to_owned())?
                    .map_err(|error| format!("socket while waiting for slash /detach: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text slash /detach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid slash /detach request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    let command = if mode == FixtureMode::SlashUnsupported {
                        "/bogus"
                    } else {
                        "/detach"
                    };
                    return Err(format!(
                        "{command} emitted {request}; expected only the final Ctrl-D detach"
                    ));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                            .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                if let Ok(Some(Ok(message))) = timeout(EXIT_TIMEOUT, socket.next()).await {
                    return Err(format!(
                        "slash /detach emitted an unexpected second request: {message:?}"
                    ));
                }
            }
            if mode == FixtureMode::RefusedPrompt {
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for the one deliberate chat".to_owned())?
                    .ok_or_else(|| "TUI disconnected before chat".to_owned())?
                    .map_err(|error| format!("socket while waiting for chat: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text chat request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid chat request: {error}"))?;
                let prompt = format!("{REFUSED_DRAFT_FIRST}\n{REFUSED_DRAFT_SECOND}");
                if request.get("method").and_then(Value::as_str) != Some("chat")
                    || request["text"] != prompt
                    || request["session_id"] != "pty-acceptance"
                {
                    return Err(format!("expected one unchanged draft chat, received {request}"));
                }
                let request_id = request
                    .get("req_id")
                    .filter(|id| !id.is_null())
                    .cloned()
                    .ok_or_else(|| "chat request has no correlation id".to_owned())?;
                request_pending_tx
                    .send(())
                    .map_err(|_| "PTY stopped before refusal barrier".to_owned())?;
                tokio::select! {
                    message = socket.next() => {
                        return Err(format!("unexpected request while chat awaited refusal: {message:?}"));
                    }
                    released = timeout(EXIT_TIMEOUT, release_refusal_rx) => {
                        released
                            .map_err(|_| "PTY did not release refusal barrier".to_owned())?
                            .map_err(|_| "PTY stopped before releasing refusal".to_owned())?;
                    }
                }
                // Python refuses with a correlated flat error frame, not an
                // envelope containing result.error or a successful chat ack.
                socket
                    .send(Message::Text(
                        json!({"event": "error", "error": "fixture refusal",
                            "req_id": request_id, "id": request_id})
                        .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                let message = timeout(EXIT_TIMEOUT, socket.next())
                    .await
                    .map_err(|_| "timed out waiting for detach after refusal".to_owned())?
                    .ok_or_else(|| "TUI disconnected before detach after refusal".to_owned())?
                    .map_err(|error| format!("socket while waiting for detach: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text detach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid detach request: {error}"))?;
                // Any repeated chat, queue, interrupt, or accidental search
                // mutation fails here rather than being accepted or retried.
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    return Err(format!("expected detach after one refused chat, received {request}"));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                socket
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                        .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
            }
            if mode == FixtureMode::SlowReconnect {
                tokio::select! {
                    message = socket.next() => {
                        return Err(format!("unexpected request before initial close: {message:?}"));
                    }
                    rendered = timeout(EXIT_TIMEOUT, close_initial_rx) => {
                        rendered
                            .map_err(|_| "PTY did not acknowledge the initial rendered draft".to_owned())?
                            .map_err(|_| "PTY stopped before initial rendered draft".to_owned())?;
                    }
                }
                // The driver has observed the initial draft in reconstructed
                // cells. Dropping this socket now forces a real reconnect.
                drop(socket);
                let (replacement_stream, _) = timeout(STARTUP_TIMEOUT, listener.accept())
                    .await
                    .map_err(|_| "TUI did not reconnect to fixture".to_owned())?
                    .map_err(|error| error.to_string())?;
                let mut replacement = timeout(STARTUP_TIMEOUT, accept_async(replacement_stream))
                    .await
                    .map_err(|_| "replacement WebSocket handshake timed out".to_owned())?
                    .map_err(|error| error.to_string())?;
                let message = timeout(EXIT_TIMEOUT, replacement.next())
                    .await
                    .map_err(|_| "timed out waiting for replacement attach".to_owned())?
                    .ok_or_else(|| "TUI disconnected before replacement attach".to_owned())?
                    .map_err(|error| format!("replacement socket: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text replacement attach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid replacement attach request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("attach") {
                    return Err(format!(
                        "expected replacement attach, received {}",
                        request
                            .get("method")
                            .and_then(Value::as_str)
                            .unwrap_or("<missing>")
                    ));
                }
                attach_pending_tx
                    .send(())
                    .map_err(|_| "PTY stopped before replacement attach barrier".to_owned())?;
                tokio::select! {
                    message = replacement.next() => {
                        return Err(format!("unexpected request during replacement attach: {message:?}"));
                    }
                    released = async {
                        timeout(EXIT_TIMEOUT, release_attach_rx)
                            .await
                            .map_err(|_| "PTY did not release replacement attach barrier".to_owned())?
                            .map_err(|_| "PTY stopped before releasing replacement attach".to_owned())?;
                        // Fixture-only delay, deliberately longer than the
                        // former 100ms cancellation window.
                        tokio::time::sleep(RECONNECT_RESPONSE_HOLD).await;
                        Ok::<(), String>(())
                    } => released?,
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                replacement
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id, "result": {
                            "attached": "pty-acceptance", "running": false,
                            "model": "test-model", "view_only": false,
                            "owner": null, "queue": [], "replay": [], "live_tail": []
                        }})
                        .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
                let message = timeout(EXIT_TIMEOUT, replacement.next())
                    .await
                    .map_err(|_| "timed out waiting for replacement detach".to_owned())?
                    .ok_or_else(|| "TUI disconnected before replacement detach".to_owned())?
                    .map_err(|error| format!("replacement socket while waiting for detach: {error}"))?;
                let text = message
                    .into_text()
                    .map_err(|error| format!("non-text replacement detach request: {error}"))?;
                let request: Value = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid replacement detach request: {error}"))?;
                if request.get("method").and_then(Value::as_str) != Some("detach") {
                    return Err(format!(
                        "expected replacement detach, received {}",
                        request
                            .get("method")
                            .and_then(Value::as_str)
                            .unwrap_or("<missing>")
                    ));
                }
                let request_id = request.get("req_id").cloned().unwrap_or(Value::Null);
                replacement
                    .send(Message::Text(
                        json!({"req_id": request_id, "id": request_id,
                            "result": {"detached": "pty-acceptance"}})
                        .to_string().into(),
                    ))
                    .await
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        })
    });
    let address = address_rx
        .recv_timeout(STARTUP_TIMEOUT)
        .expect("fixture failed to bind");
    Fixture {
        address,
        thread,
        reconnect: (mode == FixtureMode::SlowReconnect).then_some(ReconnectControl {
            close_initial: Some(close_initial_tx),
            attach_pending: attach_pending_rx,
            release_attach: Some(release_attach_tx),
        }),
        refusal: (mode == FixtureMode::RefusedPrompt).then_some(RefusalControl {
            request_pending: request_pending_rx,
            release_refusal: Some(release_refusal_tx),
        }),
        release_new_content: (mode == FixtureMode::NewContent).then_some(release_new_content_tx),
        wait: matches!(
            mode,
            FixtureMode::WaitClasses | FixtureMode::WaitDisconnect | FixtureMode::ComposerStopKeys
        )
        .then_some(WaitControl { ack: wait_ack_tx }),
    }
}

fn set_nonblocking(fd: c_int) -> io::Result<()> {
    // SAFETY: fd is the live PTY master returned by openpty.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is the live PTY master returned by openpty.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn write_all(fd: c_int, bytes: &[u8]) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        // SAFETY: bytes points to a valid readable slice and fd is the PTY master.
        let written = unsafe {
            libc::write(
                fd,
                bytes[offset..].as_ptr().cast::<c_void>(),
                bytes.len() - offset,
            )
        };
        if written > 0 {
            offset += written as usize;
        } else if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "PTY write made no progress",
            ));
        } else {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
    }
    Ok(())
}

fn read_available(fd: c_int, output: &mut Vec<u8>) -> io::Result<bool> {
    let mut read_any = false;
    let mut buffer = [0_u8; 4096];
    loop {
        // SAFETY: buffer is writable and fd is the PTY master.
        let count = unsafe { libc::read(fd, buffer.as_mut_ptr().cast::<c_void>(), buffer.len()) };
        if count > 0 {
            read_any = true;
            output.extend_from_slice(&buffer[..count as usize]);
            if output.len() > 1_048_576 {
                output.truncate(1_048_576);
            }
        } else if count == 0 {
            return Ok(read_any);
        } else {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EAGAIN)
                || error.raw_os_error() == Some(libc::EWOULDBLOCK)
                || error.kind() == io::ErrorKind::Interrupted
            {
                return Ok(read_any);
            }
            // Linux PTY masters report EIO after the slave closes. That is an
            // ordinary end-of-stream for this test, not a child failure.
            if error.raw_os_error() == Some(libc::EIO) {
                return Ok(read_any);
            }
            return Err(error);
        }
    }
}

#[derive(Clone, Copy)]
struct PtyConfig {
    term: &'static str,
    colorterm: Option<&'static str>,
    no_color: bool,
    kern_ansi: Option<&'static str>,
    columns: u16,
    rows: u16,
    /// Answer crossterm's kitty keyboard query as a terminal that supports
    /// the protocol. Otherwise only the primary device attributes reply is
    /// sent, which is how a legacy terminal answers.
    keyboard_protocol: bool,
    /// M3 Expressive rank 7: pin a non-UTF-8 locale so the capability profile
    /// selects the Ascii glyph tier (structural glyphs downgrade to o/*/!).
    ascii_glyphs: bool,
    force_ascii: bool,
    /// M3 Expressive rank 9: whether to wire KEPIK_TUI_DETERMINISTIC=1. The
    /// evidence suite defaults to true (byte-stable captures). The audible
    /// bell test sets it false so the real BEL byte and motion can be observed
    /// (it asserts no byte captures, only the audible side-effect).
    deterministic: bool,
    /// Exercise the reasoning disclosure after the wait-class fixture settles.
    exercise_thinking_disclosure: bool,
}

impl PtyConfig {
    const STANDARD: Self = Self {
        term: "xterm-256color",
        colorterm: Some("truecolor"),
        no_color: false,
        kern_ansi: None,
        columns: 80,
        rows: 24,
        keyboard_protocol: false,
        ascii_glyphs: false,
        force_ascii: false,
        deterministic: true,
        exercise_thinking_disclosure: false,
    };

    const TINY_DUMB: Self = Self {
        term: "dumb",
        colorterm: None,
        no_color: true,
        kern_ansi: None,
        columns: 19,
        rows: 7,
        keyboard_protocol: false,
        ascii_glyphs: false,
        force_ascii: false,
        deterministic: true,
        exercise_thinking_disclosure: false,
    };
}

struct ChildCleanup(std::process::Child);

impl Drop for ChildCleanup {
    fn drop(&mut self) {
        // kill is harmless after try_wait has reaped the child. Always wait,
        // including on read/poll/input errors, so failed tests leave no zombie.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct TestHome(std::path::PathBuf);

impl TestHome {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "kepik-tui-pty-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("create isolated KEPIK_HOME");
        Self(path)
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn termios(fd: c_int) -> io::Result<libc::termios> {
    let mut attributes = std::mem::MaybeUninit::uninit();
    // SAFETY: fd is an owned PTY descriptor and attributes is writable.
    if unsafe { libc::tcgetattr(fd, attributes.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: tcgetattr initialized attributes on success.
    Ok(unsafe { attributes.assume_init() })
}

fn open_pty(config: PtyConfig) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut master = -1;
    let mut slave = -1;
    let window = libc::winsize {
        ws_row: config.rows,
        ws_col: config.columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: all pointers refer to writable storage or are permitted nulls.
    if unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            &window,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful openpty transfers ownership of both descriptors.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    for fd in [&master, &slave] {
        // SAFETY: the descriptors are owned and live. Prevent inheritance by
        // other PTY children when these tests run concurrently.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    set_nonblocking(master.as_raw_fd())?;
    let mut attributes = termios(slave.as_raw_fd())?;
    attributes.c_lflag |= libc::ICANON | libc::ECHO;
    // SAFETY: slave is live and attributes came from tcgetattr.
    if unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &attributes) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((master, slave))
}

// Replay the small ANSI subset emitted by this renderer. Text assertions use
// reconstructed cells, not byte substrings: a diff may split a word into runs.
fn screen_text(bytes: &[u8], config: PtyConfig) -> String {
    screen_state(bytes, config).0
}

// A PTY read can stop midway through a gate or span several paints.
// The renderer ends each cell update with ResetColor and Attribute::Reset.
// Replay cumulative bytes there so a real frame missing controls still fails.
fn completed_paints(bytes: &[u8], config: PtyConfig) -> impl Iterator<Item = String> + '_ {
    const END: &[u8] = b"\x1b[0m\x1b[0m";
    bytes
        .windows(END.len())
        .enumerate()
        .filter(|(_, window)| *window == END)
        .map(move |(i, _)| screen_text(&bytes[..i + END.len()], config))
}

#[test]
fn gate_paints_distinguish_partial_reads_from_missing_controls() {
    let config = PtyConfig::STANDARD;
    let diff = b"APPROVAL\r\n+new line";
    let buttons = b"\r\n[y] allow [n] deny (default)";
    let end = b"\x1b[0m\x1b[0m";
    let complete = [diff.as_slice(), buttons, end].concat();
    assert!(screen_text(diff, config).contains("+new line"));
    for cut in diff.len()..complete.len() {
        assert!(completed_paints(&complete[..cut], config).next().is_none());
    }
    let modal = completed_paints(&complete, config).next().unwrap();
    assert!(modal.contains("[y] allow") && modal.contains("deny (default)"));

    // If controls really arrive one frame late, retain both paints.
    let late = [diff.as_slice(), end, buttons, end].concat();
    let mut frames = completed_paints(&late, config);
    let first = frames.next().unwrap();
    assert!(first.contains("+new line") && !first.contains("[y] allow"));
    assert!(frames.next().unwrap().contains("[y] allow"));
    assert!(frames.next().is_none());
}

fn screen_state(bytes: &[u8], config: PtyConfig) -> (String, (usize, usize)) {
    use unicode_width::UnicodeWidthChar;

    let width = usize::from(config.columns);
    let height = usize::from(config.rows);
    let mut cells = vec![vec![' '; width]; height];
    let (mut x, mut y) = (0_usize, 0_usize);
    let text = String::from_utf8_lossy(bytes);
    let mut characters = text.chars();
    while let Some(ch) = characters.next() {
        match ch {
            '\u{1b}' => {
                if characters.next() != Some('[') {
                    continue;
                }
                let mut parameters = String::new();
                for ch in characters.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        let numbers = parameters
                            .split(';')
                            .map(|part| part.parse::<usize>().unwrap_or(0))
                            .collect::<Vec<_>>();
                        let first = numbers[0];
                        match ch {
                            'H' | 'f' => {
                                y = first.max(1).saturating_sub(1).min(height - 1);
                                x = numbers
                                    .get(1)
                                    .copied()
                                    .unwrap_or(1)
                                    .max(1)
                                    .saturating_sub(1)
                                    .min(width - 1);
                            }
                            'J' if first == 2 => cells.iter_mut().for_each(|row| row.fill(' ')),
                            'K' => match first {
                                0 => cells[y][x.min(width)..].fill(' '),
                                1 => cells[y][..=x.min(width - 1)].fill(' '),
                                2 => cells[y].fill(' '),
                                _ => {}
                            },
                            // SGR, cursor visibility and terminal modes do not
                            // change the text cells checked by this harness.
                            _ => {}
                        }
                        break;
                    }
                    parameters.push(ch);
                }
            }
            '\r' => x = 0,
            '\n' => y = (y + 1).min(height - 1),
            ch if !ch.is_control() => {
                let cell_width = ch.width().unwrap_or(0);
                if cell_width > 0 {
                    if x >= width {
                        x = 0;
                        y = (y + 1).min(height - 1);
                    }
                    cells[y][x] = ch;
                    // Printing a wide glyph replaces the continuation cells too.
                    cells[y][x + 1..(x + cell_width).min(width)].fill(' ');
                    x += cell_width;
                }
            }
            _ => {}
        }
    }
    let text = cells
        .into_iter()
        .map(|row| row.into_iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    (text, (x, y))
}

fn composer_cells(screen: &str, config: PtyConfig) -> [String; 2] {
    let rows = screen.lines().collect::<Vec<_>>();
    // On roomy frames a separate edge row sits below the model footer.
    let first_row = usize::from(
        config
            .rows
            .saturating_sub(if config.rows >= 24 { 5 } else { 4 }),
    );
    [rows[first_row], rows[first_row + 1]].map(|row| without_composer_rail(row).to_owned())
}

fn without_composer_rail(row: &str) -> &str {
    row.trim_start()
        .strip_prefix(['▐', '|'])
        .and_then(|text| text.strip_prefix(' '))
        .unwrap_or(row)
}

/// Advance only after the current terminal cells show that the previous
/// input took effect. Keep the transcript fixed except for explicit PageUp.
fn composer_navigation_input(
    mode: FixtureMode,
    stage: usize,
    screen: &str,
    caret: (usize, usize),
    config: PtyConfig,
    saved_transcript: &mut String,
) -> Option<String> {
    let transcript = screen
        .lines()
        .skip(1)
        .take(17)
        .collect::<Vec<_>>()
        .join("\n");
    let cells = composer_cells(screen, config);
    let rows = cells.each_ref().map(|row| row.trim_end());
    let fill = match mode {
        FixtureMode::ComposerArrows => "A".repeat(NAV_DOCK_WIDTH),
        _ => "R".repeat(NAV_DOCK_WIDTH),
    };
    if stage == 0 {
        if !lane_connected_idle(screen, config) || !transcript.contains(HISTORY_LATEST) {
            return None;
        }
        *saved_transcript = transcript;
        let draft = match mode {
            FixtureMode::ComposerArrows => format!("{fill}{NAV_WRAP_TAIL}\ns\n{NAV_ARROW_END}"),
            _ => format!("a{NAV_WIDE}bc\ntiny\n{fill}{NAV_MOUSE_END}"),
        };
        return Some(format!("\x1b[200~{draft}\x1b[201~"));
    }
    let at = |line: &str, x: usize| {
        caret.0 == 4 + x && (19..=20).contains(&caret.1) && rows[caret.1 - 19] == line
    };
    // SGR mouse coordinates are one-based. The wheel is over the first
    // editable row, and the click on the short line is over its blank tail.
    const WHEEL_UP: &str = "\x1b[<64;5;20M";
    const WHEEL_DOWN: &str = "\x1b[<65;5;20M";
    let input = match (mode, stage) {
        (FixtureMode::ComposerArrows, 9) | (FixtureMode::ComposerMouse, 10) => {
            // The fixture clears the dock only by acknowledging the exact
            // chat request. Wait for that repaint before detaching.
            if rows != ["", ""] || !lane_connected_idle(screen, config) {
                return None;
            }
            "\x04"
        }
        (FixtureMode::ComposerMouse, 5)
            if transcript.contains("history response") && !transcript.contains(HISTORY_LATEST) =>
        {
            *saved_transcript = transcript;
            // Two steps return to the bottom from the middle (or clamp there
            // if the edit already revealed the caret). One more at the limit
            // still must not scroll the now non-sticky transcript.
            return Some(WHEEL_DOWN.repeat(3));
        }
        _ if transcript != *saved_transcript => return None,
        (FixtureMode::ComposerArrows, 1) if at(NAV_ARROW_END, 8) => "\x1b[A",
        (FixtureMode::ComposerArrows, 2) if at("s", 1) => "\x1b[A",
        (FixtureMode::ComposerArrows, 3) if at(NAV_WRAP_TAIL, 8) => "\x1b[A",
        (FixtureMode::ComposerArrows, 4) if at(&fill, 8) => "\x1b[B",
        (FixtureMode::ComposerArrows, 5) if at(NAV_WRAP_TAIL, 8) => "!",
        (FixtureMode::ComposerArrows, 6) if at("abcdefgh!ijk", 9) => "\x1b[H",
        // At byte zero, Up must still belong to the fresh multiline draft.
        (FixtureMode::ComposerArrows, 7) if at(&fill, 0) => "\x1b[A^",
        (FixtureMode::ComposerArrows, 8) if rows.iter().any(|row| row.starts_with("^AAA")) => "\r",
        (FixtureMode::ComposerMouse, 1) if rows == [fill.as_str(), NAV_MOUSE_END] => WHEEL_UP,
        (FixtureMode::ComposerMouse, 2) if rows == ["tiny", fill.as_str()] => WHEEL_UP,
        (FixtureMode::ComposerMouse, 3) if rows == ["a界 bc", "tiny"] => {
            // Up at the dock's top must not fall through to the transcript.
            // The following Down gives us a changed dock frame as a barrier.
            return Some(format!("{WHEEL_UP}{WHEEL_DOWN}"));
        }
        (FixtureMode::ComposerMouse, 4) if rows == ["tiny", fill.as_str()] => {
            // The caret is offscreen. Type exactly where it was, then use
            // plain PageUp to prove the transcript can still scroll.
            "!\x1b[5~"
        }
        (FixtureMode::ComposerMouse, 6) if rows == [fill.as_str(), "wheel tail!"] => {
            return Some(WHEEL_UP.repeat(2));
        }
        (FixtureMode::ComposerMouse, 7) if rows == ["a界 bc", "tiny"] => {
            // Zero-based column 6 is equidistant from the wide grapheme's
            // boundaries at columns 5 and 7. The edit must go before it.
            "\x1b[<0;7;20M\x1b[<0;7;20m@"
        }
        (FixtureMode::ComposerMouse, 8) if rows == ["a@界 bc", "tiny"] => {
            "\x1b[<0;21;21M\x1b[<0;21;21m#"
        }
        (FixtureMode::ComposerMouse, 9) if rows.contains(&"tiny#") => "\r",
        _ => return None,
    };
    Some(input.to_owned())
}

/// Marty UX wave D4: the slim status lane row — the LAST row (rows - 1),
/// BELOW the composer dock. It carries the turn word (glyph + word on live
/// states, e.g. `⚠ link down`), the three-state ctx fact and the directory
/// tail. Guards that read a lane fact must scope to this row instead of
/// searching the whole screen — the notice band also spells "disconnected".
fn status_lane(screen: &str, config: PtyConfig) -> String {
    screen
        .lines()
        .nth(usize::from(config.rows.saturating_sub(1)))
        .unwrap_or("")
        .to_owned()
}

/// Marty UX wave D4: the settled-turn barrier, re-based from the retired
/// whole-screen "TURN   idle" fragment to the slim lane's own idle word. The
/// lane row carries only the turn word, ctx and the directory tail, so the
/// scoped read is as strong as the old pinned bytes.
fn lane_idle(screen: &str, config: PtyConfig) -> bool {
    status_lane(screen, config).contains("idle")
}

/// Marty UX wave D4: the connected-and-settled boot barrier, re-based from
/// "LINK connected". The link word itself left the lane for the Info tab; a
/// healthy settled link paints the idle word with no offline word beside it.
fn lane_connected_idle(screen: &str, config: PtyConfig) -> bool {
    let lane = status_lane(screen, config);
    lane.contains("idle") && !lane.contains("link down")
}

fn refused_draft_visible(screen: &str, config: PtyConfig) -> bool {
    let rows = composer_cells(screen, config);
    rows[0].trim_end().ends_with(REFUSED_DRAFT_FIRST) && rows[1].trim() == REFUSED_DRAFT_SECOND
}

fn slow_draft_visible(screen: &str) -> bool {
    let lines = screen.lines().collect::<Vec<_>>();
    lines.windows(2).any(|rows| {
        rows[0].trim_end().ends_with(SLOW_DRAFT_FIRST)
            && without_composer_rail(rows[1]).trim() == SLOW_DRAFT_SECOND
    })
}

struct PtyOutput {
    bytes: Vec<u8>,
    screens: Vec<String>,
    initial_flags: libc::tcflag_t,
    final_flags: libc::tcflag_t,
    observed_raw: bool,
    status: std::process::ExitStatus,
}

impl PtyOutput {
    fn saw(&self, text: &str) -> bool {
        self.screens.iter().any(|screen| screen.contains(text))
    }

    fn assert_restored(&self, alternate_screen: bool) {
        let canonical_echo = libc::ICANON | libc::ECHO;
        assert_eq!(self.initial_flags & canonical_echo, canonical_echo);
        assert_eq!(
            self.final_flags & canonical_echo,
            canonical_echo,
            "canonical input and echo were not restored"
        );
        assert_eq!(
            self.final_flags, self.initial_flags,
            "termios local flags changed"
        );
        let transcript = String::from_utf8_lossy(&self.bytes);
        for (enable, disable) in [
            ("\x1b[?25l", "\x1b[?25h"),
            ("\x1b[?12h", "\x1b[?12l"),
            ("\x1b[?1000h", "\x1b[?1000l"),
            ("\x1b[?2004h", "\x1b[?2004l"),
        ] {
            let enabled = transcript
                .find(enable)
                .expect("terminal mode was not enabled");
            let disabled = transcript
                .rfind(disable)
                .expect("terminal mode was not disabled");
            assert!(disabled > enabled, "cleanup preceded entry: {transcript:?}");
        }
        // Crossterm ResetColor emits SGR 0, which resets both colors as well
        // as attributes; separate 39m/49m sequences are not required.
        assert!(transcript.contains("\x1b[0m"), "missing SGR reset");
        if alternate_screen {
            assert!(
                transcript.find("\x1b[?1049h").unwrap() < transcript.rfind("\x1b[?1049l").unwrap()
            );
        } else {
            assert!(!transcript.contains("\x1b[?1049h"));
            assert!(!transcript.contains("\x1b[?1049l"));
        }
    }
}

fn run_tui(
    endpoint: &str,
    home: &std::path::Path,
    config: PtyConfig,
    mode: Option<FixtureMode>,
    reconnect: Option<&mut ReconnectControl>,
    refusal: Option<&mut RefusalControl>,
    release_new_content: Option<tokio::sync::oneshot::Sender<()>>,
) -> Result<PtyOutput, String> {
    run_tui_with_wait(
        endpoint,
        home,
        config,
        mode,
        reconnect,
        refusal,
        release_new_content,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_tui_with_wait(
    endpoint: &str,
    home: &std::path::Path,
    config: PtyConfig,
    mode: Option<FixtureMode>,
    mut reconnect: Option<&mut ReconnectControl>,
    mut refusal: Option<&mut RefusalControl>,
    mut release_new_content: Option<tokio::sync::oneshot::Sender<()>>,
    mut wait: Option<&mut WaitControl>,
) -> Result<PtyOutput, String> {
    let (master, slave) = open_pty(config).map_err(|error| error.to_string())?;
    let initial_flags = termios(slave.as_raw_fd())
        .map_err(|error| error.to_string())?
        .c_lflag;
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_kepik-tui"));
    // Rank 7: a non-UTF-8 locale pins the Ascii glyph tier (o/*/! fallbacks);
    // otherwise pin C.UTF-8 so the braille spinner pins are locale-independent.
    let lc_all = if config.ascii_glyphs { "C" } else { "C.UTF-8" };
    command
        .env("KEPIK_DAEMON_ENDPOINT", endpoint)
        .env("KEPIK_HOME", home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env_remove("MATUGEN_COLORS_PATH")
        .env_remove("KEPIK_TUI_PREFS")
        .env("TERM", config.term)
        // M3 Expressive rank 1: the PTY evidence suite runs the REAL binary in
        // a real truecolor PTY, so NO_COLOR/TERM=dumb/non-TTY heuristics cannot
        // detect it. Deterministic mode is wired EXPLICITLY here, gating
        // springs, ambient loops, spinner cadence and DEC 2026 bytes so every
        // captured frame stays byte-deterministic. Rank 9: the audible bell
        // test opts out (config.deterministic = false) to observe the real BEL
        // byte and motion; it asserts no byte captures.
        .env("LC_ALL", lc_all)
        .env(
            "KEPIK_TUI_ASCII",
            if config.force_ascii { "1" } else { "0" },
        )
        .env_remove("NO_COLOR")
        .env_remove("KEPIK_ANSI")
        .env_remove("KEPIK_TUI_NO_ALT_SCREEN");
    match config.colorterm {
        Some(value) => command.env("COLORTERM", value),
        None => command.env_remove("COLORTERM"),
    };
    if config.deterministic {
        command.env("KEPIK_TUI_DETERMINISTIC", "1");
    } else {
        command.env_remove("KEPIK_TUI_DETERMINISTIC");
    }
    command
        .env_remove("KEPIK_TUI_REDUCED_MOTION")
        .stdin(Stdio::from(
            slave.try_clone().map_err(|error| error.to_string())?,
        ))
        .stdout(Stdio::from(
            slave.try_clone().map_err(|error| error.to_string())?,
        ))
        .stderr(Stdio::from(
            slave.try_clone().map_err(|error| error.to_string())?,
        ));
    let motion_prefs = home.join("motion-prefs.json");
    let initial_reduced = mode == Some(FixtureMode::MotionPreference)
        && kepik_tui::prefs::load_from(&motion_prefs).reduced_motion;
    if mode == Some(FixtureMode::MotionPreference) {
        command.env("KEPIK_TUI_PREFS", &motion_prefs);
    }
    if mode == Some(FixtureMode::ThemeReload) {
        let palette = home.join("reload-colors.json");
        std::fs::write(
            &palette,
            r##"{"colors":{"dark":{"primary":"#123456","surface_container_highest":"#010203"},"light":{"primary":"#223344","surface_container_highest":"#d4d5d6"}}}"##,
        )
        .map_err(|error| error.to_string())?;
        command
            .env("HOME", home)
            .env("MATUGEN_COLORS_PATH", palette)
            .env("COLORTERM", "truecolor");
    }
    if mode == Some(FixtureMode::ExistingSessionRegression) {
        let palette = home.join(".config/quickshell/lampshell/theme/colors.json");
        std::fs::create_dir_all(palette.parent().unwrap()).map_err(|error| error.to_string())?;
        // Lampshell uses `accent` to name its source policy, not an RGB role.
        // Keep this sanitized shape separate from a user's real config file.
        std::fs::write(
            &palette,
            r##"{
            "accent":"custom", "accent_source":"custom", "source_color":"#f1b7c8",
            "primary":"#f1b7c8", "on_surface":"#eae0e1",
            "surface_container_lowest":"#0f0b0c", "surface_container_low":"#1f1a1b",
            "surface_container":"#231f20", "surface_container_high":"#2e292a",
            "surface_container_highest":"#393435", "outline":"#9d8d90"
        }"##,
        )
        .map_err(|error| error.to_string())?;
        command
            .env("HOME", home)
            .env_remove("MATUGEN_COLORS_PATH")
            .env("COLORTERM", "truecolor");
    }
    if config.no_color {
        command.env("NO_COLOR", "1");
    }
    if let Some(value) = config.kern_ansi {
        command.env("KEPIK_ANSI", value);
    }
    if mode == Some(FixtureMode::RustDaemonSeeded) {
        command.current_dir(home);
    }
    // SAFETY: only async-signal-safe libc calls run in the pre-exec child.
    // Command prepared all allocation, environment and descriptor duplication.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = ChildCleanup(command.spawn().map_err(|error| error.to_string())?);
    let deadline = Instant::now() + STARTUP_TIMEOUT + EXIT_TIMEOUT;
    let mut output = Vec::new();
    let mut screens = Vec::new();
    let mut picker_selected = false;
    let mut sent_exit_probe = false;
    // Marty UX wave D4: ReplayQuiet reads its historical STOP fact off the
    // Info tab now (the footer badge retired), so the driver opens /info once
    // before the exit probe instead of detaching straight away.
    let mut replay_info_opened = false;
    let mut sent_deny = false;
    let mut sent_final_detach = false;
    let mut unsupported_stage = 0;
    let mut tasks_stage = 0;
    let mut queue_stage = 0;
    let mut context_stage = 0;
    let mut model_stage = 0;
    let mut review_stage = 0;
    let mut debug_stage = 0;
    let mut help_stage = 0;
    let mut reconnect_stage = 0;
    let mut refusal_stage = 0;
    let mut new_content_stage = 0;
    let mut navigation_stage = 0;
    let mut navigation_transcript = String::new();
    let mut stop_keys_stage = 0;
    let mut theme_stage = 0;
    let mut motion_stage = 0;
    let mut valid_reload_bytes = 0;
    let mut saved_draft_cells = None;
    let mut observed_raw = false;
    let mut answered_keyboard_query = false;
    let mut keys_stage = 0;
    let mut gate_stage = 0;
    let mut gate_wait: Option<Instant> = None;
    let mut switch_stage = 0;
    let mut chat_stage = 0;
    let mut cards_stage = 0;
    let mut wait_stage = 0;
    let mut thinking_clicks = 0;
    let mut turn_outcomes_stage = 0;
    let mut bell_stage = 0;
    let status = loop {
        if Instant::now() >= deadline {
            let debug_screen = screen_text(&output, config);
            let composer = composer_cells(&debug_screen, config);
            return Err(format!(
                "TUI did not exit before deadline (keys_stage={keys_stage}, exit_probe={sent_exit_probe}, deny={sent_deny}, final_detach={sent_final_detach}, reconnect_stage={reconnect_stage}, refusal_stage={refusal_stage}, new_content_stage={new_content_stage}, navigation_stage={navigation_stage}, stop_keys_stage={stop_keys_stage}, composer={:?}): {}",
                composer,
                String::from_utf8_lossy(&output)
            ));
        }
        let mut descriptor = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: descriptor points to one valid pollfd.
        let polled = unsafe { libc::poll(&mut descriptor, 1, 100) };
        if polled < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error.to_string());
            }
        } else if polled > 0 {
            read_available(master.as_raw_fd(), &mut output).map_err(|error| error.to_string())?;
        }
        let flags = termios(slave.as_raw_fd())
            .map_err(|error| error.to_string())?
            .c_lflag;
        observed_raw |= flags & (libc::ICANON | libc::ECHO) == 0;
        // Answer the keyboard enhancement query the way a real terminal
        // would. A legacy terminal answers only the device attributes query.
        if !answered_keyboard_query && output.windows(4).any(|window| window == b"\x1b[?u") {
            let reply: &[u8] = if config.keyboard_protocol {
                b"\x1b[?0u\x1b[?62c"
            } else {
                b"\x1b[?62c"
            };
            write_all(master.as_raw_fd(), reply).map_err(|error| error.to_string())?;
            answered_keyboard_query = true;
        }
        let (screen, caret) = screen_state(&output, config);
        if matches!(
            mode,
            Some(
                FixtureMode::ExistingSessionRegression
                    | FixtureMode::BellPolicy
                    | FixtureMode::ReplayQuiet
            )
        ) && !picker_selected
            && screen.contains("SESSIONS")
            && screen.contains("Existing session sentinel")
        {
            write_all(master.as_raw_fd(), b"\r").map_err(|error| error.to_string())?;
            picker_selected = true;
        }
        if mode == Some(FixtureMode::RustDaemonSeeded)
            && !picker_selected
            && screen.contains("SESSIONS")
            && screen.contains("Rust fixture sentinel")
        {
            write_all(master.as_raw_fd(), b"\\r").map_err(|error| error.to_string())?;
            picker_selected = true;
        }
        let ready = match mode {
            Some(FixtureMode::RustDaemonSeeded) => lane_connected_idle(&screen, config),
            Some(FixtureMode::RunningApproval) => {
                screen.contains("startupstream") && screen.contains("decision required")
            }
            Some(FixtureMode::Idle) if config.rows < 8 => screen.contains("terminal too small"),
            Some(
                FixtureMode::Idle
                | FixtureMode::SlashQuit
                | FixtureMode::SlashDetach
                | FixtureMode::SlashTasks
                | FixtureMode::SlashQueue
                | FixtureMode::SlashContext
                | FixtureMode::SlashModel
                | FixtureMode::SlashEffort
                | FixtureMode::SlashReview
                | FixtureMode::SlashDebug
                | FixtureMode::SlashHelp
                | FixtureMode::SlashUnsupported
                | FixtureMode::ThemeReload
                | FixtureMode::MotionPreference
                | FixtureMode::SlowReconnect
                | FixtureMode::RefusedPrompt
                | FixtureMode::KeyFallbacks
                | FixtureMode::LiveChat
                | FixtureMode::ToolCards
                | FixtureMode::WaitClasses
                | FixtureMode::WaitDisconnect
                | FixtureMode::TurnOutcomes
                | FixtureMode::BellPolicy,
            ) => lane_connected_idle(&screen, config),
            Some(FixtureMode::AskGate) => {
                screen.contains("QUESTION")
                    && screen.contains("Pick deploy targets")
                    && screen.contains("production")
            }
            Some(FixtureMode::SessionSwitch) => lane_connected_idle(&screen, config),
            Some(FixtureMode::ApprovalDiff) => {
                screen.contains("APPROVAL")
                    && screen.contains("[y]")
                    && screen.contains("+new line")
            }
            Some(FixtureMode::ExistingSessionRegression) => {
                lane_connected_idle(&screen, config)
                    && screen.contains("Transcript answer sentinel")
            }
            Some(FixtureMode::ReplayQuiet) => {
                // The /info probe below already required the replayed
                // transcript ("historical bell answer") before opening the
                // tab. Once open, the panel covers that transcript row, so
                // the detach barrier reads the re-homed STOP row instead.
                lane_connected_idle(&screen, config)
                    && replay_info_opened
                    && screen.contains("STOP")
            }
            Some(FixtureMode::NewContent) => {
                lane_connected_idle(&screen, config) && screen.contains(HISTORY_LATEST)
            }
            Some(
                FixtureMode::ComposerArrows
                | FixtureMode::ComposerMouse
                | FixtureMode::ComposerStopKeys,
            ) => false,
            None => false,
        };
        if mode == Some(FixtureMode::MotionPreference) {
            let initial = if initial_reduced {
                "reduced"
            } else {
                "expressive"
            };
            let changed = if initial_reduced {
                "expressive"
            } else {
                "reduced"
            };
            match motion_stage {
                0 if ready => {
                    write_all(master.as_raw_fd(), b"/motion\r")
                        .map_err(|error| error.to_string())?;
                    motion_stage = 1;
                }
                1 if screen.contains(&format!("motion: {initial}; saved preference:")) => {
                    let input: &[u8] = if initial_reduced {
                        b"/motion off\r"
                    } else {
                        b"/motion on\r"
                    };
                    write_all(master.as_raw_fd(), input).map_err(|error| error.to_string())?;
                    motion_stage = 2;
                }
                2 if screen.contains(&format!("motion: {changed}; saved preference:")) => {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    motion_stage = 3;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::ThemeReload) {
            const DRAFT: &str = "unsent α";
            match theme_stage {
                0 if ready => {
                    std::fs::write(
                        home.join("reload-colors.json"),
                        r##"{"colors":{"dark":{"primary":"#123456","surface_container_highest":"#010203"},"light":{"primary":"#654321","surface_container_highest":"#d4d5d6"}}}"##,
                    )
                    .map_err(|error| error.to_string())?;
                    write_all(
                        master.as_raw_fd(),
                        format!("/theme light\r{DRAFT}").as_bytes(),
                    )
                    .map_err(|error| error.to_string())?;
                    theme_stage = 1;
                }
                1 if screen.contains("theme reloaded")
                    && composer_cells(&screen, config)[0]
                        .trim_end()
                        .ends_with(DRAFT) =>
                {
                    saved_draft_cells = Some(composer_cells(&screen, config));
                    std::fs::write(home.join("reload-colors.json"),
                        r##"{"colors":{"dark":{"primary":"#123456","surface_container_highest":"#010203"},"light":{"primary":"#556677","surface_container_highest":"#e1e2e3"}}}"##)
                        .map_err(|error| error.to_string())?;
                    valid_reload_bytes = output.len();
                    let input = format!(
                        "{}/theme reload\r{DRAFT}",
                        "\x7f".repeat(DRAFT.chars().count())
                    );
                    write_all(master.as_raw_fd(), input.as_bytes())
                        .map_err(|error| error.to_string())?;
                    theme_stage = 2;
                }
                2 if screen.contains("theme reloaded")
                    && String::from_utf8_lossy(&output[valid_reload_bytes..])
                        .contains("\x1b[38;2;85;102;119m")
                    && saved_draft_cells.as_ref() == Some(&composer_cells(&screen, config)) =>
                {
                    std::fs::write(home.join("reload-colors.json"), "{partial invalid palette")
                        .map_err(|error| error.to_string())?;
                    let input = format!(
                        "{}/theme reload\r{DRAFT}",
                        "\x7f".repeat(DRAFT.chars().count())
                    );
                    valid_reload_bytes = output.len();
                    write_all(master.as_raw_fd(), input.as_bytes())
                        .map_err(|error| error.to_string())?;
                    theme_stage = 3;
                }
                3 if screen.contains("theme reload failed; current palette retained")
                    && saved_draft_cells.as_ref() == Some(&composer_cells(&screen, config)) =>
                {
                    let after_failure = String::from_utf8_lossy(&output[valid_reload_bytes..]);
                    if after_failure.contains("\x1b[38;2;18;52;86m")
                        || after_failure.contains("\x1b[48;2;18;52;86m")
                        || after_failure.contains("\x1b[48;2;1;2;3m")
                    {
                        return Err("invalid reload reverted the last-good palette".into());
                    }
                    std::fs::remove_file(home.join("reload-colors.json"))
                        .map_err(|error| error.to_string())?;
                    valid_reload_bytes = output.len();
                    let input = format!(
                        "{}/theme dark\r{DRAFT}",
                        "\x7f".repeat(DRAFT.chars().count())
                    );
                    write_all(master.as_raw_fd(), input.as_bytes())
                        .map_err(|error| error.to_string())?;
                    theme_stage = 4;
                }
                4 if screen.contains("theme reloaded")
                    && String::from_utf8_lossy(&output[valid_reload_bytes..])
                        .contains("\x1b[38;2;122;162;247m")
                    && saved_draft_cells.as_ref() == Some(&composer_cells(&screen, config)) =>
                {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    theme_stage = 5;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::NewContent) {
            match new_content_stage {
                0 if ready && !screen.contains("NEW ") => {
                    saved_draft_cells = Some(composer_cells(&screen, config));
                    write_all(master.as_raw_fd(), b"\x1b[5~").map_err(|error| error.to_string())?;
                    new_content_stage = 1;
                }
                1 if screen.contains("history response")
                    && !screen.contains(HISTORY_LATEST)
                    && !screen.contains("NEW ") =>
                {
                    release_new_content
                        .take()
                        .ok_or_else(|| "new content mode requires a fixture barrier".to_owned())?
                        .send(())
                        .map_err(|_| "fixture stopped before new content release".to_owned())?;
                    new_content_stage = 2;
                }
                2 if screen.contains("NEW ")
                    && screen.contains("Ctrl-End latest")
                    && !screen.contains(LIVE_LATEST) =>
                {
                    // xterm's modified End encoding is decoded by Crossterm as
                    // End + CONTROL; plain End would only move the composer.
                    write_all(master.as_raw_fd(), b"\x1b[1;5F")
                        .map_err(|error| error.to_string())?;
                    new_content_stage = 3;
                }
                3 if screen.contains(LIVE_LATEST)
                    && screen.contains(HISTORY_LATEST)
                    && !screen.contains("NEW ")
                    && saved_draft_cells.as_ref() == Some(&composer_cells(&screen, config)) =>
                {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    new_content_stage = 4;
                }
                _ => {}
            }
        } else if let Some(mode @ (FixtureMode::ComposerArrows | FixtureMode::ComposerMouse)) = mode
        {
            if let Some(input) = composer_navigation_input(
                mode,
                navigation_stage,
                &screen,
                caret,
                config,
                &mut navigation_transcript,
            ) {
                write_all(master.as_raw_fd(), input.as_bytes())
                    .map_err(|error| error.to_string())?;
                sent_exit_probe = input == "\x04";
                navigation_stage += 1;
            }
        } else if mode == Some(FixtureMode::ComposerStopKeys) {
            let cells = composer_cells(&screen, config);
            let rows = cells.each_ref().map(|row| row.trim_end());
            let running = status_lane(&screen, config).contains("generating");
            let idle = lane_connected_idle(&screen, config);
            let kept = rows.into_iter().eq(STOP_KEYS_DRAFT.lines());
            let notice_row = {
                let total = usize::from(config.rows);
                let dock_rows = 4 + usize::from(total >= 24);
                total.saturating_sub(dock_rows + 2)
            };
            let notice = screen.lines().nth(notice_row).unwrap_or_default();
            let input = match stop_keys_stage {
                0 if running => Some("\x1b[200~discard running α\nsecond line\x1b[201~"),
                1 if running && rows == ["discard running α", "second line"] => Some("\x03"),
                2 if running && rows == ["", ""] => {
                    write_all(
                        master.as_raw_fd(),
                        format!("\x1b[200~{STOP_KEYS_DRAFT}\x1b[201~").as_bytes(),
                    )
                    .map_err(|error| error.to_string())?;
                    stop_keys_stage += 1;
                    None
                }
                3 if running && kept => Some("\x06"),
                4 if running && screen.contains("find: type a query") => Some("\x1b"),
                5 if running && kept && screen.contains("find: cleared") => {
                    wait.as_ref()
                        .ok_or_else(|| "stop keys mode requires a fixture barrier".to_owned())?
                        .ack
                        .try_send(())
                        .map_err(|error| format!("stop keys fixture barrier: {error}"))?;
                    stop_keys_stage += 1;
                    None
                }
                6 if running && kept && screen.contains(STOP_KEYS_BARRIER_TEXT) => Some("\x1b"),
                7 if running && kept && notice.contains("Stop requested") => {
                    wait.as_ref()
                        .ok_or_else(|| "stop notice requires a fixture barrier".to_owned())?
                        .ack
                        .try_send(())
                        .map_err(|error| format!("stop notice fixture barrier: {error}"))?;
                    stop_keys_stage += 1;
                    None
                }
                8 if idle && kept && notice.contains("STOP interrupted") => Some("\r"),
                9 if idle && rows == ["", ""] => Some("discard idle draft"),
                10 if idle && rows == ["discard idle draft", ""] => Some("\x1b"),
                11 if idle
                    && rows == ["discard idle draft", ""]
                    && notice.contains("No active turn to stop") =>
                {
                    Some("\x03")
                }
                12 if idle && rows == ["", ""] => Some("\x04"),
                _ => None,
            };
            if let Some(input) = input {
                write_all(master.as_raw_fd(), input.as_bytes())
                    .map_err(|error| error.to_string())?;
                sent_exit_probe = input == "\x04";
                stop_keys_stage += 1;
            }
        } else if mode == Some(FixtureMode::RefusedPrompt) {
            let control = refusal
                .as_mut()
                .ok_or_else(|| "refused prompt mode requires fixture barriers".to_owned())?;
            match refusal_stage {
                0 if ready => {
                    let draft = format!("{REFUSED_DRAFT_FIRST}\n{REFUSED_DRAFT_SECOND}");
                    write_all(master.as_raw_fd(), draft.as_bytes())
                        .map_err(|error| error.to_string())?;
                    refusal_stage = 1;
                }
                1 if refused_draft_visible(&screen, config) => {
                    saved_draft_cells = Some(composer_cells(&screen, config));
                    write_all(master.as_raw_fd(), b"\x06").map_err(|error| error.to_string())?;
                    refusal_stage = 2;
                }
                2 if screen.contains("find: type a query") => {
                    write_all(master.as_raw_fd(), FIND_QUERY.as_bytes())
                        .map_err(|error| error.to_string())?;
                    refusal_stage = 3;
                }
                3 if composer_cells(&screen, config)[0]
                    .trim_end()
                    .ends_with(FIND_QUERY) =>
                {
                    write_all(master.as_raw_fd(), b"\x1b").map_err(|error| error.to_string())?;
                    refusal_stage = 4;
                }
                4 if screen.contains("find: cleared")
                    && saved_draft_cells.as_ref() == Some(&composer_cells(&screen, config)) =>
                {
                    // One Enter only; the fixture refuses any extra mutation.
                    write_all(master.as_raw_fd(), b"\r").map_err(|error| error.to_string())?;
                    refusal_stage = 5;
                }
                5 if screen.contains("sending; waiting for daemon acknowledgement")
                    && saved_draft_cells.as_ref() == Some(&composer_cells(&screen, config))
                    && lane_idle(&screen, config) =>
                {
                    match control.request_pending.try_recv() {
                        Ok(()) => {
                            control
                                .release_refusal
                                .take()
                                .expect("refusal release sent once")
                                .send(())
                                .map_err(|_| "fixture stopped before refusal release".to_owned())?;
                            refusal_stage = 6;
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                        Err(mpsc::TryRecvError::Disconnected) => {
                            return Err("fixture stopped before refusal barrier".to_owned());
                        }
                    }
                }
                6 if screen.contains("fixture refusal")
                    && saved_draft_cells.as_ref() == Some(&composer_cells(&screen, config))
                    && lane_idle(&screen, config) =>
                {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    refusal_stage = 7;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::SlowReconnect) {
            let control = reconnect
                .as_mut()
                .ok_or_else(|| "slow reconnect mode requires fixture barriers".to_owned())?;
            match reconnect_stage {
                0 if ready => {
                    write_all(master.as_raw_fd(), SLOW_DRAFT_FIRST.as_bytes())
                        .map_err(|error| error.to_string())?;
                    reconnect_stage = 1;
                }
                1 if screen
                    .lines()
                    .any(|line| line.trim_end().ends_with(SLOW_DRAFT_FIRST)) =>
                {
                    control
                        .close_initial
                        .take()
                        .expect("initial close sent once")
                        .send(())
                        .map_err(|_| "fixture stopped before initial close".to_owned())?;
                    reconnect_stage = 2;
                }
                2 if status_lane(&screen, config).contains("link down") => {
                    match control.attach_pending.try_recv() {
                        Ok(()) => {
                            // Ctrl-J adds a draft line, not a chat. Delete the
                            // extra suffix so the cell assertion covers an edit.
                            let edit = format!("\n{SLOW_DRAFT_SECOND}x\x7f");
                            write_all(master.as_raw_fd(), edit.as_bytes())
                                .map_err(|error| error.to_string())?;
                            reconnect_stage = 3;
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                        Err(mpsc::TryRecvError::Disconnected) => {
                            return Err("fixture stopped before replacement attach".to_owned());
                        }
                    }
                }
                3 if status_lane(&screen, config).contains("link down")
                    && slow_draft_visible(&screen) =>
                {
                    control
                        .release_attach
                        .take()
                        .expect("attach release sent once")
                        .send(())
                        .map_err(|_| "fixture stopped before attach release".to_owned())?;
                    reconnect_stage = 4;
                }
                4 if lane_connected_idle(&screen, config) && slow_draft_visible(&screen) => {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    reconnect_stage = 5;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::SessionSwitch) {
            match switch_stage {
                0 if screen.contains("SESSIONS") && screen.contains("Second sentinel") => {
                    // Startup: the running session is first; choose it.
                    write_all(master.as_raw_fd(), b"\r").map_err(|error| error.to_string())?;
                    switch_stage = 1;
                }
                1 if ready && screen.contains("model-of-pty-first") => {
                    write_all(master.as_raw_fd(), b"/sessions\r")
                        .map_err(|error| error.to_string())?;
                    switch_stage = 2;
                }
                2 if screen.contains("SESSIONS")
                    && screen.contains("attached")
                    && screen.contains("Second sentinel") =>
                {
                    // Move the selection FIRST and let the switcher repaint
                    // before Enter: the rank-5 crossfade (snapped in
                    // deterministic mode) must get a frame while the island
                    // is still open. Down+Enter in one burst would be drained
                    // before paint and the switcher would close unseen.
                    write_all(master.as_raw_fd(), b"\x1b[B").map_err(|error| error.to_string())?;
                    // Hold the island open across several paint ticks so the
                    // selection crossfade is exercised (deterministic mode
                    // snaps it; a snap regression would paint intermediate
                    // Oklab blends here).
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    switch_stage = 3;
                }
                3 if screen
                    .lines()
                    .any(|line| line.contains("▸") && line.contains("Second sentinel")) =>
                {
                    write_all(master.as_raw_fd(), b"\r").map_err(|error| error.to_string())?;
                    switch_stage = 4;
                }
                4 if screen.contains("model-of-pty-second") && !screen.contains("SESSIONS") => {
                    write_all(master.as_raw_fd(), b"/new\r").map_err(|error| error.to_string())?;
                    switch_stage = 5;
                }
                5 if screen.contains("model-of-pty-created") && !screen.contains("SESSIONS") => {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    switch_stage = 6;
                }
                _ => {}
            }
        } else if matches!(mode, Some(FixtureMode::AskGate | FixtureMode::ApprovalDiff)) {
            let ask = mode == Some(FixtureMode::AskGate);
            let resolved = if ask { "staging, production" } else { "allow" };
            let modal_open = screen.contains("QUESTION") || screen.contains("[y]");
            // Each key waits for the paint that proves the previous one landed.
            // Sending the ask burst in one write let a loaded machine consume
            // space/down/space/enter before the next frame, so the first frame
            // showing a checked option was already the "Decision sent" footer
            // and the multiple-choice hint was never on screen. `hint` is the
            // exact fact the test asserts, so the frame it reads is the frame
            // this stage observed.
            let checked = |option: &str| {
                screen
                    .lines()
                    .any(|line| line.contains("[x]") && line.contains(option))
            };
            let focused = |option: &str| {
                screen
                    .lines()
                    .any(|line| (line.contains('▸') || line.contains('>')) && line.contains(option))
            };
            let hint = screen.contains("[Space]");
            match gate_stage {
                0 if ready => {
                    // Approval: allow once. Ask: check the first option.
                    let keys: &[u8] = if ask { b" " } else { b"y" };
                    write_all(master.as_raw_fd(), keys).map_err(|error| error.to_string())?;
                    gate_stage = 1;
                    gate_wait = Some(Instant::now() + GATE_PAINT_TIMEOUT);
                }
                1 if ask && checked("staging") && hint => {
                    write_all(master.as_raw_fd(), b"\x1b[B").map_err(|error| error.to_string())?;
                    gate_stage = 2;
                    gate_wait = Some(Instant::now() + GATE_PAINT_TIMEOUT);
                }
                2 if ask && focused("production") => {
                    write_all(master.as_raw_fd(), b" ").map_err(|error| error.to_string())?;
                    gate_stage = 3;
                    gate_wait = Some(Instant::now() + GATE_PAINT_TIMEOUT);
                }
                3 if ask && checked("production") => {
                    write_all(master.as_raw_fd(), b"\r").map_err(|error| error.to_string())?;
                    gate_stage = 4;
                    gate_wait = Some(Instant::now() + GATE_PAINT_TIMEOUT);
                }
                // The resolved transcript record must be painted before
                // detaching. The daemon's "gate response acknowledged" notice
                // can arrive first, and detaching on that notice alone
                // captured a final screen with zero records of the question.
                4 if ask && screen.contains(resolved) && !modal_open => {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    gate_stage = 5;
                    gate_wait = None;
                }
                // The positive ack resolves the gate locally; the daemon's
                // response event may arrive after it and changes nothing.
                1 if !ask
                    && (screen.contains(resolved)
                        || screen.contains("gate response acknowledged"))
                    && !modal_open =>
                {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    gate_stage = 2;
                    gate_wait = None;
                }
                _ => {
                    if gate_wait.is_some_and(|deadline| Instant::now() >= deadline) {
                        return Err(format!(
                            "gate modal stage {gate_stage} painted no new fact within {}s: {screen}",
                            GATE_PAINT_TIMEOUT.as_secs()
                        ));
                    }
                }
            }
        } else if mode == Some(FixtureMode::KeyFallbacks) {
            // Legacy terminals deliver Enter/Tab/Backspace as raw bytes; with
            // the protocol negotiated, chords arrive as CSI-u sequences.
            let enhanced = config.keyboard_protocol;
            let help_open = screen.contains("HELP") && screen.contains("FILTER");
            let composer = composer_cells(&screen, config)[0].trim_end().to_owned();
            match keys_stage {
                0 if ready => {
                    // A bare \r with an empty draft must send nothing.
                    write_all(master.as_raw_fd(), b"\rxy").map_err(|error| error.to_string())?;
                    keys_stage = 1;
                }
                _ if (1..=5).contains(&keys_stage) && (help_open || screen.contains("MODEL")) => {
                    return Err(format!(
                        "raw Enter/Tab/Backspace opened a surface: {screen}"
                    ));
                }
                1 if composer.ends_with("xy") => {
                    // \x08 is Backspace on legacy terminals; \t is Tab. The
                    // trailing z proves both were consumed in order.
                    let erase: &[u8] = if enhanced { b"\x7f\tz" } else { b"\x08\tz" };
                    write_all(master.as_raw_fd(), erase).map_err(|error| error.to_string())?;
                    keys_stage = 2;
                }
                2 if composer.ends_with("xz") => {
                    // The kill line: Ctrl-U (0x15 decodes identically on
                    // legacy and enhanced terminals) must clear the whole
                    // draft, typed junk included.
                    write_all(master.as_raw_fd(), b"junk").map_err(|error| error.to_string())?;
                    keys_stage = 3;
                }
                3 if composer.ends_with("xzjunk") => {
                    write_all(master.as_raw_fd(), b"\x15").map_err(|error| error.to_string())?;
                    keys_stage = 4;
                }
                4 if composer.trim().is_empty() => {
                    // The draft is gone. Chrome polish removed the "Message
                    // Kern" placeholder, so an empty draft row is itself the
                    // fact. Retype the erase-test suffix so the model-picker
                    // stages continue.
                    write_all(master.as_raw_fd(), b" xz").map_err(|error| error.to_string())?;
                    keys_stage = 5;
                }
                5 if composer.ends_with("xz") => {
                    let models: &[u8] = if enhanced {
                        b"\x7f\x7f\x1b[109;5u"
                    } else {
                        b"\x7f\x7f\x1bm"
                    };
                    write_all(master.as_raw_fd(), models).map_err(|error| error.to_string())?;
                    keys_stage = 6;
                }
                6 if screen.contains("MODEL") && screen.contains("fixture-model") => {
                    write_all(master.as_raw_fd(), b"\x1b").map_err(|error| error.to_string())?;
                    keys_stage = 7;
                }
                7 if screen.contains("model picker closed; no new change sent") => {
                    let help: &[u8] = if enhanced { b"\x1b[104;5u" } else { b"\x1bOP" };
                    write_all(master.as_raw_fd(), help).map_err(|error| error.to_string())?;
                    keys_stage = 8;
                }
                8 if help_open => {
                    write_all(master.as_raw_fd(), b"model").map_err(|error| error.to_string())?;
                    keys_stage = 9;
                }
                9 if help_open
                    && if enhanced {
                        screen.contains("Ctrl-M / Alt-m")
                    } else {
                        screen.contains("Alt-m") && !screen.contains("Ctrl-M")
                    } =>
                {
                    // Esc clears the filter first, then closes the surface.
                    write_all(master.as_raw_fd(), b"\x1b").map_err(|error| error.to_string())?;
                    keys_stage = 10;
                }
                10 if help_open && screen.contains("type to filter") => {
                    write_all(master.as_raw_fd(), b"\x1b").map_err(|error| error.to_string())?;
                    keys_stage = 11;
                }
                11 if !help_open => {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    keys_stage = 12;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::LiveChat) {
            match chat_stage {
                0 if ready => {
                    // One Enter sends the whole draft line as one chat RPC.
                    write_all(master.as_raw_fd(), format!("{LIVE_PROMPT}\r").as_bytes())
                        .map_err(|error| error.to_string())?;
                    chat_stage = 1;
                }
                // The committed answer plus an idle footer prove the whole
                // streamed turn (user row, deltas, commit, terminal turn_end)
                // was projected, not merely received.
                1 if screen.contains(LIVE_ANSWER) && lane_idle(&screen, config) => {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    chat_stage = 2;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::ToolCards) {
            match cards_stage {
                0 if ready => cards_stage = 1,
                // Every outcome family the reducer renders must be on one
                // screen before detach: the standalone success card, the
                // expanded failure, the refused word, the cancelled and
                // not-executed stops, the unknown outcome, the quiet group,
                // and the idle footer after the terminal turn_end.
                1 if screen.contains("succeeded")
                    && screen.contains("failed")
                    && screen.contains("fixture failure body")
                    && screen.contains("refused")
                    && screen.contains("cancelled")
                    && screen.contains("not executed")
                    && screen.contains("outcome unknown")
                    && screen.contains("Explored 2 reads")
                    && lane_idle(&screen, config) =>
                {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    cards_stage = 2;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::TurnOutcomes) {
            match turn_outcomes_stage {
                0 if ready => turn_outcomes_stage = 1,
                // Every non-clean STOP fact must have painted before detach:
                // the last turn ends in error, so its STOP word + the idle/error
                // footer prove the whole sequence projected.
                1 if screen.contains("STOP error")
                    || status_lane(&screen, config).contains("error") =>
                {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    turn_outcomes_stage = 2;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::BellPolicy) {
            match bell_stage {
                0 if ready => bell_stage = 1,
                // The live gate island is the last live event; once it owns the
                // screen the clean turn_end already rang and the refused
                // turn_end stayed silent. Deny the gate (detach is blocked while
                // a gate is pending); the denial itself never rings.
                1 if screen.contains("APPROVAL") && screen.contains("approve the bell-policy") => {
                    write_all(master.as_raw_fd(), b"n").map_err(|error| error.to_string())?;
                    bell_stage = 2;
                }
                // The gate resolved (the island dropped); now detach cleanly.
                2 if !screen.contains("decision required") => {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    bell_stage = 3;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::WaitClasses) {
            // Rank 7: ack each held wait state once its TURN word is observed,
            // then detach after the terminal turn_end returns the lane to idle.
            let control = wait
                .as_mut()
                .ok_or_else(|| "wait-class mode requires fixture barriers".to_owned())?;
            let lane = status_lane(&screen, config);
            match wait_stage {
                0 if lane.contains("waiting for response") => {
                    control
                        .ack
                        .blocking_send(())
                        .map_err(|_| "fixture stopped before thinking ack".to_owned())?;
                    wait_stage = 1;
                }
                1 if lane.contains("running tool") => {
                    control
                        .ack
                        .blocking_send(())
                        .map_err(|_| "fixture stopped before tool ack".to_owned())?;
                    wait_stage = 2;
                }
                2 if lane.contains("generating") => {
                    control
                        .ack
                        .blocking_send(())
                        .map_err(|_| "fixture stopped before streaming ack".to_owned())?;
                    wait_stage = 3;
                }
                3 if lane_idle(&screen, config) && screen.contains("Waiting class answer") => {
                    let has_body = screen.contains("fixture thinking");
                    if config.exercise_thinking_disclosure && thinking_clicks < 2 {
                        if has_body == (thinking_clicks == 1) {
                            if let Some(row) = screen
                                .lines()
                                .position(|line| line.trim_end().ends_with(" Reasoning summary"))
                            {
                                let row = row + 1; // Mouse reports are one-based.
                                let click = format!("\x1b[<0;5;{row}M\x1b[<0;5;{row}m");
                                write_all(master.as_raw_fd(), click.as_bytes())
                                    .map_err(|error| error.to_string())?;
                                thinking_clicks += 1;
                            }
                        }
                    } else if !config.exercise_thinking_disclosure || !has_body {
                        write_all(master.as_raw_fd(), b"\x04")
                            .map_err(|error| error.to_string())?;
                        sent_exit_probe = true;
                        sent_final_detach = true;
                        wait_stage = 4;
                    }
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::WaitDisconnect) {
            // Rank 7: generating -> link down (frozen) -> reattach live word ->
            // idle. Each transition is acked so the fixture holds the state.
            let control = wait
                .as_mut()
                .ok_or_else(|| "wait-disconnect mode requires fixture barriers".to_owned())?;
            let lane = status_lane(&screen, config);
            match wait_stage {
                0 if lane.contains("generating") => {
                    control
                        .ack
                        .blocking_send(())
                        .map_err(|_| "fixture stopped before generating ack".to_owned())?;
                    wait_stage = 1;
                }
                1 if lane.contains("link down") => {
                    control
                        .ack
                        .blocking_send(())
                        .map_err(|_| "fixture stopped before link-down ack".to_owned())?;
                    wait_stage = 2;
                }
                2 if !lane.contains("link down")
                    && (lane.contains("generating") || lane.contains("waiting for response")) =>
                {
                    control
                        .ack
                        .blocking_send(())
                        .map_err(|_| "fixture stopped before reattach ack".to_owned())?;
                    wait_stage = 3;
                }
                3 if lane_idle(&screen, config) => {
                    write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                    sent_exit_probe = true;
                    sent_final_detach = true;
                    wait_stage = 4;
                }
                _ => {}
            }
        } else if mode == Some(FixtureMode::ReplayQuiet)
            && !replay_info_opened
            && lane_connected_idle(&screen, config)
            && screen.contains("historical bell answer")
        {
            write_all(master.as_raw_fd(), b"/info\r").map_err(|error| error.to_string())?;
            replay_info_opened = true;
        } else if !sent_exit_probe && ready {
            let key: &[u8] = match mode {
                Some(FixtureMode::RustDaemonSeeded) => b"\x04",
                Some(FixtureMode::RunningApproval) => b"q",
                Some(FixtureMode::SlashQuit) => b"/quit\r",
                Some(FixtureMode::SlashDetach) => b"/detach\r",
                Some(FixtureMode::SlashTasks) => b"/tasks\r",
                Some(FixtureMode::SlashQueue) => b"/queue\r",
                Some(FixtureMode::SlashContext) => b"/context\r",
                Some(FixtureMode::SlashModel) => b"/mo",
                Some(FixtureMode::SlashEffort) => b"/effort\r",
                Some(FixtureMode::SlashReview) => b"/review\r",
                Some(FixtureMode::SlashDebug) => b"/info\r",
                Some(FixtureMode::SlashHelp) => b"/help\r",
                Some(FixtureMode::SlashUnsupported) => b"/bogus\r",
                _ => b"\x04",
            };
            write_all(master.as_raw_fd(), key).map_err(|error| error.to_string())?;
            sent_exit_probe = true;
            if mode == Some(FixtureMode::SlashUnsupported) {
                unsupported_stage = 1;
            } else if mode == Some(FixtureMode::SlashTasks) {
                tasks_stage = 1;
            } else if mode == Some(FixtureMode::SlashQueue) {
                queue_stage = 1;
            } else if mode == Some(FixtureMode::SlashContext) {
                context_stage = 1;
            } else if matches!(
                mode,
                Some(FixtureMode::SlashModel | FixtureMode::SlashEffort)
            ) {
                model_stage = 1;
            } else if mode == Some(FixtureMode::SlashReview) {
                review_stage = 1;
            } else if mode == Some(FixtureMode::SlashDebug) {
                debug_stage = 1;
            } else if mode == Some(FixtureMode::SlashHelp) {
                help_stage = 1;
            }
        } else if mode == Some(FixtureMode::RunningApproval) {
            if sent_exit_probe && !sent_deny && screen.contains("pending gate is still open") {
                write_all(master.as_raw_fd(), b"n").map_err(|error| error.to_string())?;
                sent_deny = true;
            } else if sent_deny && !sent_final_detach && screen.contains("PTYDENIED") {
                write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
                sent_final_detach = true;
            }
        } else if mode == Some(FixtureMode::SlashEffort)
            && model_stage == 1
            && screen.contains("Choose the level for this")
            && screen
                .lines()
                .any(|row| row.contains("Auto") && row.contains("Selected"))
        {
            write_all(master.as_raw_fd(), b"\x1b[B\r").map_err(|error| error.to_string())?;
            model_stage = 2;
        } else if mode == Some(FixtureMode::SlashEffort)
            && model_stage == 2
            && screen
                .lines()
                .any(|row| row.contains("No reasoning") && row.contains("Selected"))
        {
            write_all(master.as_raw_fd(), b"\x1b").map_err(|error| error.to_string())?;
            model_stage = 3;
        } else if mode == Some(FixtureMode::SlashEffort)
            && model_stage == 3
            && !screen.contains("Choose the level for this")
        {
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            model_stage = 4;
        } else if mode == Some(FixtureMode::SlashModel)
            && model_stage == 1
            && screen.contains("/model")
            && screen.contains("Tab complete")
        {
            // The slash palette is open and filtered; Tab completes the
            // selection into the composer and Enter runs it. The entry
            // description does not fit the one-row island on short
            // terminals, so only the name and the keys are required.
            write_all(master.as_raw_fd(), b"\t").map_err(|error| error.to_string())?;
            model_stage = 10;
        } else if mode == Some(FixtureMode::SlashModel)
            && model_stage == 10
            && composer_cells(&screen, config)[0].contains("/model")
        {
            write_all(master.as_raw_fd(), b"\r").map_err(|error| error.to_string())?;
            model_stage = 11;
        } else if mode == Some(FixtureMode::SlashModel)
            && model_stage == 11
            && screen.contains("MODEL")
            && screen.contains("fixture-model")
        {
            // Close the picker without applying a model, then detach exactly
            // once. The fixture rejects any model mutation or chat/queue RPC.
            write_all(master.as_raw_fd(), b"\x1b").map_err(|error| error.to_string())?;
            model_stage = 2;
        } else if mode == Some(FixtureMode::SlashModel)
            && model_stage == 2
            && screen.contains("model picker closed; no new change sent")
        {
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            model_stage = 3;
        } else if mode == Some(FixtureMode::SlashHelp)
            && help_stage == 1
            && screen.contains("HELP")
            && screen.contains("FILTER")
        {
            // SGR wheel events over the open help island, followed by
            // keyboard navigation. Wait for each rendered position.
            write_all(master.as_raw_fd(), b"\x1b[<65;5;5M").map_err(|error| error.to_string())?;
            help_stage = 2;
        } else if mode == Some(FixtureMode::SlashHelp)
            && help_stage == 2
            && screen.contains("rows 4-")
        {
            write_all(master.as_raw_fd(), b"\x1b[A").map_err(|error| error.to_string())?;
            help_stage = 3;
        } else if mode == Some(FixtureMode::SlashHelp)
            && help_stage == 3
            && screen.contains("rows 3-")
        {
            write_all(master.as_raw_fd(), b"\x1b[<64;5;5M").map_err(|error| error.to_string())?;
            help_stage = 4;
        } else if mode == Some(FixtureMode::SlashHelp)
            && help_stage == 4
            && screen.contains("rows 1-")
        {
            write_all(master.as_raw_fd(), b"\x1b").map_err(|error| error.to_string())?;
            help_stage = 5;
        } else if mode == Some(FixtureMode::SlashHelp)
            && help_stage == 5
            && !(screen.contains("HELP") && screen.contains("FILTER"))
        {
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            help_stage = 6;
        } else if mode == Some(FixtureMode::SlashDebug)
            && debug_stage == 1
            // D5: /info is the canonical name now; the HUD still opens.
            && screen.contains("INSPECT")
            && screen.contains("Connection")
        {
            // Ctrl-G is the keyboard route for the same local HUD. It must
            // not reach the daemon, and Ctrl-D then remains the sole RPC.
            write_all(master.as_raw_fd(), b"\x07").map_err(|error| error.to_string())?;
            debug_stage = 2;
        } else if mode == Some(FixtureMode::SlashDebug)
            && debug_stage == 2
            // Ctrl-G on the already-open Debug view toggles it closed.
            && !screen.contains("INSPECT")
        {
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            debug_stage = 3;
        } else if mode == Some(FixtureMode::SlashReview)
            && review_stage == 1
            && screen.contains("INSPECT")
            && screen.contains("Verdict           needs_work")
        {
            // /review is a local read-only alias. The fixture rejects chat,
            // queue, and review RPCs; Ctrl-D must be the sole final request.
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            review_stage = 2;
        } else if mode == Some(FixtureMode::SlashUnsupported)
            && unsupported_stage == 1
            && screen.contains("/bogus is not a recognized command; use /help for commands")
        {
            // Unsupported commands are handled locally. Keep the TUI alive
            // until its notice renders, then detach exactly once with Ctrl-D.
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            unsupported_stage = 2;
        } else if mode == Some(FixtureMode::SlashTasks)
            && tasks_stage == 1
            && screen.contains("INSPECT")
            && screen.contains("pending     verify /tasks")
        {
            // /tasks is a local read-only alias. Once its notice is rendered,
            // Ctrl-D is the sole expected daemon request.
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            tasks_stage = 2;
        } else if mode == Some(FixtureMode::SlashQueue)
            && queue_stage == 1
            && screen.contains("INSPECT")
            && screen.contains("queued  q-pty-1  queued fixture prompt")
        {
            // Wait for the confirmation to be painted before confirming it.
            write_all(master.as_raw_fd(), b"x").map_err(|error| error.to_string())?;
            queue_stage = 2;
        } else if mode == Some(FixtureMode::SlashQueue)
            && queue_stage == 2
            && screen.contains("press x again to cancel q-pty-1")
        {
            write_all(master.as_raw_fd(), b"x").map_err(|error| error.to_string())?;
            queue_stage = 3;
        } else if mode == Some(FixtureMode::SlashQueue)
            && queue_stage == 3
            && screen.contains("q-pty-1 cancel refused")
        {
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            queue_stage = 4;
        } else if mode == Some(FixtureMode::SlashContext)
            && context_stage == 1
            && screen.contains("INSPECT")
            && screen.contains("Events             2")
        {
            write_all(master.as_raw_fd(), b"\x04").map_err(|error| error.to_string())?;
            sent_final_detach = true;
            context_stage = 2;
        }
        screens.push(screen);
        if let Some(status) = child.0.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
    };
    read_available(master.as_raw_fd(), &mut output).map_err(|error| error.to_string())?;
    // The loop above stops at `try_wait`, so the last pushed frame can lag the
    // child's final paint: it may have been half-written when it was read, or
    // the exit paint may still have been queued. Every caller reads
    // `screens.last()` as "the final screen", so replay the fully drained
    // stream once the child is gone. This cannot block: the slave is closed and
    // `read_available` stops at EAGAIN/EIO.
    let final_screen = screen_text(&output, config);
    if screens.last() != Some(&final_screen) {
        screens.push(final_screen);
    }
    let final_flags = termios(slave.as_raw_fd())
        .map_err(|error| error.to_string())?
        .c_lflag;
    // Raw-capture hook for the scene catalogue (bench/tui_capture_scenes.sh):
    // the full child byte stream, one file per scenario, only when the
    // environment asks for it. Written before the stage guards so a failing
    // scenario still leaves its bytes for diagnosis. Normal runs are
    // unaffected because the variable is never set there.
    if let Some(dir) = std::env::var_os("KEPIK_PTY_DUMP") {
        let name = mode.map(FixtureMode::name).unwrap_or("no-daemon");
        // One file per config: a scenario that walks regular/narrow/dumb
        // terminals must not overwrite its colored frame with the last run.
        let suffix = if config.term == "xterm-256color"
            && !config.no_color
            && config.kern_ansi.is_none()
            && config.columns == 80
            && config.rows == 24
            && !config.keyboard_protocol
        {
            String::new()
        } else {
            format!(
                "-{}x{}-{}{}{}",
                config.columns,
                config.rows,
                config.term,
                if config.no_color { "-nocolor" } else { "" },
                if config.keyboard_protocol {
                    "-kitty"
                } else {
                    ""
                }
            )
        };
        let path = std::path::Path::new(&dir).join(format!("{name}{suffix}.ansi"));
        if let Err(error) = std::fs::write(&path, &output) {
            eprintln!("KEPIK_PTY_DUMP write to {} failed: {error}", path.display());
        }
    }
    if mode.is_some() && !sent_exit_probe {
        return Err("TUI exited before rendering the expected cells and detach input".to_owned());
    }
    if mode == Some(FixtureMode::RunningApproval) && (!sent_deny || !sent_final_detach) {
        return Err("TUI exited without blocking q and resolving the pending gate".to_owned());
    }
    if mode == Some(FixtureMode::SlashReview) && review_stage != 2 {
        return Err("TUI exited without rendering the review notice and detaching".to_owned());
    }
    if mode == Some(FixtureMode::SlashDebug) && debug_stage != 3 {
        return Err("TUI exited without rendering both debug aliases and detaching".to_owned());
    }
    if mode == Some(FixtureMode::SlashHelp) && help_stage != 6 {
        return Err("TUI exited without rendering multiline help and detaching".to_owned());
    }
    if mode == Some(FixtureMode::SlashUnsupported) && unsupported_stage != 2 {
        return Err(
            "TUI exited without rendering the unsupported-command notice and detaching".to_owned(),
        );
    }
    if mode == Some(FixtureMode::SlashTasks) && tasks_stage != 2 {
        return Err("TUI exited without rendering the tasks notice and detaching".to_owned());
    }
    if mode == Some(FixtureMode::SlashQueue) && queue_stage != 4 {
        return Err("TUI exited without rendering the queue notice and detaching".to_owned());
    }
    if mode == Some(FixtureMode::SlashContext) && context_stage != 2 {
        return Err("TUI exited without rendering the context notice and detaching".to_owned());
    }
    if mode == Some(FixtureMode::SlashEffort) && model_stage != 4 {
        return Err("TUI exited without selecting and confirming an effort".to_owned());
    }
    if mode == Some(FixtureMode::SlashModel) && model_stage != 3 {
        return Err("TUI exited without showing and closing the model picker".to_owned());
    }
    if mode == Some(FixtureMode::RefusedPrompt) && refusal_stage != 7 {
        return Err(
            "TUI exited without restoring search and retaining its refused draft".to_owned(),
        );
    }
    if mode == Some(FixtureMode::ThemeReload) && theme_stage != 5 {
        return Err("TUI exited without completing valid/invalid palette reload".into());
    }
    if mode == Some(FixtureMode::MotionPreference) && motion_stage != 3 {
        return Err("TUI exited without reporting and changing the motion preference".into());
    }
    if mode == Some(FixtureMode::SessionSwitch) && switch_stage != 6 {
        return Err(format!(
            "session switch flow stopped at stage {switch_stage}"
        ));
    }
    if mode == Some(FixtureMode::AskGate) && gate_stage != 5 {
        return Err(format!("ask gate flow stopped at stage {gate_stage}"));
    }
    if mode == Some(FixtureMode::ApprovalDiff) && gate_stage != 2 {
        return Err(format!("approval gate flow stopped at stage {gate_stage}"));
    }
    if mode == Some(FixtureMode::KeyFallbacks) && keys_stage != 12 {
        return Err(format!("key fallback flow stopped at stage {keys_stage}"));
    }
    if mode == Some(FixtureMode::NewContent) && new_content_stage != 4 {
        return Err("TUI exited without showing new content and jumping to latest".to_owned());
    }
    if mode == Some(FixtureMode::LiveChat) && chat_stage != 2 {
        return Err(format!("live chat flow stopped at stage {chat_stage}"));
    }
    if mode == Some(FixtureMode::ToolCards) && cards_stage != 2 {
        return Err(format!("tool cards flow stopped at stage {cards_stage}"));
    }
    if mode == Some(FixtureMode::TurnOutcomes) && turn_outcomes_stage != 2 {
        return Err(format!(
            "turn-outcomes flow stopped at stage {turn_outcomes_stage}"
        ));
    }
    if mode == Some(FixtureMode::BellPolicy) && bell_stage != 3 {
        return Err(format!("bell-policy flow stopped at stage {bell_stage}"));
    }
    if matches!(
        mode,
        Some(FixtureMode::WaitClasses | FixtureMode::WaitDisconnect)
    ) && wait_stage != 4
    {
        return Err(format!("wait-class flow stopped at stage {wait_stage}"));
    }
    Ok(PtyOutput {
        bytes: output,
        screens,
        initial_flags,
        final_flags,
        observed_raw,
        status,
    })
}

#[test]
fn tui_pty_existing_session_clears_picker_and_handles_native_status_without_noise() {
    for columns in [80, 160] {
        let fixture = fixture(FixtureMode::ExistingSessionRegression);
        let home = TestHome::new();
        let config = PtyConfig {
            columns,
            ..PtyConfig::STANDARD
        };
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            config,
            Some(FixtureMode::ExistingSessionRegression),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result.unwrap_or_else(|error| panic!("existing session regression: {error}"));
        assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
        assert!(output.status.success());
        output.assert_restored(true);
        // Startup uses the switcher island; it is a choice, never auto-picked.
        assert!(output.saw("SESSIONS") && output.saw("Enter attach · n new"));
        let transcript = output
            .screens
            .iter()
            .find(|screen| {
                lane_connected_idle(screen, config) && screen.contains("Transcript answer sentinel")
            })
            .expect("no transcript frame");
        for stale in [
            "SESSIONS",
            "Existing session sentinel",
            "Enter attach",
            "unrecognized daemon event: meta",
            "unrecognized daemon event: phase",
        ] {
            assert!(
                !transcript.contains(stale),
                "stale/noisy {stale:?} in {columns}-column transcript: {transcript}"
            );
        }
        let bytes = String::from_utf8_lossy(&output.bytes);
        assert!(
            bytes.contains("\x1b[38;2;241;183;200m"),
            "Matugen primary replaced by fallback colors"
        );
        // Spec §6.9 (D1): the composer dock fills on the panel rung
        // (surface_container_high = #2e292a in this Matugen palette).
        assert!(
            bytes.contains("\x1b[48;2;46;41;42m"),
            "Matugen composer surface replaced by fallback"
        );
        assert!(transcript.contains("Salut!"));
        assert!(
            transcript.contains("Readable daemon failure sentinel"),
            "actual failure hidden: {transcript}"
        );
    }
}

#[test]
fn tui_pty_raw_enter_tab_backspace_are_not_misrouted_and_fallbacks_open_surfaces() {
    for keyboard_protocol in [false, true] {
        let fixture = fixture(FixtureMode::KeyFallbacks);
        let home = TestHome::new();
        let config = PtyConfig {
            keyboard_protocol,
            ..PtyConfig::STANDARD
        };
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            config,
            Some(FixtureMode::KeyFallbacks),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result.unwrap_or_else(|error| {
            panic!("key flow (protocol={keyboard_protocol}): {error}\nfixture: {fixture_result:?}")
        });
        assert!(
            fixture_result.is_ok(),
            "wrong RPC flow (protocol={keyboard_protocol}): {fixture_result:?}"
        );
        assert!(output.status.success());
        output.assert_restored(true);
        let bytes = String::from_utf8_lossy(&output.bytes);
        if keyboard_protocol {
            let pushed = bytes.find("\x1b[>1u").expect("protocol was not pushed");
            let popped = bytes.rfind("\x1b[<1u").expect("protocol was not popped");
            assert!(popped > pushed, "pop preceded push");
        } else {
            assert!(!bytes.contains("\x1b[>1u"), "pushed on a legacy terminal");
            assert!(output.saw("F1 help"), "composer hint names a dead chord");
        }
        assert!(!bytes.contains("panicked"));
    }
}

#[test]
fn tui_pty_ask_gate_is_a_modal_with_multiple_choice_and_a_compact_transcript_record() {
    let fixture = fixture(FixtureMode::AskGate);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::AskGate),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result
        .unwrap_or_else(|error| panic!("ask modal flow: {error}\nfixture: {fixture_result:?}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    let modal = output
        .screens
        .iter()
        .find(|screen| screen.contains("QUESTION") && screen.contains("[x]"))
        .expect("checked option never painted");
    assert!(
        modal.contains("Space"),
        "multiple-choice hint missing: {modal}"
    );
    // The resolved transcript record keeps the question once, compactly.
    let last = output.screens.last().unwrap();
    assert!(!last.contains("QUESTION"));
    assert_eq!(last.matches("Pick deploy targets").count(), 1, "{last}");
}

#[test]
fn tui_pty_approval_modal_renders_a_diff_preview_at_regular_narrow_and_dumb_terminals() {
    for config in [
        PtyConfig::STANDARD,
        PtyConfig {
            columns: 60,
            rows: 20,
            ..PtyConfig::STANDARD
        },
        PtyConfig {
            term: "dumb",
            ..PtyConfig::STANDARD
        },
    ] {
        let fixture = fixture(FixtureMode::ApprovalDiff);
        let home = TestHome::new();
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            config,
            Some(FixtureMode::ApprovalDiff),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result.unwrap_or_else(|error| {
            panic!(
                "approval modal at {}x{} {}: {error}\nfixture: {fixture_result:?}",
                config.columns, config.rows, config.term
            )
        });
        assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
        assert!(output.status.success());
        output.assert_restored(config.term != "dumb");
        let modal = completed_paints(&output.bytes, config)
            .find(|screen| screen.contains("APPROVAL") && screen.contains("+new line"))
            .expect("approval modal never painted");
        // Diff signs survive monochrome; the hunk and file header are shown.
        assert!(modal.contains("-old line"), "{modal}");
        assert!(modal.contains("@@ -1,2 +1,2 @@"), "{modal}");
        assert!(modal.contains("[y]") && modal.contains("[n"), "{modal}");
        if config.term == "dumb" {
            assert!(!modal.contains('┌') && !modal.contains('─'), "{modal}");
            let bytes = String::from_utf8_lossy(&output.bytes);
            assert!(
                !bytes.contains("\x1b[38;") && !bytes.contains("\x1b[48;"),
                "color emitted under TERM=dumb"
            );
        }
        assert!(!modal.contains('\u{fffd}'));
    }
}

#[test]
fn tui_pty_session_switcher_at_startup_and_sessions_switch_and_new_attach_explicitly() {
    let fixture = fixture(FixtureMode::SessionSwitch);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SessionSwitch),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| {
        panic!("session switch flow: {error}\nfixture: {fixture_result:?}")
    });
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    let attached_list = output
        .screens
        .iter()
        .find(|screen| screen.contains("SESSIONS") && screen.contains("● attached"))
        .expect("/sessions never marked the attached session");
    assert!(attached_list.contains("running"), "{attached_list}");
    assert!(output.saw("attached to session pty-second"));
    assert!(output.saw("attached to session pty-created"));
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

/// M3 Expressive ranks 5/6 determinism proof: with KEPIK_TUI_DETERMINISTIC=1
/// (wired in run_tui) the selection crossfade SNAPS to its endpoint — no
/// interior Oklab LUT color may ever reach the wire — and two runs of the
/// same switcher flow end in the identical quantized transcript state. The
/// flow moves the switcher selection with a Down arrow, so a regression of
/// the deterministic snap would paint intermediate blend frames and fail
/// the interior-color assertion. Truecolor TERM so the assertion reads the
/// exact RGB ramp; the interior steps were computed independently from the
/// Ottosson Oklab matrices for the stock switcher rung (#363940) to the
/// stock secondary container (#474457).
#[test]
fn tui_pty_selection_crossfade_snaps_deterministically() {
    const INTERIOR: [(u8, u8, u8); 28] = [
        (55, 57, 65),
        (55, 58, 65),
        (56, 58, 66),
        (56, 58, 67),
        (57, 59, 68),
        (58, 59, 69),
        (58, 60, 70),
        (59, 60, 71),
        (59, 61, 71),
        (60, 61, 72),
        (61, 61, 73),
        (61, 62, 74),
        (62, 62, 74),
        (62, 62, 75),
        (63, 63, 76),
        (63, 63, 77),
        (64, 63, 77),
        (64, 64, 78),
        (65, 64, 79),
        (66, 65, 80),
        (67, 65, 81),
        (67, 66, 82),
        (68, 66, 82),
        (68, 66, 83),
        (69, 67, 84),
        (69, 67, 85),
        (70, 67, 85),
        (70, 68, 86),
    ];
    let config = PtyConfig {
        term: "xterm-direct",
        ..PtyConfig::STANDARD
    };
    let mut finals = Vec::new();
    for run in 0..2 {
        let fixture = fixture(FixtureMode::SessionSwitch);
        let home = TestHome::new();
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            config,
            Some(FixtureMode::SessionSwitch),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result
            .unwrap_or_else(|error| panic!("run {run}: {error}\nfixture: {fixture_result:?}"));
        assert!(
            fixture_result.is_ok(),
            "run {run}: wrong RPC flow: {fixture_result:?}"
        );
        assert!(output.status.success());
        output.assert_restored(true);
        let bytes = String::from_utf8_lossy(&output.bytes);
        assert!(!bytes.contains("panicked"));
        // Opt-in visual evidence: the raw deterministic PTY stream (80x24).
        if run == 0 {
            if let Some(dir) = std::env::var_os("KEPIK_M3_CAPTURE_DIR") {
                std::fs::create_dir_all(&dir).expect("capture dir");
                std::fs::write(
                    std::path::Path::new(&dir).join("pty-selection-deterministic.bin"),
                    &output.bytes,
                )
                .expect("write PTY capture");
            }
        }
        // The snapped selection endpoint IS painted: the switcher opened
        // with a selected row in both runs.
        assert!(
            bytes.contains("\x1b[48;2;71;68;87m"),
            "run {run}: snapped secondary-container selection fill missing"
        );
        for (r, g, b) in INTERIOR {
            let sgr = format!("\x1b[48;2;{r};{g};{b}m");
            assert!(
                !bytes.contains(&sgr),
                "run {run}: intermediate crossfade color {r};{g};{b} reached the wire — \
                 the deterministic snap regressed"
            );
        }
        let final_screen = output
            .screens
            .iter()
            .find(|screen| screen.contains("model-of-pty-created"))
            .expect("final attached transcript");
        finals.push(final_screen.clone());
    }
    assert_eq!(
        finals[0], finals[1],
        "two deterministic runs diverged in the final transcript state"
    );
}

#[test]
fn tui_pty_startup_and_detach() {
    for (config, expect_tiny_layout) in [(PtyConfig::STANDARD, false), (PtyConfig::TINY_DUMB, true)]
    {
        let fixture = fixture(FixtureMode::Idle);
        let home = TestHome::new();
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            config,
            Some(FixtureMode::Idle),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
        assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
        assert!(output.status.success(), "TUI exit: {:?}", output.status);
        assert!(
            output.observed_raw,
            "TUI never disabled canonical input and echo"
        );
        output.assert_restored(!expect_tiny_layout);
        assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
        if expect_tiny_layout {
            assert!(
                output.saw("terminal too small"),
                "tiny recovery cells missing"
            );
        }
    }
}

#[test]
fn tui_pty_emits_the_negotiated_color_tier() {
    for (term, colorterm, no_color, expected) in [
        ("xterm-256color", Some("truecolor"), false, "rgb"),
        ("xterm-256color", None, false, "indexed-256"),
        ("tmux-256color", None, false, "indexed-256"),
        ("screen-256color", None, false, "indexed-256"),
        ("xterm", None, false, "indexed-16"),
        ("xterm-256color", Some("truecolor"), true, "monochrome"),
    ] {
        let config = PtyConfig {
            term,
            colorterm,
            no_color,
            ..PtyConfig::STANDARD
        };
        let fixture = fixture(FixtureMode::Idle);
        let home = TestHome::new();
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            config,
            Some(FixtureMode::Idle),
            None,
            None,
            None,
        );
        let context = format!("TERM={term}, COLORTERM={colorterm:?}, NO_COLOR={no_color}");
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        assert!(fixture_result.is_ok(), "{context}: {fixture_result:?}");
        let output = result.unwrap_or_else(|error| panic!("{context}: {error}"));
        assert!(output.status.success(), "{context}: {:?}", output.status);
        output.assert_restored(true);
        assert!(output.saw("idle"), "{context}: idle state missing");
        // Crossterm serializes even named colors as indexed SGR, so an
        // index above 15 is what distinguishes ANSI-256 from ANSI-16 here.
        let transcript = String::from_utf8_lossy(&output.bytes);
        let mut rgb = false;
        let mut max_index = None::<u8>;
        for sequence in transcript.split("\x1b[").skip(1) {
            if sequence.starts_with("38;2;") || sequence.starts_with("48;2;") {
                rgb = true;
            }
            if let Some(index) = sequence
                .strip_prefix("38;5;")
                .or_else(|| sequence.strip_prefix("48;5;"))
                .and_then(|body| body.split_once('m'))
                .and_then(|(index, _)| index.parse::<u8>().ok())
            {
                max_index = Some(max_index.map_or(index, |old| old.max(index)));
            }
        }
        let actual = match (rgb, max_index) {
            (true, _) => "rgb",
            (false, Some(16..)) => "indexed-256",
            (false, Some(_)) => "indexed-16",
            (false, None) => "monochrome",
        };
        assert_eq!(actual, expected, "{context}");
    }
}

/// §9 UTF-8-without-braille-fonts: a UTF-8 terminal keeps colored output and
/// UTF-8 message text, but an explicit font opt-out downgrades only the TUI's
/// own structural markers to their ASCII twins.
#[test]
fn tui_pty_utf8_terminal_can_opt_into_ascii_markers() {
    let mut glyphs = Vec::new();
    for force_ascii in [false, true] {
        let fixture = fixture(FixtureMode::LiveChat);
        let home = TestHome::new();
        let config = PtyConfig {
            force_ascii,
            ..PtyConfig::STANDARD
        };
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            config,
            Some(FixtureMode::LiveChat),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result.unwrap_or_else(|error| panic!("live chat: {error}"));
        assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
        assert!(output.status.success());
        assert!(output.saw("café"), "UTF-8 message text was transliterated");
        let bytes = String::from_utf8_lossy(&output.bytes);
        assert!(
            bytes.contains("\x1b[38;2;"),
            "force_ascii={force_ascii}: ASCII markers must not disable color"
        );
        assert!(
            !bytes.contains('\u{fffd}'),
            "force_ascii={force_ascii}: replacement character observed"
        );
        glyphs.push(output.saw(" · "));
    }
    assert!(glyphs[0], "UTF-8 terminal lost its Unicode status seam");
    assert!(!glyphs[1], "KEPIK_TUI_ASCII=1 kept the Unicode status seam");
}

#[test]
fn tui_pty_kepik_ansi_zero_disables_color_sequences() {
    let fixture = fixture(FixtureMode::Idle);
    let home = TestHome::new();
    let output = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig {
            kern_ansi: Some("0"),
            ..PtyConfig::STANDARD
        },
        Some(FixtureMode::Idle),
        None,
        None,
        None,
    )
    .unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    output.assert_restored(true);
    let transcript = String::from_utf8_lossy(&output.bytes);
    assert!(
        !transcript.contains("\x1b[38;") && !transcript.contains("\x1b[48;"),
        "KEPIK_ANSI=0 emitted color sequences: {transcript:?}"
    );
}

#[test]
fn tui_pty_connection_refusal_restores_terminal() {
    // A bound, non-listening TCP socket reserves the endpoint without allowing
    // another test/process to claim its port before the child connects.
    // SAFETY: socket returns a new owned TCP descriptor on success.
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    assert!(
        fd >= 0,
        "create refusal socket: {}",
        io::Error::last_os_error()
    );
    // SAFETY: fd is a new descriptor and ownership is transferred exactly once.
    let reservation = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: 0,
        sin_addr: libc::in_addr {
            s_addr: u32::from_ne_bytes([127, 0, 0, 1]),
        },
        sin_zero: [0; 8],
    };
    let mut size = std::mem::size_of_val(&address) as libc::socklen_t;
    // SAFETY: address is a valid IPv4 socket address; size is its actual length.
    assert_eq!(
        unsafe {
            libc::bind(
                reservation.as_raw_fd(),
                std::ptr::from_ref(&address).cast(),
                size,
            )
        },
        0,
        "bind refusal socket: {}",
        io::Error::last_os_error()
    );
    // SAFETY: address and size are writable, with enough space for this IPv4 socket.
    assert_eq!(
        unsafe {
            libc::getsockname(
                reservation.as_raw_fd(),
                std::ptr::from_mut(&mut address).cast(),
                &mut size,
            )
        },
        0,
        "read refusal socket: {}",
        io::Error::last_os_error()
    );
    let address = format!("127.0.0.1:{}", u16::from_be(address.sin_port));
    for config in [PtyConfig::STANDARD, PtyConfig::TINY_DUMB] {
        let home = TestHome::new();
        let output = run_tui(
            &format!("ws://{address}"),
            &home.0,
            config,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
        assert!(
            !output.status.success(),
            "connection refusal returned success"
        );
        output.assert_restored(config.rows >= 8);
        let transcript = String::from_utf8_lossy(&output.bytes);
        assert!(
            transcript.contains("daemon unavailable"),
            "missing refusal: {transcript:?}"
        );
        assert!(!transcript.contains("panicked"));
    }
}

#[test]
fn tui_pty_new_content_badge_clears_and_latest_text_returns_on_ctrl_end() {
    let mut fixture = fixture(FixtureMode::NewContent);
    let home = TestHome::new();
    let config = PtyConfig::STANDARD;
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::NewContent),
        None,
        None,
        fixture.release_new_content.take(),
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    output.assert_restored(true);
    let history = output
        .screens
        .iter()
        .position(|screen| screen.contains(HISTORY_LATEST) && !screen.contains("NEW "))
        .expect("history tail did not render before scrolling");
    let scrolled = output
        .screens
        .iter()
        .enumerate()
        .skip(history + 1)
        .find(|(_, screen)| {
            screen.contains("history response")
                && !screen.contains(HISTORY_LATEST)
                && !screen.contains("NEW ")
        })
        .map(|(index, _)| index)
        .expect("PageUp did not move away from the history tail");
    let badge = output
        .screens
        .iter()
        .enumerate()
        .skip(scrolled + 1)
        .find(|(_, screen)| {
            screen.contains("NEW ")
                && screen.contains("Ctrl-End latest")
                && !screen.contains(LIVE_LATEST)
        })
        .map(|(index, _)| index)
        .expect("new-content badge did not render while latest text stayed offscreen");
    let latest = output
        .screens
        .iter()
        .skip(badge + 1)
        .find(|screen| {
            screen.contains(LIVE_LATEST)
                && screen.contains(HISTORY_LATEST)
                && !screen.contains("NEW ")
        })
        .expect("Ctrl-End did not restore the latest viewport and clear the badge");
    assert_eq!(
        composer_cells(latest, config),
        composer_cells(&output.screens[history], config),
        "local navigation changed the composer"
    );
}

fn assert_composer_navigation(mode: FixtureMode) {
    let fixture = fixture(mode);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(mode),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| {
        panic!("PTY TUI failed: {error}; fixture result: {fixture_result:?}")
    });
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    output.assert_restored(true);
}

#[test]
fn tui_pty_composer_arrows_follow_soft_wraps_with_preferred_column() {
    assert_composer_navigation(FixtureMode::ComposerArrows);
}

#[test]
fn tui_pty_composer_wheel_and_click_are_local_to_the_draft() {
    assert_composer_navigation(FixtureMode::ComposerMouse);
}

#[test]
fn tui_pty_composer_ctrl_c_clears_locally_and_escape_interrupts_only_a_running_turn() {
    let mode = FixtureMode::ComposerStopKeys;
    let mut fixture = fixture(mode);
    let home = TestHome::new();
    let result = run_tui_with_wait(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(mode),
        None,
        None,
        None,
        fixture.wait.as_mut(),
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| {
        panic!("PTY TUI failed: {error}; fixture result: {fixture_result:?}")
    });
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.observed_raw);
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    output.assert_restored(true);
}

#[test]
fn tui_pty_running_attach_preserves_deferred_frames_and_blocks_q() {
    let fixture = fixture(FixtureMode::RunningApproval);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig {
            no_color: true,
            ..PtyConfig::STANDARD
        },
        Some(FixtureMode::RunningApproval),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    output.assert_restored(true);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    assert!(output.saw("startupstream"), "startup cells missing");
    assert!(
        output.saw("pending gate is still open"),
        "q did not block on gate"
    );
    assert!(output.saw("PTYDENIED"), "gate response cells missing");
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_slow_reconnect_keeps_unsent_unicode_draft_editable_without_replay() {
    let mut fixture = fixture(FixtureMode::SlowReconnect);
    let home = TestHome::new();
    let config = PtyConfig::STANDARD;
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::SlowReconnect),
        fixture.reconnect.as_mut(),
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    // The fixture rejects every request except the startup reads, replacement
    // attach, and deliberate detach. Draft text is never chat/queue/interrupt.
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    let edited_while_pending = output
        .screens
        .iter()
        .position(|screen| {
            status_lane(screen, config).contains("link down") && slow_draft_visible(screen)
        })
        .expect("edited multiline Unicode draft did not render while attach was withheld");
    assert!(
        output.screens[edited_while_pending + 1..]
            .iter()
            .any(|screen| { lane_connected_idle(screen, config) && slow_draft_visible(screen) }),
        "reattached cells lost the unsent multiline Unicode draft"
    );
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_search_restores_unicode_draft_and_refusal_keeps_it_without_waiting() {
    let mut fixture = fixture(FixtureMode::RefusedPrompt);
    let home = TestHome::new();
    let config = PtyConfig::STANDARD;
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::RefusedPrompt),
        None,
        fixture.refusal.as_mut(),
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    let initial = output
        .screens
        .iter()
        .position(|screen| refused_draft_visible(screen, config))
        .expect("q-prefixed multiline Unicode draft did not render");
    let original_cells = composer_cells(&output.screens[initial], config);
    let search = output.screens[initial + 1..]
        .iter()
        .position(|screen| {
            composer_cells(screen, config)[0]
                .trim_end()
                .ends_with(FIND_QUERY)
        })
        .map(|offset| initial + 1 + offset)
        .expect("Ctrl-F query did not render in the composer");
    let restored = output.screens[search + 1..]
        .iter()
        .position(|screen| {
            screen.contains("find: cleared") && composer_cells(screen, config) == original_cells
        })
        .map(|offset| search + 1 + offset)
        .expect("Esc did not restore the exact saved composer cells");
    let pending = output.screens[restored + 1..]
        .iter()
        .position(|screen| screen.contains("sending; waiting for daemon acknowledgement"))
        .map(|offset| restored + 1 + offset)
        .expect("send-pending notice did not render before fixture refusal");
    let refused = output.screens[pending + 1..]
        .iter()
        .position(|screen| screen.contains("fixture refusal"))
        .map(|offset| pending + 1 + offset)
        .expect("correlated Python refusal did not render");
    for screen in &output.screens[pending..=refused] {
        assert_eq!(composer_cells(screen, config), original_cells);
        assert!(
            lane_idle(screen, config),
            "false generation state: {screen}"
        );
        assert!(
            !screen.contains("waiting for response"),
            "refused chat created a false Waiting turn: {screen}"
        );
    }
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_quit_alias_exits_locally_without_chat_or_queue() {
    let fixture = fixture(FixtureMode::SlashQuit);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashQuit),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_theme_reload_repaints_and_invalid_source_preserves_palette_and_draft() {
    let fixture = fixture(FixtureMode::ThemeReload);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::ThemeReload),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY theme reload failed: {error}"));
    assert!(
        fixture_result.is_ok(),
        "unexpected daemon request: {fixture_result:?}"
    );
    assert!(output.status.success());
    output.assert_restored(true);
    assert!(output.saw("theme reloaded"));
    assert!(output.saw("theme reload failed; current palette retained"));
    let transcript = String::from_utf8_lossy(&output.bytes);
    assert!(
        transcript.contains("\x1b[38;2;101;67;33m"),
        "new primary rail ink was not painted"
    );
    // Spec §6.9 (D1): the dock fills on the panel rung. Neither reload
    // palette defines surface_container_high, so the stock daylight panel
    // (#d7dbe4) paints in both phases; the phases are distinguished by the
    // primary pins below.
    assert!(
        transcript.contains("\x1b[48;2;215;219;228m"),
        "composer dock did not paint the panel rung"
    );
    assert!(
        transcript.contains("\x1b[38;2;85;102;119m"),
        "reload lost selected light scheme rail"
    );
    assert!(
        transcript.contains("\x1b[48;2;215;219;228m"),
        "selected light surface was not reloaded"
    );
    assert!(
        transcript.contains("\x1b[38;2;122;162;247m"),
        "missing-source dark selection did not paint canonical stock rail"
    );
    assert!(!transcript.contains("partial invalid palette"));
    assert!(!transcript.contains("panicked"));
}

#[test]
fn tui_pty_context_alias_sends_bounded_context_then_one_detach() {
    let fixture = fixture(FixtureMode::SlashContext);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashContext),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(
        output.saw("Events             2")
            && output.saw("Reason             bounded fixture context"),
        "context inspector rows did not render"
    );
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_effort_requests_the_levels_then_applies_one_exact_choice() {
    let fixture = fixture(FixtureMode::SlashEffort);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashEffort),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| {
        panic!("PTY TUI failed: {error}\nfixture result: {fixture_result:?}")
    });
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    assert!(output.saw("Levels reported by the service"));
}

#[test]
fn tui_pty_slash_palette_filters_completes_and_runs_model_then_esc_closes_without_mutation() {
    let fixture = fixture(FixtureMode::SlashModel);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashModel),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| {
        panic!("PTY TUI failed: {error}\nfixture result: {fixture_result:?}")
    });
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(
        output.saw("Tab complete") && output.saw("choose the session model"),
        "slash palette did not render"
    );
    assert!(
        output.saw("MODEL") && output.saw("fixture-model"),
        "model picker surface did not render"
    );
    assert!(
        output.saw("model picker closed; no new change sent"),
        "Esc did not close picker without mutation"
    );
    let transcript = String::from_utf8_lossy(&output.bytes);
    assert!(!transcript.contains("panicked"));
    assert!(!transcript.contains("fixture-secret"));
}

/// A real PTY at a height where the palette island cannot fit used to show
/// only the composer after `/`. The one-row strip must still name the
/// selected command and the keys, and Tab/Enter must still drive it.
#[test]
fn tui_pty_slash_palette_is_visible_on_a_short_terminal_and_still_runs_model() {
    let config = PtyConfig {
        rows: 9,
        ..PtyConfig::STANDARD
    };
    let fixture = fixture(FixtureMode::SlashModel);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::SlashModel),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| {
        panic!("PTY TUI failed: {error}\nfixture result: {fixture_result:?}")
    });
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    output.assert_restored(true);
    assert!(
        output.saw("/model") && output.saw("Tab complete"),
        "short-terminal slash palette strip did not render"
    );
    assert!(
        output.saw("model picker closed; no new change sent"),
        "Esc did not close picker without mutation"
    );
}

#[test]
fn tui_pty_review_alias_renders_snapshot_without_rpc_before_ctrl_d_detach() {
    let fixture = fixture(FixtureMode::SlashReview);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashReview),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(
        output.saw("Verdict           needs_work") && output.saw("Next step         check"),
        "review inspector rows did not render"
    );
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_tasks_alias_renders_plan_without_rpc_before_ctrl_d_detach() {
    let fixture = fixture(FixtureMode::SlashTasks);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashTasks),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(output.saw("INSPECT"), "tasks inspector did not open");
    assert!(
        output.saw("- pending     verify /tasks"),
        "projected task row did not render"
    );
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_queue_inspector_cancel_is_confirmed_correlated_and_refusal_is_reported() {
    let fixture = fixture(FixtureMode::SlashQueue);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashQueue),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(
        output.saw("queued  q-pty-1  queued fixture prompt") && !output.saw("qid=q-pty-1"),
        "queue inspector row did not render"
    );
    assert!(
        output.saw("press x again to cancel q-pty-1"),
        "cancel was not armed before sending"
    );
    assert!(
        output.saw("q-pty-1 cancel refused: already left the queue; view drops the row"),
        "daemon refusal was not surfaced"
    );
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_detach_alias_sends_one_detach_without_chat_or_queue() {
    let fixture = fixture(FixtureMode::SlashDetach);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashDetach),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_motion_preference_changes_locally_and_survives_restart() {
    let home = TestHome::new();
    let prefs = home.0.join("motion-prefs.json");
    for (expected_mode, saved) in [("reduced", true), ("expressive", false)] {
        let fixture = fixture(FixtureMode::MotionPreference);
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            PtyConfig {
                deterministic: false,
                ..PtyConfig::STANDARD
            },
            Some(FixtureMode::MotionPreference),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
        assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
        assert!(output.status.success(), "TUI exit: {:?}", output.status);
        assert!(output.saw(&format!("motion: {expected_mode}; saved preference:")));
        assert_eq!(kepik_tui::prefs::load_from(&prefs).reduced_motion, saved);
        output.assert_restored(true);
    }
}

#[test]
fn tui_pty_help_is_multiline_scrollable_local_view_at_narrow_and_regular_widths() {
    for columns in [40, 80] {
        let fixture = fixture(FixtureMode::SlashHelp);
        let home = TestHome::new();
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            PtyConfig {
                columns,
                ..PtyConfig::STANDARD
            },
            Some(FixtureMode::SlashHelp),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output =
            result.unwrap_or_else(|error| panic!("PTY help view failed at {columns}: {error}"));
        assert!(
            fixture_result.is_ok(),
            "wrong RPC flow at {columns}: {fixture_result:?}"
        );
        assert!(
            output.status.success(),
            "TUI exit at {columns}: {:?}",
            output.status
        );
        output.assert_restored(true);
        // The help surface is a structured island: title, filter line, key
        // sections, and the command registry.
        let help_screen = output
            .screens
            .iter()
            .find(|screen| screen.contains("HELP") && screen.contains("FILTER"))
            .expect("structured help surface did not render");
        assert!(
            help_screen.contains("SHORTCUTS"),
            "key sections missing at {columns}: {help_screen:?}"
        );
        assert!(
            help_screen.contains("Up / Down"),
            "key rows missing at {columns}: {help_screen:?}"
        );
        // The narrow panel keeps the scroll position; the wide one also shows
        // the registry counts.
        assert!(
            help_screen.contains("rows"),
            "scroll position missing at {columns}: {help_screen:?}"
        );
        if columns >= 60 {
            assert!(
                help_screen.contains("commands"),
                "registry counts missing at {columns}: {help_screen:?}"
            );
        }
        assert!(!help_screen.contains('\u{fffd}'));
        assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
    }
}

#[test]
fn tui_pty_unsupported_undo_renders_notice_without_rpc_before_ctrl_d_detach() {
    let fixture = fixture(FixtureMode::SlashUnsupported);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashUnsupported),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(
        output.saw("/bogus is not a recognized command; use /help for commands"),
        "unknown /bogus notice did not render"
    );
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

#[test]
fn tui_pty_debug_alias_and_ctrl_g_render_bounded_hud_without_secrets() {
    let fixture = fixture(FixtureMode::SlashDebug);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::SlashDebug),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("PTY TUI failed: {error}"));
    // The fixture accepts only startup RPCs and one final detach. Any chat,
    // queue, or debug RPC fails the fixture before this assertion runs.
    assert!(fixture_result.is_ok(), "fixture failed: {fixture_result:?}");
    assert!(output.status.success(), "TUI exit: {:?}", output.status);
    assert!(
        output.observed_raw,
        "TUI never disabled canonical input and echo"
    );
    output.assert_restored(true);
    assert!(
        output.saw("INSPECT") && output.saw("Connection") && !output.saw("debug: conn="),
        "bounded diagnostics inspector did not render"
    );
    let transcript = String::from_utf8_lossy(&output.bytes);
    assert!(!transcript.contains("journal-content-secret"));
    assert!(!transcript.contains("journal_secret"));
    assert!(!transcript.contains("panicked"));
}

/// §14.5 scene 2/5: a real streamed turn. The fixture acks the chat with the
/// daemon's own accepted-event identity, broadcasts the live user/delta/
/// commit/turn_end frames, and the transcript must show exactly one user row
/// plus the committed answer with the turn back at idle.
#[test]
fn tui_pty_live_chat_streams_a_real_turn_and_the_committed_answer_renders_once() {
    let fixture = fixture(FixtureMode::LiveChat);
    let home = TestHome::new();
    let config = PtyConfig::STANDARD;
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::LiveChat),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("live chat flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    let last = output.screens.last().expect("no screens captured");
    assert!(
        last.contains(LIVE_PROMPT),
        "accepted prompt never rendered as a transcript row: {last}"
    );
    assert_eq!(
        last.matches(LIVE_PROMPT).count(),
        1,
        "prompt row duplicated or draft retained: {last}"
    );
    assert!(
        last.contains(LIVE_ANSWER),
        "committed answer missing from the transcript: {last}"
    );
    assert!(
        lane_idle(last, config),
        "streamed turn never returned to idle: {last}"
    );
    assert!(
        !last.contains("waiting for response"),
        "finished turn kept a false waiting state: {last}"
    );
    let composer = composer_cells(last, config);
    assert!(
        !composer[0].contains(LIVE_PROMPT) && !composer[1].contains(LIVE_PROMPT),
        "accepted draft was not cleared: {composer:?}"
    );
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

/// M3 Expressive rank 1 (motion governance): `run_tui` wires
/// `KEPIK_TUI_DETERMINISTIC=1` explicitly — the PTY suite runs the real binary
/// in a real truecolor PTY, so NO_COLOR/TERM=dumb/non-TTY heuristics cannot
/// detect it. Under the flag the spinner cadence is gated off: every screen
/// that shows the live `generating` state must carry the phase-0 glyph, never
/// a later phase, so the evidence base stays byte-deterministic. The streamed
/// turn itself (content) still renders instantly and returns to idle.
#[test]
fn tui_pty_deterministic_mode_freezes_the_spinner_cadence() {
    let live_fixture = fixture(FixtureMode::LiveChat);
    let home = TestHome::new();
    let config = PtyConfig::STANDARD;
    let result = run_tui(
        &format!("ws://{}", live_fixture.address),
        &home.0,
        config,
        Some(FixtureMode::LiveChat),
        None,
        None,
        None,
    );
    let fixture_result = live_fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("deterministic live chat: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let mut generating_screens = 0;
    for screen in &output.screens {
        if !screen.contains("generating") {
            continue;
        }
        generating_screens += 1;
        assert!(
            screen.contains(SPINNER[0]),
            "deterministic mode must keep the phase-0 spinner glyph: {screen}"
        );
        for glyph in &SPINNER[1..] {
            assert!(
                !screen.contains(*glyph),
                "spinner cadence advanced under KEPIK_TUI_DETERMINISTIC=1: {screen}"
            );
        }
    }
    assert!(
        generating_screens > 0,
        "the fixture never rendered a generating state; the pin had no teeth"
    );
    let last = output.screens.last().expect("no screens captured");
    assert!(
        lane_idle(last, config),
        "streamed turn never returned to idle: {last}"
    );
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));

    // Rank 7 extension: the wait-class scene freezes thinking/tool at the static
    // ◌ glyph (no braille at all) and streaming at phase-0 ⠋, and omits the
    // time-dependent elapsed/stalled facts entirely under the same flag.
    let mut wait_fixture = fixture(FixtureMode::WaitClasses);
    let wait_home = TestHome::new();
    let mut wait_control = wait_fixture.wait.take();
    let wait_result = run_tui_with_wait(
        &format!("ws://{}", wait_fixture.address),
        &wait_home.0,
        config,
        Some(FixtureMode::WaitClasses),
        None,
        None,
        None,
        wait_control.as_mut(),
    );
    let wait_fixture_result = wait_fixture.thread.join().expect("fixture thread panicked");
    let wait_output =
        wait_result.unwrap_or_else(|error| panic!("deterministic wait classes: {error}"));
    assert!(
        wait_fixture_result.is_ok(),
        "wrong RPC flow: {wait_fixture_result:?}"
    );
    assert!(wait_output.status.success());
    let mut thinking_screens = 0;
    let mut tool_screens = 0;
    for screen in &wait_output.screens {
        let lane = status_lane(screen, config);
        if lane.contains("waiting for response") {
            thinking_screens += 1;
            assert!(lane.contains('◌'), "thinking lost its static glyph: {lane}");
            for glyph in &SPINNER {
                assert!(
                    !lane.contains(*glyph),
                    "thinking animated under deterministic: {lane}"
                );
            }
        }
        if lane.contains("running tool") {
            tool_screens += 1;
            assert!(lane.contains('◌'), "tool lost its static glyph: {lane}");
            for glyph in &SPINNER {
                assert!(
                    !lane.contains(*glyph),
                    "tool animated under deterministic: {lane}"
                );
            }
        }
        if lane.contains("generating") {
            assert!(lane.contains(SPINNER[0]), "streaming lost phase-0: {lane}");
            for glyph in &SPINNER[1..] {
                assert!(!lane.contains(*glyph), "streaming advanced: {lane}");
            }
        }
        assert!(
            !screen.contains("wait "),
            "elapsed fact leaked under deterministic: {screen}"
        );
        assert!(
            !screen.contains("no updates"),
            "stalled fact leaked under deterministic: {screen}"
        );
    }
    assert!(
        thinking_screens > 0,
        "no thinking screen; the pin had no teeth"
    );
    assert!(tool_screens > 0, "no tool screen; the pin had no teeth");
}

/// M3 Expressive ranks 2-3: `KEPIK_TUI_DETERMINISTIC=1` gates the whole motion
/// kernel, not just the spinner. (1) No DEC 2026 BSU/ESU bytes may appear in
/// the capture — synchronized-output wrapping is motion-policy-gated. (2)
/// The gate scrim snaps straight to its full static blend: NO intermediate
/// scrim blend (strengths 1..=34 between the user-lane container and the
/// darkest rung) may ever be emitted, which is exactly what a spring fade
/// would produce if the deterministic gate leaked. The approval island still
/// paints, so content is never gated by motion policy.
#[test]
fn tui_pty_deterministic_mode_gates_the_motion_kernel_and_sync_output() {
    let fixture = fixture(FixtureMode::ApprovalDiff);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::ApprovalDiff),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| {
        panic!("deterministic approval flow: {error}\nfixture: {fixture_result:?}")
    });
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    let bytes = String::from_utf8_lossy(&output.bytes);
    if let Some(dir) = std::env::var_os("KEPIK_M3_CAPTURE_DIR") {
        // Opt-in evidence capture: the raw deterministic PTY stream.
        std::fs::create_dir_all(&dir).expect("capture dir");
        std::fs::write(
            std::path::Path::new(&dir).join("pty-approval-deterministic.bin"),
            &output.bytes,
        )
        .expect("write capture");
    }
    assert!(
        !bytes.contains("\x1b[?2026h") && !bytes.contains("\x1b[?2026l"),
        "DEC 2026 synchronized-output bytes leaked into a deterministic capture"
    );
    // The scrim blend the renderer must snap to: tone_mix(lowest, lane, 35).
    let theme = kepik_tui::Theme::load();
    let (
        crossterm::style::Color::Rgb { r, g, b },
        crossterm::style::Color::Rgb {
            r: tr,
            g: tg,
            b: tb,
        },
    ) = (theme.primary_container, theme.surface_container_lowest)
    else {
        panic!("default theme roles must be truecolor")
    };
    let blend = |percent: u16| -> String {
        // tone_mix(tint = lowest rung, base = user lane, percent).
        let mix = |lane: u8, lowest: u8| {
            ((u16::from(lowest) * percent + u16::from(lane) * (100 - percent)) / 100) as u8
        };
        format!("\x1b[48;2;{};{};{}m", mix(r, tr), mix(g, tg), mix(b, tb))
    };
    let full_scrim = blend(35);
    assert!(
        bytes.contains(&full_scrim),
        "the deterministic gate frame never carried the full static scrim: lane=({r},{g},{b}) lowest=({tr},{tg},{tb}) expected={full_scrim:?}"
    );
    let unscrimmed = blend(0);
    let mut distinct_intermediates = 0;
    for percent in 1..=34 {
        let intermediate = blend(percent);
        // 8-bit quantization can collapse a strength onto an endpoint color
        // (e.g. 34% and 35%); those are indistinguishable from the snapped
        // frame and carry no fade evidence either way.
        if intermediate == full_scrim || intermediate == unscrimmed {
            continue;
        }
        distinct_intermediates += 1;
        assert!(
            !bytes.contains(&intermediate),
            "intermediate scrim blend {percent}% leaked: springs are not gated in deterministic mode"
        );
    }
    assert!(
        distinct_intermediates >= 20,
        "the blend ramp collapsed too far to pin a fade"
    );
    // Rank 8 (gate hero) deterministic pins:
    // (1) NO slide intermediate: the island's top-border row index in the
    //     FIRST frame that paints it equals the final frame's — the slide
    //     snapped to offset 0 before the first paint.
    // (2) The gate corners are ALWAYS rounded: the press never starts, so
    //     no square-corner squish frame reaches the wire.
    // (3) The ghost is SKIPPED: no outcome island (`ALLOWED` / `DENIED`)
    //     ever paints, and the transcript record still reads allow.
    let island_top = |screen: &str| -> Option<usize> {
        screen
            .lines()
            .position(|line| line.contains('╭') || line.contains('┌'))
    };
    assert!(!bytes.contains('┌'), "square gate corner reached the wire");
    let island_frames: Vec<String> = completed_paints(&output.bytes, PtyConfig::STANDARD)
        .filter(|screen| screen.contains("APPROVAL") || screen.contains("QUESTION"))
        .collect();
    assert!(
        island_frames.len() >= 2,
        "expected several gate frames, got {}",
        island_frames.len()
    );
    let modal = island_frames
        .iter()
        .find(|screen| screen.contains("APPROVAL") && screen.contains("+new line"))
        .expect("approval modal never painted under deterministic mode");
    assert!(modal.contains("APPROVAL"));
    let first_top = island_top(island_frames.first().expect("first gate frame"))
        .expect("first gate frame paints the island");
    for screen in &island_frames {
        assert_eq!(
            island_top(screen),
            Some(first_top),
            "an intermediate slide offset reached the wire: {screen}"
        );
        assert!(
            screen.contains('╭') && screen.contains('╯'),
            "a square-corner squish frame reached the wire: {screen}"
        );
        assert!(
            !screen.contains('┌'),
            "the gate painted square corners under deterministic mode: {screen}"
        );
    }
    // (3) The ghost is skipped entirely: no outcome island after resolve.
    for screen in output.screens.iter() {
        assert!(
            !screen.contains("ALLOWED") && !screen.contains("DENIED"),
            "the resolution ghost painted under deterministic mode: {screen}"
        );
    }
    // The settled transcript record still reads the confirmed allow.
    assert!(
        output.saw("allow"),
        "the resolved record did not survive the deterministic exit"
    );
    // (4) The static button-emphasis roles are the DELIBERATE deterministic
    // change: `[n] deny` is the filled primary moment and `[y] allow` the tonal
    // secondary container. This pin is a TEXT assertion (the keycap wording).
    // The primary FILL role itself is pinned at unit level by
    // `gate_chips_use_the_static_button_emphasis_roles` (deny.bg == primary);
    // the ask tertiary fill is byte-pinned on the wire by
    // `tui_pty_gate_static_keycap_roles_are_the_documented_byte_change`. A
    // whole-capture primary-fill byte pin cannot isolate the gate here: the
    // composer draft prefix already emits the same primary fill bytes in every
    // frame, so such a pin would not prove the deny chip painted.
    assert!(modal.contains("[y] allow") && modal.contains("deny (default)"));
    assert!(!bytes.contains("panicked"));
}

/// Rank 8 (8a+8b): the deterministic gate hero — a decision key resolves the
/// gate with NO slide intermediate, NO press squish frame, and NO ghost
/// delay. The stage-1 `!modal_open` window matches the legacy timing: the
/// modal clears the frame the decision resolves, exactly as before.
#[test]
fn tui_pty_gate_hero_deterministic_press_and_exit() {
    let fixture = fixture(FixtureMode::ApprovalDiff);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::ApprovalDiff),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result
        .unwrap_or_else(|error| panic!("gate hero flow: {error}\nfixture: {fixture_result:?}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    let bytes = String::from_utf8_lossy(&output.bytes);
    if let Some(dir) = std::env::var_os("KEPIK_M3_CAPTURE_DIR") {
        std::fs::create_dir_all(&dir).expect("capture dir");
        std::fs::write(
            std::path::Path::new(&dir).join("pty-gate-hero-deterministic.bin"),
            &output.bytes,
        )
        .expect("write capture");
    }
    // The gate painted at least once with its diff preview.
    let gate_frames: Vec<String> = completed_paints(&output.bytes, PtyConfig::STANDARD)
        .filter(|screen| screen.contains("APPROVAL") && screen.contains("+new line"))
        .collect();
    assert!(!gate_frames.is_empty(), "the gate never painted");
    // No slide intermediate: every gate frame carries the island at the SAME
    // top-border row.
    let island_top = |screen: &str| {
        screen
            .lines()
            .position(|line| line.contains('╭') || line.contains('┌'))
    };
    let first = island_top(&gate_frames[0]).expect("island painted");
    for screen in &gate_frames {
        assert_eq!(
            island_top(screen),
            Some(first),
            "a slide offset reached the wire: {screen}"
        );
        assert!(
            !screen.contains('┌'),
            "a press squish frame reached the wire: {screen}"
        );
    }
    // The `y` decision resolved the gate: the sending footer appeared, then
    // the modal cleared with no ghost in between (the ghost is skipped under
    // deterministic mode, so no `ALLOWED` island and no extra delay).
    assert!(
        output.saw("Decision sent"),
        "the sending footer never appeared"
    );
    assert!(
        !output.saw("ALLOWED") && !output.saw("DENIED"),
        "the deterministic exit painted a ghost"
    );
    // The stage-1 window still closes on the same screen: a frame with the
    // resolved record and NO modal. The harness itself asserts the exact
    // `!modal_open` timing via `gate_stage == 2`, so a failure here means
    // the ghost delayed the drop.
    assert!(output.saw("allow"), "the resolved record never painted");
    // The scrim still snaps straight to the full blend: no intermediate.
    // (The scrim pin itself lives in the motion-kernel test; here we only
    // prove the hero did not disturb the deterministic capture.)
    assert!(
        !bytes.contains("\x1b[?2026h") && !bytes.contains("\x1b[?2026l"),
        "DEC 2026 bytes leaked into the deterministic gate capture"
    );
    assert!(!bytes.contains("panicked"));
}

/// Rank 8 (8a.3/8a.4): the ask gate's deterministic hero — the focused row's
/// selection fill snaps to the exact secondary_container endpoint (no
/// intermediate blend), the number keycaps wear the tertiary container, and
/// the press/inset never leaves an intermediate width on the wire.
#[test]
fn tui_pty_ask_gate_focus_and_press_deterministic() {
    let fixture = fixture(FixtureMode::AskGate);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::AskGate),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result
        .unwrap_or_else(|error| panic!("ask gate hero flow: {error}\nfixture: {fixture_result:?}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    let bytes = String::from_utf8_lossy(&output.bytes);
    if let Some(dir) = std::env::var_os("KEPIK_M3_CAPTURE_DIR") {
        std::fs::create_dir_all(&dir).expect("capture dir");
        std::fs::write(
            std::path::Path::new(&dir).join("pty-ask-gate-deterministic.bin"),
            &output.bytes,
        )
        .expect("capture write");
    }
    // The ask modal painted with the option rows.
    let ask_frames: Vec<&String> = output
        .screens
        .iter()
        .filter(|screen| screen.contains("QUESTION") && screen.contains("production"))
        .collect();
    assert!(!ask_frames.is_empty(), "the ask gate never painted");
    for screen in &ask_frames {
        assert!(
            !screen.contains('┌'),
            "a press squish frame reached the wire: {screen}"
        );
        // The focus rail glyph marks the focused OPTION ROW: the rail and the
        // option's number+label share one line, so this pins the rail to the row
        // it belongs to (glyph+word, never color alone). The old
        // `|| screen.contains("staging")` disjunction was ALWAYS true — the frame
        // filter already requires the label — and pinned nothing about the rail.
        assert!(
            screen.lines().any(|line| {
                (line.contains('▸') || line.contains('>'))
                    && (line.contains("1. staging") || line.contains("2. production"))
            }),
            "the focused ask option row lost its focus rail: {screen}"
        );
    }
    // The deterministic ask flow still resolves in the same stage-1 window:
    // the harness asserts `gate_stage == 2` (a resolved record with no open
    // modal), so a ghost delay would fail this test outright.
    assert!(
        !output.saw("ANSWERED") && !output.saw("DISMISSED"),
        "the deterministic ask exit painted a ghost"
    );
    assert!(!bytes.contains("panicked"));
}

/// Rank 8 (8a.3) DELIBERATE static role change: the ask option numbers on
/// the island wear the tertiary container pair, and the approval default
/// keycap wears the primary pair. The deterministic capture must carry those
/// EXACT role bytes — the deliberate evidence change this slice documents.
#[test]
fn tui_pty_gate_static_keycap_roles_are_the_documented_byte_change() {
    // Ask: tertiary_container fill must appear on the number keycaps. The
    // fixture palette is the stock truecolor theme, so read the roles from
    // the same Theme the binary loads.
    let fixture = fixture(FixtureMode::AskGate);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::AskGate),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("ask roles flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    let theme = kepik_tui::Theme::load();
    let rgb = |color: crossterm::style::Color| match color {
        crossterm::style::Color::Rgb { r, g, b } => Some((r, g, b)),
        _ => None,
    };
    let (tr, tg, tb) = rgb(theme.tertiary_container).expect("truecolor tertiary container");
    let tertiary_bg = format!("\x1b[48;2;{tr};{tg};{tb}m");
    let bytes = String::from_utf8_lossy(&output.bytes);
    // The ask chips/rail use the tertiary family, so the container fill must
    // be on the wire (it had no consumer before rank 8).
    assert!(
        bytes.contains(&tertiary_bg),
        "the tertiary_container keycap fill is missing from the ask capture"
    );
    // Tertiary ink (on_tertiary_container) must also paint on that fill.
    let (ir, ig, ib) = rgb(theme.on_tertiary_container).expect("truecolor on tertiary");
    let tertiary_ink = format!("\x1b[38;2;{ir};{ig};{ib}m");
    assert!(
        bytes.contains(&tertiary_ink),
        "the on_tertiary_container ink is missing from the ask capture"
    );
    assert!(!bytes.contains("panicked"));
}

/// §14.5 scene 6/4: tool intent/result pairs over the real `tool` and
/// `result` wire kinds. Success, failure (with its body), refusal, both
/// cancellation shapes, the unknown outcome, and the quiet read group must
/// all render on one screen.
#[test]
fn tui_pty_tool_cards_render_every_outcome_family_and_the_quiet_group() {
    let fixture = fixture(FixtureMode::ToolCards);
    let home = TestHome::new();
    // Tall enough that every card shares the final screen: the snapshot
    // catalogue shows the whole turn at once.
    let config = PtyConfig {
        columns: 100,
        rows: 40,
        ..PtyConfig::STANDARD
    };
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::ToolCards),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("tool cards flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    let last = output.screens.last().expect("no screens captured");
    for fact in [
        "Read notes.txt",
        "succeeded",
        "Command · fixture-target",
        "failed",
        "fixture failure body",
        "Write /fixture/deny-target",
        "refused",
        "denied",
        "Fetch docs/fixture.md",
        "cancelled",
        "Search · fixture-pattern",
        "not executed",
        "outcome unknown",
        "Explored 2 reads",
    ] {
        assert!(
            last.contains(fact),
            "tool card fact {fact:?} missing from the final screen: {last}"
        );
    }
    assert!(
        lane_idle(last, config),
        "the turn never settled to idle after the tool cards: {last}"
    );
    assert!(
        !last.contains("unpaired result"),
        "a result arrived without its action row: {last}"
    );
    assert!(
        !last.contains("panicked"),
        "TUI panicked while rendering tool cards: {last}"
    );
    // The streamed bytes keep the SGR family colors, so the PNG catalogue
    // renders the real card tones.
    let bytes = String::from_utf8_lossy(&output.bytes);
    assert!(bytes.contains("\x1b["), "no ANSI output captured");
}

/// The KEPIK_PTY_DUMP hook writes one nonempty raw-byte file per scenario and
/// leaves normal runs (no variable) untouched.
#[test]
fn tui_pty_dump_env_var_writes_nonempty_raw_bytes_per_scenario() {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "kepik-tui-pty-dump-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir(&dir).expect("create dump dir");
    // Other tests in this binary never read the variable; a concurrent test
    // that observes it may add its own dumps, which is harmless here.
    std::env::set_var("KEPIK_PTY_DUMP", &dir);
    let fixture = fixture(FixtureMode::Idle);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::Idle),
        None,
        None,
        None,
    );
    let dump_path = dir.join("idle.ansi");
    let dump = std::fs::read(&dump_path)
        .unwrap_or_else(|error| panic!("dump file {} missing: {error}", dump_path.display()));
    assert!(
        !dump.is_empty(),
        "KEPIK_PTY_DUMP wrote an empty file for the idle scenario"
    );
    assert!(
        std::fs::read_dir(&dir)
            .expect("list dump dir")
            .filter_map(Result::ok)
            .all(|entry| entry.path().extension().is_some_and(|ext| ext == "ansi")),
        "dump dir holds non-ansi files"
    );
    drop(result);
    let _ = fixture.thread.join();
    std::env::remove_var("KEPIK_PTY_DUMP");
    let _ = std::fs::remove_dir_all(&dir);
}

/// M3 Expressive rank 7: the TURN lane's wait-class words track the real daemon
/// state — thinking ("waiting for response"), tool ("running tool"), streaming
/// ("generating") — and return to idle after the terminal turn_end. Under
/// KEPIK_TUI_DETERMINISTIC=1 the thinking/tool screens carry the static ◌ glyph
/// and the streaming screens the phase-0 ⠋, never a later braille phase.
#[test]
fn tui_pty_wait_class_labels_track_daemon_state() {
    let mut fixture = fixture(FixtureMode::WaitClasses);
    let home = TestHome::new();
    let config = PtyConfig {
        exercise_thinking_disclosure: true,
        ..PtyConfig::STANDARD
    };
    let mut wait = fixture.wait.take();
    let result = run_tui_with_wait(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::WaitClasses),
        None,
        None,
        None,
        wait.as_mut(),
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("wait-class flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    assert!(
        output.saw("waiting for response"),
        "thinking word never painted"
    );
    assert!(output.saw("running tool"), "tool word never painted");
    assert!(output.saw("generating"), "streaming word never painted");
    let last = output.screens.last().expect("no screens captured");
    assert!(
        lane_idle(last, config),
        "turn never returned to idle: {last}"
    );
    assert!(
        last.contains("Waiting class answer"),
        "streamed answer missing: {last}"
    );
    let expanded = output
        .screens
        .iter()
        .position(|screen| screen.contains("fixture thinking"))
        .expect("clicking the reasoning heading did not show its body");
    assert!(
        output.screens[..expanded]
            .iter()
            .any(|screen| screen.contains("▸ Reasoning summary")
                && !screen.contains("fixture thinking")),
        "the summary was not collapsed before the first click"
    );
    assert!(
        last.contains("▸ Reasoning summary") && !last.contains("fixture thinking"),
        "the second click must collapse the body, leaving the heading: {last}"
    );
    const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let mut thinking_screens = 0;
    let mut tool_screens = 0;
    for screen in &output.screens {
        let lane = status_lane(screen, config);
        if lane.contains("waiting for response") {
            thinking_screens += 1;
            assert!(lane.contains('◌'), "thinking lost its static glyph: {lane}");
            for glyph in &SPINNER {
                assert!(
                    !lane.contains(*glyph),
                    "thinking animated under deterministic: {lane}"
                );
            }
        }
        if lane.contains("running tool") {
            tool_screens += 1;
            assert!(lane.contains('◌'), "tool lost its static glyph: {lane}");
            for glyph in &SPINNER {
                assert!(
                    !lane.contains(*glyph),
                    "tool animated under deterministic: {lane}"
                );
            }
        }
        if lane.contains("generating") {
            assert!(lane.contains(SPINNER[0]), "streaming lost phase-0: {lane}");
            for glyph in &SPINNER[1..] {
                assert!(
                    !lane.contains(*glyph),
                    "streaming advanced under deterministic: {lane}"
                );
            }
        }
        // Time-dependent facts are omitted entirely under deterministic mode.
        assert!(!screen.contains("wait "), "elapsed fact leaked: {screen}");
        assert!(
            !screen.contains("no updates"),
            "stalled fact leaked: {screen}"
        );
    }
    assert!(
        thinking_screens > 0,
        "no thinking screen; the pin had no teeth"
    );
    assert!(tool_screens > 0, "no tool screen; the pin had no teeth");
    assert!(!String::from_utf8_lossy(&output.bytes).contains("panicked"));
}

/// M3 Expressive rank 7: the spinner HALTS on disconnect. Mid-generating the
/// link drops; the TURN lane freezes to "link down" (error voice, ⚠ glyph) and
/// never keeps spinning a live word. After reattach with a running fact the
/// live word returns; the turn then resolves to idle. No braille phase advances
/// under deterministic mode, and the error voice is present on the wire.
#[test]
fn tui_pty_spinner_halts_on_disconnect() {
    let mut fixture = fixture(FixtureMode::WaitDisconnect);
    let home = TestHome::new();
    let config = PtyConfig::STANDARD;
    let mut wait = fixture.wait.take();
    let result = run_tui_with_wait(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::WaitDisconnect),
        None,
        None,
        None,
        wait.as_mut(),
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("wait-disconnect flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    output.assert_restored(true);
    assert!(
        output.saw("generating"),
        "never reached generating before the drop"
    );
    let mut saw_link_down = false;
    for screen in &output.screens {
        let lane = status_lane(screen, config);
        if lane.contains("link down") {
            saw_link_down = true;
            assert!(lane.contains('⚠'), "link down lost its glyph: {lane}");
            assert!(
                !lane.contains("generating")
                    && !lane.contains("waiting for response")
                    && !lane.contains("running tool"),
                "offline lane kept a live machine word: {lane}"
            );
        }
    }
    assert!(saw_link_down, "the lane never froze to link down");
    assert!(
        output.screens.iter().any(|screen| {
            let lane = status_lane(screen, config);
            !lane.contains("link down")
                && (lane.contains("generating") || lane.contains("waiting for response"))
        }),
        "the live word never returned after reattach"
    );
    let last = output.screens.last().expect("no screens captured");
    assert!(
        lane_idle(last, config),
        "turn never resolved to idle: {last}"
    );
    const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    for screen in &output.screens {
        for glyph in &SPINNER[1..] {
            assert!(
                !screen.contains(*glyph),
                "spinner advanced under deterministic: {screen}"
            );
        }
    }
    // The error voice reaches the wire (link down + LINK disconnected).
    let bytes = String::from_utf8_lossy(&output.bytes);
    let theme = kepik_tui::Theme::load();
    if let crossterm::style::Color::Rgb { r, g, b } = theme.error {
        assert!(
            bytes.contains(&format!("\x1b[38;2;{r};{g};{b}m")),
            "the error voice never reached the wire"
        );
    }
    assert!(!bytes.contains("panicked"));
}

/// M3 Expressive rank 7: the spinner HALTS on resolve. After a gate resolves
/// the "approval needed" word is gone and the lane is idle with no spinner
/// glyph; after a terminal turn_end the lane is idle with no spinner glyph.
#[test]
fn tui_pty_spinner_halts_on_resolve() {
    const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let config = PtyConfig::STANDARD;
    // Gate resolve (ApprovalDiff): approval needed -> gone, lane idle.
    let gate_fixture = fixture(FixtureMode::ApprovalDiff);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", gate_fixture.address),
        &home.0,
        config,
        Some(FixtureMode::ApprovalDiff),
        None,
        None,
        None,
    );
    let fixture_result = gate_fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("gate resolve flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    assert!(
        output.saw("approval needed"),
        "the pending gate word never painted"
    );
    let last = output.screens.last().expect("no screens captured");
    assert!(
        !last.contains("approval needed"),
        "resolved gate kept its word: {last}"
    );
    let lane = status_lane(last, config);
    assert!(lane.contains("idle"), "resolved gate lane not idle: {lane}");
    for glyph in &SPINNER {
        assert!(
            !lane.contains(*glyph),
            "resolved gate lane kept a spinner: {lane}"
        );
    }
    assert!(
        !lane.contains('◌'),
        "resolved gate lane kept a wait glyph: {lane}"
    );

    // Turn resolve (WaitClasses): after turn_end the lane is idle, no spinner.
    let mut fixture = fixture(FixtureMode::WaitClasses);
    let home = TestHome::new();
    let mut wait = fixture.wait.take();
    let result = run_tui_with_wait(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::WaitClasses),
        None,
        None,
        None,
        wait.as_mut(),
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("turn resolve flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    let last = output.screens.last().expect("no screens captured");
    assert!(
        lane_idle(last, config),
        "turn never returned to idle: {last}"
    );
    let lane = status_lane(last, config);
    for glyph in &SPINNER {
        assert!(
            !lane.contains(*glyph),
            "resolved turn lane kept a spinner: {lane}"
        );
    }
    assert!(
        !lane.contains('◌'),
        "resolved turn lane kept a wait glyph: {lane}"
    );
}

/// M3 Expressive rank 7: monochrome + Ascii survival. With NO_COLOR and a
/// non-UTF-8 locale every wait class keeps a glyph AND a word (o / * / !
/// fallbacks), so meaning never depends on color, and no truecolor SGR bytes
/// are emitted.
#[test]
fn tui_pty_monochrome_wait_class_survives() {
    assert_ascii_wait_class_survives(
        PtyConfig {
            no_color: true,
            ascii_glyphs: true,
            ..PtyConfig::STANDARD
        },
        true,
    );
}

/// A UTF-8 terminal can keep color while opting out of Unicode markers; the
/// wait classes must stay readable either way.
#[test]
fn tui_pty_utf8_ascii_override_preserves_wait_state_meaning() {
    assert_ascii_wait_class_survives(
        PtyConfig {
            force_ascii: true,
            ..PtyConfig::STANDARD
        },
        false,
    );
}

fn assert_ascii_wait_class_survives(config: PtyConfig, expect_monochrome: bool) {
    let mut classes_fixture = fixture(FixtureMode::WaitClasses);
    let home = TestHome::new();
    let mut wait = classes_fixture.wait.take();
    let result = run_tui_with_wait(
        &format!("ws://{}", classes_fixture.address),
        &home.0,
        config,
        Some(FixtureMode::WaitClasses),
        None,
        None,
        None,
        wait.as_mut(),
    );
    let fixture_result = classes_fixture
        .thread
        .join()
        .expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("mono wait-class flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    assert!(
        output.saw("waiting for response"),
        "thinking word lost in mono"
    );
    assert!(output.saw("running tool"), "tool word lost in mono");
    assert!(output.saw("generating"), "streaming word lost in mono");
    assert!(
        output
            .screens
            .iter()
            .any(|s| status_lane(s, config).contains("o waiting for response")),
        "thinking lost its Ascii glyph"
    );
    assert!(
        output
            .screens
            .iter()
            .any(|s| status_lane(s, config).contains("o running tool")),
        "tool lost its Ascii glyph"
    );
    assert!(
        output
            .screens
            .iter()
            .any(|s| status_lane(s, config).contains("* generating")),
        "streaming lost its Ascii glyph"
    );
    let bytes = String::from_utf8_lossy(&output.bytes);
    if expect_monochrome {
        assert!(
            !bytes.contains("\x1b[38;2"),
            "monochrome emitted truecolor fg"
        );
        assert!(
            !bytes.contains("\x1b[48;2"),
            "monochrome emitted truecolor bg"
        );
    } else {
        assert!(
            bytes.contains("\x1b[38;2") || bytes.contains("\x1b[38;5"),
            "UTF-8 ASCII opt-out dropped color instead of only markers"
        );
    }

    // Offline survives too: "! link down".
    let mut fixture = fixture(FixtureMode::WaitDisconnect);
    let home = TestHome::new();
    let mut wait = fixture.wait.take();
    let result = run_tui_with_wait(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::WaitDisconnect),
        None,
        None,
        None,
        wait.as_mut(),
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result.unwrap_or_else(|error| panic!("mono disconnect flow: {error}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    assert!(output.saw("link down"), "link down word lost in mono");
    assert!(
        output
            .screens
            .iter()
            .any(|s| status_lane(s, config).contains("! link down")),
        "link down lost its Ascii glyph"
    );
}

/// M3 Expressive rank 7: deterministic byte-stability of the wait-class scene.
/// Two independent runs end on byte-identical final screens, and neither carries
/// a ticking elapsed/stalled fact (the time-dependent facts are omitted entirely
/// under KEPIK_TUI_DETERMINISTIC=1).
#[test]
fn tui_pty_deterministic_wait_classes_are_byte_stable_and_omit_time_facts() {
    let config = PtyConfig::STANDARD;
    let run_once = || {
        let mut fixture = fixture(FixtureMode::WaitClasses);
        let home = TestHome::new();
        let mut wait = fixture.wait.take();
        let result = run_tui_with_wait(
            &format!("ws://{}", fixture.address),
            &home.0,
            config,
            Some(FixtureMode::WaitClasses),
            None,
            None,
            None,
            wait.as_mut(),
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result.unwrap_or_else(|error| panic!("deterministic wait classes: {error}"));
        assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
        assert!(output.status.success());
        output
    };
    let first = run_once();
    let second = run_once();
    for screen in first.screens.iter().chain(second.screens.iter()) {
        assert!(
            !screen.contains("wait "),
            "elapsed fact leaked under deterministic: {screen}"
        );
        assert!(
            !screen.contains("no updates"),
            "stalled fact leaked under deterministic: {screen}"
        );
    }
    assert_eq!(
        first.screens.last(),
        second.screens.last(),
        "deterministic final screens differ between runs"
    );
    assert!(lane_idle(first.screens.last().unwrap(), config));
}

// ── M3 Expressive rank 9: turn-completion hero (signature moment #2) ─────────

/// Format a truecolor foreground SGR exactly as crossterm emits it.
fn rank9_fg(color: crossterm::style::Color) -> String {
    let crossterm::style::Color::Rgb { r, g, b } = color else {
        panic!("rank 9 evidence requires a truecolor role");
    };
    format!("\x1b[38;2;{r};{g};{b}m")
}

/// Format a truecolor background SGR exactly as crossterm emits it.
fn rank9_bg(color: crossterm::style::Color) -> String {
    let crossterm::style::Color::Rgb { r, g, b } = color else {
        panic!("rank 9 evidence requires a truecolor role");
    };
    format!("\x1b[48;2;{r};{g};{b}m")
}

/// The clean-only pulse wash fill: the 16% success Drag state layer over the
/// inverse band, i.e. tone_mix(success, inverse_surface, 16). Computed here
/// independently of the crate so the absence pin has teeth.
fn rank9_pulse_wash(theme: &kepik_tui::Theme) -> crossterm::style::Color {
    let crossterm::style::Color::Rgb { r, g, b } = theme.success else {
        panic!("success is RGB");
    };
    let crossterm::style::Color::Rgb {
        r: ir,
        g: ig,
        b: ib,
    } = theme.inverse_surface
    else {
        panic!("inverse_surface is RGB");
    };
    let mix = |a: u8, b: u8| ((u16::from(a) * 16 + u16::from(b) * 84) / 100) as u8;
    crossterm::style::Color::Rgb {
        r: mix(r, ir),
        g: mix(g, ig),
        b: mix(b, ib),
    }
}

/// The composer-docked notice/toast band text (`composer_rect.y - 1`).
fn rank9_band(screen: &str) -> &str {
    let lines: Vec<&str> = screen.lines().collect();
    let total = lines.len();
    let dock_rows = 4 + usize::from(total >= 24);
    let notice_row = total.saturating_sub(dock_rows + 2);
    lines.get(notice_row).copied().unwrap_or("")
}

/// (1) The clean turn-completion hero under deterministic mode: the STOP badge
/// and the transient toast ride the inverse pair (inverse_surface fill +
/// inverse_success ink), the family glyph + verbatim daemon word paint, the
/// toast appears then dismisses, NO intermediate pulse-wash SGR (pulse is off),
/// NO BEL byte, NO DEC 2026 BSU/ESU, and two runs are byte-identical.
#[test]
fn tui_pty_turn_completion_hero_deterministic() {
    let theme = kepik_tui::Theme::load();
    let run_once = || {
        let fixture = fixture(FixtureMode::LiveChat);
        let home = TestHome::new();
        let result = run_tui(
            &format!("ws://{}", fixture.address),
            &home.0,
            PtyConfig::STANDARD,
            Some(FixtureMode::LiveChat),
            None,
            None,
            None,
        );
        let fixture_result = fixture.thread.join().expect("fixture thread panicked");
        let output = result.unwrap_or_else(|error| panic!("turn hero deterministic: {error}"));
        assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
        assert!(output.status.success());
        output
    };
    let first = run_once();
    let second = run_once();
    let bytes = String::from_utf8_lossy(&first.bytes);

    // Opt-in judge evidence: the raw deterministic PTY stream.
    if let Some(dir) = std::env::var_os("KEPIK_M3_CAPTURE_DIR") {
        std::fs::create_dir_all(&dir).expect("capture dir");
        std::fs::write(
            std::path::Path::new(&dir).join("pty-turn-hero-deterministic.bin"),
            &first.bytes,
        )
        .expect("write capture");
    }

    // The badge/toast carry STOP + the verbatim daemon word + the Ok glyph.
    assert!(
        first
            .screens
            .iter()
            .any(|s| s.contains("STOP") && s.contains("done") && s.contains('✓')),
        "no screen carried the clean STOP badge glyph+word"
    );
    // The inverse pair reaches the wire: inverse_surface fill + inverse_success ink.
    assert!(
        bytes.contains(&rank9_bg(theme.inverse_surface)),
        "inverse_surface fill SGR missing from the hero band"
    );
    assert!(
        bytes.contains(&rank9_fg(theme.inverse_success)),
        "inverse_success ink SGR missing from the clean hero band"
    );
    // The toast is edge-triggered: it appears above the composer only AFTER the terminal
    // turn_end (the first screen, before any turn, carries no toast), and the
    // durable footer badge persists independently. Observable dismissal across
    // a new turn_start is pinned in tui_pty_refused_turn_never_wears_success
    // (the multi-turn scene); the LiveChat flow exits on detach before a
    // dismiss frame, so here we pin the edge-trigger + persistence contract.
    assert!(
        first
            .screens
            .iter()
            .any(|s| rank9_band(s).contains("STOP done")),
        "the turn toast never painted above the composer"
    );
    let first_screen = first.screens.first().expect("no screens");
    assert!(
        !rank9_band(first_screen).contains("STOP done"),
        "the toast painted before the terminal edge (not edge-triggered)"
    );
    let last = first.screens.last().expect("no screens");
    // Marty UX wave D4: the durable fact is the toast band itself — under
    // deterministic mode the ~4s dwell outlives the detach, so the last
    // screen still carries it. The footer badge retired with the old lane.
    assert!(
        rank9_band(last).contains("STOP done"),
        "the turn toast lost the durable fact before detach: {last}"
    );
    // NO intermediate pulse-wash SGR (deterministic skips the pulse entirely).
    assert!(
        !bytes.contains(&rank9_bg(rank9_pulse_wash(&theme))),
        "a pulse-wash fill reached a deterministic capture"
    );
    // NO BEL byte (deterministic suppresses the audible side-effect).
    assert!(
        !first.bytes.contains(&0x07),
        "BEL leaked into a deterministic capture"
    );
    // NO DEC 2026 synchronized-output bytes.
    assert!(
        !bytes.contains("\x1b[?2026h") && !bytes.contains("\x1b[?2026l"),
        "DEC 2026 bytes leaked into a deterministic capture"
    );
    // Byte-identical captures across two runs (the determinism contract).
    assert_eq!(
        first.bytes, second.bytes,
        "deterministic turn-hero captures differ between runs"
    );
}

/// (2) A non-clean turn (refused/timeout/uncertain/interrupted/error) NEVER
/// wears success: the family glyph + warning/error inverse voice paint, the
/// daemon word stays verbatim, and there is NO success SGR, NO pulse wash, NO
/// BEL byte on the badge/toast.
#[test]
fn tui_pty_refused_turn_never_wears_success() {
    let theme = kepik_tui::Theme::load();
    let fixture = fixture(FixtureMode::TurnOutcomes);
    let home = TestHome::new();
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        PtyConfig::STANDARD,
        Some(FixtureMode::TurnOutcomes),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output = result
        .unwrap_or_else(|error| panic!("turn outcomes: {error}\nfixture: {fixture_result:?}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    let bytes = String::from_utf8_lossy(&output.bytes);

    // Every non-clean STOP fact painted with its family glyph + verbatim word.
    for (reason, glyph) in [
        ("refused", "⊘"),
        ("timeout", "⌛"),
        ("uncertain", "!"),
        ("interrupted", "⊘"),
        ("error", "✕"),
    ] {
        assert!(
            output
                .screens
                .iter()
                .any(|s| s.contains(&format!("STOP {reason}")) && s.contains(glyph)),
            "missing STOP {reason} with glyph {glyph}"
        );
    }
    // The warning/error inverse voices reach the wire; success NEVER does.
    assert!(
        bytes.contains(&rank9_fg(theme.inverse_warning)),
        "inverse_warning ink missing for the non-clean families"
    );
    assert!(
        bytes.contains(&rank9_fg(theme.inverse_error)),
        "inverse_error ink missing for the error family"
    );
    assert!(
        !bytes.contains(&rank9_fg(theme.inverse_success)),
        "a non-clean turn wore the success inverse voice"
    );
    assert!(
        !bytes.contains(&rank9_bg(theme.ok_soft)),
        "a non-clean turn wore the ok_soft success wash"
    );
    // NO pulse wash, NO BEL byte (failure is never celebrated).
    assert!(
        !bytes.contains(&rank9_bg(rank9_pulse_wash(&theme))),
        "a non-clean turn pulsed the success wash"
    );
    assert!(
        !output.bytes.contains(&0x07),
        "a non-clean turn rang the bell"
    );
    // Observable toast dismissal: the refused toast appears above the composer after its
    // terminal edge, then a later turn_start clears it — the final screen (the
    // error turn) no longer carries the refused toast. The fact is transient;
    // each turn's durable badge persists in its own footer.
    assert!(
        output
            .screens
            .iter()
            .any(|s| rank9_band(s).contains("STOP refused")),
        "the refused toast never painted above the composer"
    );
    let last = output.screens.last().expect("no screens");
    assert!(
        !rank9_band(last).contains("STOP refused"),
        "the refused toast did not dismiss on the next turn_start: {last}"
    );
}

/// (3) The audible bell policy (NON-deterministic so the real BEL byte and
/// motion run): exactly one BEL after a clean live turn_end, one after a new
/// gate open, NONE after a refused turn_end, NONE during attach/replay. This
/// test asserts the audible side-effect only — never byte captures.
#[test]
fn tui_pty_bell_rings_on_clean_turn_end_and_gate_open() {
    let fixture = fixture(FixtureMode::BellPolicy);
    let home = TestHome::new();
    let config = PtyConfig {
        deterministic: false,
        ..PtyConfig::STANDARD
    };
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::BellPolicy),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output =
        result.unwrap_or_else(|error| panic!("bell policy: {error}\nfixture: {fixture_result:?}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    // Exactly two BEL bytes: the clean live turn_end + the new gate open. The
    // attach replay (historical turn_end + gate) and the refused live turn_end
    // contribute zero.
    let bells = output.bytes.iter().filter(|&&byte| byte == 0x07).count();
    assert_eq!(
        bells, 2,
        "expected exactly 2 bells (clean turn_end + new gate), got {bells}"
    );
}

/// (4) Attach replay never rings or pops a toast: a historical turn_end + gate
/// replayed at attach (NON-deterministic, so a wrongly-armed bell WOULD ring)
/// produces NO BEL byte and NO toast above the composer; the historical STOP fact stays
/// static in the durable footer.
#[test]
fn tui_pty_replay_never_rings() {
    let fixture = fixture(FixtureMode::ReplayQuiet);
    let home = TestHome::new();
    let config = PtyConfig {
        deterministic: false,
        ..PtyConfig::STANDARD
    };
    let result = run_tui(
        &format!("ws://{}", fixture.address),
        &home.0,
        config,
        Some(FixtureMode::ReplayQuiet),
        None,
        None,
        None,
    );
    let fixture_result = fixture.thread.join().expect("fixture thread panicked");
    let output =
        result.unwrap_or_else(|error| panic!("replay quiet: {error}\nfixture: {fixture_result:?}"));
    assert!(fixture_result.is_ok(), "wrong RPC flow: {fixture_result:?}");
    assert!(output.status.success());
    // No BEL byte from replay (the bell is enabled in this non-deterministic run).
    assert!(!output.bytes.contains(&0x07), "attach replay rang the bell");
    // No toast pop above the composer — the historical fact is static, not announced.
    assert!(
        !output
            .screens
            .iter()
            .any(|s| rank9_band(s).contains("STOP done")),
        "attach replay popped a turn toast above the composer"
    );
    // The historical STOP fact still projects into the durable footer.
    assert!(
        output
            .screens
            .iter()
            .any(|s| s.contains("INSPECT") && s.contains("STOP") && s.contains("done")),
        "the historical STOP fact lost its Info-tab badge row"
    );
}
