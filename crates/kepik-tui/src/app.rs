//! Terminal client application wiring: capability discovery, session
//! selection, the daemon event loop and terminal lifecycle.

use crate::capability::CapabilityProfile;
use crate::commands::*;
use crate::composer::{ComposerGeometry, DraftDirection, DraftVerticalMove};
use crate::daemon_client::{DaemonClient, ReconnectAttempt};
use crate::history::load_python_history;
use crate::input::*;
use crate::notices::*;
use crate::scroll::{self, Scroll};
use crate::scrollbar::scrollbar_hit_test;
use crate::sessions::*;
use crate::theme_reload::*;
use crate::{
    ComposerDraft, ComposerEditHistory, PromptHistory, TerminalRenderer, TerminalSessionGuard,
    Theme,
};
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind},
    terminal,
};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{self, IsTerminal},
    time::Duration,
};

/// How a settled report panel reaches the browser. The real binary spawns the
/// platform opener; unit tests use a no-op so no test ever launches one.
#[cfg(not(test))]
const OPEN_REPORT_URL: fn(&str) -> io::Result<()> = crate::report::open_issue_url;
#[cfg(test)]
const OPEN_REPORT_URL: fn(&str) -> io::Result<()> = |_| Ok(());

/// M3 Expressive rank 9 (signature moment #2): presentation-only state for the
/// transient turn-completion toast. It lives ONLY in the app loop — never in
/// ViewState/the projection reducer, never on the wire. The durable footer
/// STOP badge (chrome) carries the fact independently, so the toast is a
/// bounded transient announcement, not the source of truth.
struct TurnToastState {
    outcome: crate::tool_grouping::Outcome,
    reason: String,
    new_content: bool,
    started: std::time::Instant,
    /// Once dismissed, the pop-in retargets to 0 carrying value+velocity; the
    /// toast is removed when the fade settles.
    dismissing: bool,
}

impl TurnToastState {
    fn paint(
        &self,
        springs: &crate::motion::SpringRegistry,
        now: std::time::Instant,
    ) -> crate::render::TurnToastPaint {
        crate::render::TurnToastPaint {
            outcome: self.outcome,
            reason: self.reason.clone(),
            new_content: self.new_content,
            blend: springs.value("turn.toast", now).unwrap_or(1.0),
        }
    }
}

/// The toast dwell in live mode (~4000ms) before it fades. Deterministic mode
/// ignores the wall clock entirely (event-driven dismiss) so captures stay
/// byte-stable.
const TURN_TOAST_DWELL: Duration = Duration::from_millis(4000);
const STOP_REQUESTED_NOTICE: &str = "Stop requested";
const STOP_IDLE_NOTICE: &str = "No active turn to stop";
const STOP_UNCONFIRMED_NOTICE: &str = "Stop not confirmed; check the turn status";
const STOP_CONFIRMED_NOTICE: &str = "Turn interrupted";
const STOP_ENDED_NOTICE: &str = "Turn ended without a confirmed interruption";

fn stop_response_notice(response: &kepik_types::RpcResponse) -> Option<&'static str> {
    if response.error.is_some() {
        return Some("Stop refused by daemon");
    }
    let result = response.result.as_ref();
    if result.is_some_and(|result| {
        result["accepted"].as_bool() == Some(true)
            && result["delivery"].as_str() == Some("idle")
            && result["interrupted"].as_bool() == Some(false)
    }) {
        return Some(STOP_IDLE_NOTICE);
    }
    if result.is_some_and(|result| {
        result["accepted"].as_bool() == Some(true)
            && result["delivery"].as_str() == Some("accepted")
            && result["interrupted"].as_bool() == Some(true)
    }) {
        // The actor can acknowledge before the engine emits a terminal event.
        return None;
    }
    Some(STOP_UNCONFIRMED_NOTICE)
}

fn terminal_stop_notice(reason: &str, generation: crate::GenerationState) -> &'static str {
    if generation != crate::GenerationState::Error
        && matches!(reason, "interrupted" | "cancelled" | "canceled")
    {
        STOP_CONFIRMED_NOTICE
    } else {
        STOP_ENDED_NOTICE
    }
}

/// Publish a closed link without clearing live tool timing. A buffered tool
/// result can still settle that timing before reconnect cleans up the rest.
fn mark_link_disconnected(reducer: &mut crate::ProjectionReducer) -> bool {
    if reducer.connection_label != "disconnected" {
        reducer.connection_label = "disconnected".into();
        true
    } else {
        false
    }
}

/// Report known closure and decide whether reconnect can start after this poll.
///
/// `begin_reconnect` replaces the client, so anything still buffered on it is
/// dropped. A finished transport can hold another batch, including the
/// terminal event that advances the attach cursor. Keep draining it on the
/// existing polls, even though the link is already reported down.
fn reconnect_after_poll(
    client: &DaemonClient,
    reducer: &mut crate::ProjectionReducer,
    needs_render: &mut bool,
    reconnecting: bool,
    next_reconnect: std::time::Instant,
    now: std::time::Instant,
) -> bool {
    if client.is_connected() {
        return false;
    }
    *needs_render |= mark_link_disconnected(reducer);
    !client.has_pending_frames() && !reconnecting && next_reconnect <= now
}

/// Consume the reducer's terminal bell edge. The BEL BYTE is emitted only when
/// the user's prefs enable the bell AND motion is non-deterministic, but the
/// edge is ALWAYS consumed — even when muted — so a stale armed flag can never
/// resurrect as a phantom ring when `/bell` is toggled back on. Returns whether
/// a BEL byte should be written. Presentation-only; the flags never cross the
/// wire.
fn consume_bell_edge(
    reducer: &mut crate::reducer::ProjectionReducer,
    prefs_bell: bool,
    deterministic: bool,
) -> bool {
    let armed = reducer.should_emit_bell_on_turn_end || reducer.should_emit_bell_on_gate;
    // Consume the edge unconditionally: muting must not leave an armed flag
    // that a later bell-enable would ring for an OLD terminal edge.
    reducer.should_emit_bell_on_turn_end = false;
    reducer.should_emit_bell_on_gate = false;
    armed && prefs_bell && !deterministic
}

/// Spawn the presentation-only turn toast from the reducer's live terminal
/// edge, consuming `turn_toast_pending`. Returns None when no live edge is
/// pending (replay never toasts). Presentation-only; never on the wire.
fn spawn_turn_toast(
    reducer: &mut crate::reducer::ProjectionReducer,
    view_state: &crate::ViewState,
    springs: &mut crate::motion::SpringRegistry,
    motion: crate::motion::MotionPolicy,
    now: std::time::Instant,
) -> Option<TurnToastState> {
    if !reducer.turn_toast_pending {
        return None;
    }
    reducer.turn_toast_pending = false;
    springs.start(
        "turn.toast",
        motion.scheme().effects_default(),
        0.0,
        1.0,
        now,
    );
    Some(TurnToastState {
        outcome: crate::tool_grouping::classify_status(view_state.stop_reason.as_deref()),
        reason: view_state.stop_reason.clone().unwrap_or_default(),
        new_content: view_state.pending_new_content > 0,
        started: now,
        dismissing: false,
    })
}

/// Whether the transcript scrollbar is painted AND therefore clickable.
///
/// This is the ONE predicate shared by the renderer and the pointer router.
/// The gate-exit ghost is a live modal to the pointer even though
/// `ViewState::modal_open()` does not know about it: the renderer hides the
/// scrollbar during the non-interactive exit animation, so a click on that
/// hidden column must never page the transcript or grab an unpainted thumb.
pub(crate) fn scrollbar_painted(
    view_state: &crate::ViewState,
    cols: u16,
    rows: u16,
    gate_exit_active: bool,
) -> bool {
    TerminalRenderer::scrollbar_painted(view_state, cols, rows, gate_exit_active)
}

/// Toggle only a painted Thinking heading. Ordinary transcript text, empty
/// space to its right, and overlays never turn into disclosure targets.
fn toggle_thinking_at_pointer(
    view: &mut crate::ViewState,
    theme: &Theme,
    (cols, rows): (u16, u16),
    (column, row): (u16, u16),
    gate_exit_active: bool,
) -> bool {
    use crate::state::{field_end_for_height, LEDGER_GUTTER};

    if view.focus_mode
        || view.modal_open()
        || gate_exit_active
        || crate::capability::LayoutBand::live(cols, rows)
            == crate::capability::LayoutBand::Recovery
    {
        return false;
    }
    let Some(visual_row) = usize::from(row).checked_sub(view.field_top()) else {
        return false;
    };
    let visible_height = view
        .viewport_height
        .min(field_end_for_height(usize::from(rows)).saturating_sub(view.field_top()));
    if visual_row >= visible_height {
        return false;
    }
    let offset = view.scroll_offset;
    if usize::from(column) >= LEDGER_GUTTER + view.thinking_heading_width(offset + visual_row) {
        return false;
    }
    let Some(id) = view.thinking_card_at_row(offset + visual_row) else {
        return false;
    };
    let id = id.to_owned();
    toggle_thinking_card_in_place(view, theme, &id)
}

fn toggle_thinking_card_in_place(view: &mut crate::ViewState, theme: &Theme, id: &str) -> bool {
    let offset = view.scroll_offset;
    if !view.toggle_thinking_card(id, theme) {
        return false;
    }
    // A long expansion at the tail must not scroll away the heading that
    // was just used. The user can resume following with Ctrl-End.
    if view.scroll_offset > offset {
        view.scroll_up(view.scroll_offset - offset);
    }
    true
}

/// A new projection starts with the defaults: give it the preference and the
/// choices this person made earlier in the session.
fn restore_reasoning_display(
    view: &mut crate::ViewState,
    theme: &Theme,
    preference: crate::prefs::ReasoningView,
    show_time: bool,
    folds: &std::path::Path,
) {
    view.set_reasoning_time(show_time, theme);
    view.set_reasoning_view(preference, theme);
    let session = view.session_id.clone().unwrap_or_default();
    let choices = crate::reasoning::load_folds(folds, &session);
    view.restore_thinking_choices(choices, theme);
}

/// Remember a fold made by click or key. Nothing is written otherwise.
fn remember_thinking_choice(
    view: &mut crate::ViewState,
    folds: &std::path::Path,
) -> Option<String> {
    let (response, open) = view.take_thinking_choice()?;
    let session = view.session_id.as_deref().unwrap_or_default();
    crate::reasoning::save_fold(folds, session, &response, open)
        .err()
        .map(|_| "Changed for this session only. The choice could not be saved.".into())
}

fn toggle_nearest_thinking(
    view: &mut crate::ViewState,
    theme: &Theme,
    folds: &std::path::Path,
) -> Option<String> {
    if view.focus_mode {
        return Some("/focus restores the transcript first".into());
    }
    let Some(id) = view.nearest_thinking_card().map(str::to_owned) else {
        return Some("No reasoning in this conversation yet".into());
    };
    toggle_thinking_card_in_place(view, theme, &id);
    remember_thinking_choice(view, folds)
}

/// Toggle a single clickable tool card header or quiet-group summary row under
/// the pointer, without affecting other cards or groups.
fn toggle_activity_at_pointer(
    view: &mut crate::ViewState,
    theme: &Theme,
    (cols, rows): (u16, u16),
    (column, row): (u16, u16),
    gate_exit_active: bool,
) -> bool {
    use crate::state::{field_end_for_height, LEDGER_GUTTER};

    if view.focus_mode
        || view.modal_open()
        || gate_exit_active
        || crate::capability::LayoutBand::live(cols, rows)
            == crate::capability::LayoutBand::Recovery
        || usize::from(column) >= usize::from(cols).saturating_sub(LEDGER_GUTTER)
    {
        return false;
    }
    let Some(visual_row) = usize::from(row).checked_sub(view.field_top()) else {
        return false;
    };
    let visible_height = view
        .viewport_height
        .min(field_end_for_height(usize::from(rows)).saturating_sub(view.field_top()));
    if visual_row >= visible_height {
        return false;
    }
    let offset = view.scroll_offset;
    let Some(target) = view
        .activity_click_target_at_row(offset + visual_row)
        .cloned()
    else {
        return false;
    };
    if !view.toggle_activity_target(&target, theme) {
        return false;
    }
    // Keep the clicked card header or group summary in view when expanding at
    // the tail of the transcript.
    if view.scroll_offset > offset {
        view.scroll_up(view.scroll_offset - offset);
    }
    true
}

fn toggle_thinking(
    view: &mut crate::ViewState,
    theme: &Theme,
    prefs: &mut crate::prefs::Prefs,
    folds: &std::path::Path,
) -> String {
    view.toggle_thinking(theme);
    prefs.set_reasoning(view.reasoning_view());
    let session = view.session_id.as_deref().unwrap_or_default();
    let folds = crate::reasoning::clear_folds(folds, session);
    if crate::prefs::save(prefs).is_err() || folds.is_err() {
        return "Reasoning visibility changed for this session only. Could not save preferences."
            .into();
    }
    thinking_notice(view)
}

fn thinking_notice(view: &crate::ViewState) -> String {
    if view.show_thinking && !view.entries.iter().any(|e| e.has_thinking_summary()) {
        "Reasoning always open · nothing received from this model yet"
    } else if view.show_thinking && view.focus_mode {
        "Reasoning always open · /focus restores the transcript"
    } else if view.show_thinking {
        "Reasoning always open · Ctrl-W folds all"
    } else {
        "Reasoning always folded · Alt-W opens the nearest · F2 for automatic"
    }
    .into()
}

pub(crate) fn parse_version_features(result: &Value) -> Result<bool, &'static str> {
    let object = result
        .as_object()
        .ok_or("daemon version result must be an object")?;
    let Some(features) = object.get("features") else {
        return Ok(false);
    };
    let features = features
        .as_array()
        .ok_or("daemon version features must be an array")?;
    // `queue.v0` is the honest name for queued sends while a turn runs;
    // `steer.v1` is the older daemon spelling of the same capability.
    Ok(features
        .iter()
        .any(|feature| matches!(feature.as_str(), Some("queue.v0" | "steer.v1"))))
}

/// Python attach replies expose these fields at the top level; Rust embeds
/// them in the session summary. An owner is authoritative read-only truth.
pub(crate) fn parse_attach_view_only(result: &Value) -> Result<bool, &'static str> {
    let object = result
        .as_object()
        .ok_or("daemon attach result must be an object")?;
    let direct = object
        .get("view_only")
        .map(|value| {
            value
                .as_bool()
                .ok_or("daemon attach view_only must be a boolean")
        })
        .transpose()?
        .unwrap_or(false);
    let owner = object.get("owner").is_some_and(|value| !value.is_null());
    let nested = object
        .get("session")
        .map(|value| {
            let session = value
                .as_object()
                .ok_or("daemon attach session must be an object")?;
            session
                .get("view_only")
                .map(|value| {
                    value
                        .as_bool()
                        .ok_or("daemon attach session.view_only must be a boolean")
                })
                .transpose()
                .map(|value| value.unwrap_or(false))
        })
        .transpose()?
        .unwrap_or(false);
    Ok(direct || owner || nested)
}

pub async fn run() -> io::Result<()> {
    run_with_alt_screen(true).await
}

/// Single-owner terminal input reader thread for the live UI loop.
///
/// Running `crossterm::event::poll/read` on a dedicated OS thread lets the
/// async UI loop `tokio::select!` across terminal input, daemon inbox arrival
/// (`DaemonClient::wait_for_frame`), and the adaptive `FrameClock` deadline
/// without blocking Tokio workers or waiting for a coarse tick on incoming
/// stream deltas.
///
/// Spawned only *after* startup capability/picker sync reads and dropped
/// *before* `TerminalSessionGuard`, so terminal teardown never races with
/// `event::read`.
struct TerminalEventPump {
    rx: tokio::sync::mpsc::UnboundedReceiver<io::Result<Event>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// When the terminal and daemon both have wake channels, no paint is due
/// until a real clock boundary or an input event. Keep a one-second size
/// fallback for terminals that lose a resize notification. In-flight springs
/// and work without a wake channel retain the adaptive frame clock.
fn input_wait(
    tick: Duration,
    frame_due: bool,
    now: std::time::Instant,
    changes: [Option<std::time::Instant>; 4],
) -> Duration {
    if frame_due {
        return tick;
    }
    changes
        .into_iter()
        .flatten()
        .map(|deadline| deadline.saturating_duration_since(now))
        .fold(Duration::from_secs(1), Duration::min)
}

impl TerminalEventPump {
    fn spawn() -> io::Result<Self> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_stop = std::sync::Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("kepik-tui-input".into())
            .spawn(move || {
                use std::sync::atomic::Ordering;
                // Input always wakes poll immediately. Use a short slice
                // just after input so a quit key can join promptly. Long
                // idle stretches only need a shutdown check ten times a second.
                const AFTER_INPUT: Duration = Duration::from_millis(20);
                const IDLE: Duration = Duration::from_millis(100);
                let mut slice = IDLE;
                while !thread_stop.load(Ordering::Acquire) {
                    match event::poll(slice) {
                        Ok(true) => loop {
                            slice = AFTER_INPUT;
                            let ev = event::read();
                            let is_err = ev.is_err();
                            if tx.send(ev).is_err() || is_err {
                                return;
                            }
                            if thread_stop.load(Ordering::Acquire) {
                                return;
                            }
                            match event::poll(Duration::ZERO) {
                                Ok(true) => continue,
                                Ok(false) => break,
                                Err(err) => {
                                    let _ = tx.send(Err(err));
                                    return;
                                }
                            }
                        },
                        Ok(false) => slice = IDLE,
                        Err(err) => {
                            let _ = tx.send(Err(err));
                            return;
                        }
                    }
                }
            })?;
        Ok(Self {
            rx,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for TerminalEventPump {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Hover coalescing for the drain-before-paint loop (M3 Expressive rank 2):
/// consecutive mouse MOVE events collapse to the latest position —
/// intermediate hover positions are presentation-only and never change
/// state. Keys, clicks, drags, scrolls and every other event keep their
/// exact order; only pure hover moves are coalesced.
fn push_coalesced(queue: &mut VecDeque<Event>, event: Event) {
    if let Event::Mouse(mouse) = event {
        if mouse.kind == MouseEventKind::Moved {
            if let Some(Event::Mouse(last)) = queue.back_mut() {
                if last.kind == MouseEventKind::Moved {
                    *last = mouse;
                    return;
                }
            }
        }
        queue.push_back(Event::Mouse(mouse));
        return;
    }
    queue.push_back(event);
}

fn route_app_key(
    key: crossterm::event::KeyEvent,
    view: &crate::ViewState,
    finding: bool,
    pending_gate: bool,
) -> InputAction {
    if key.kind == KeyEventKind::Release
        || (key.code == KeyCode::Esc && key.kind == KeyEventKind::Repeat)
    {
        return InputAction::Ignore;
    }
    let (cols, rows) = (view.terminal_width, view.terminal_height);
    // Recovery is the only visible surface in the recovery band. Hidden help
    // and switcher overlays must not capture its documented `q` escape.
    if let Some(action) = recovery_key_action(key, cols, rows, pending_gate) {
        return action;
    }
    let recovery =
        crate::capability::LayoutBand::live(cols, rows) == crate::capability::LayoutBand::Recovery;
    let control = key.modifiers == KeyModifiers::CONTROL;
    let detach = control && key.code == KeyCode::Char('d');
    let escape = key.code == KeyCode::Esc && key.modifiers.is_empty();
    if control
        && key.code == KeyCode::Char('c')
        && (recovery
            || finding
            || pending_gate
            || view.gate_modal.is_some()
            || view.help.is_some()
            || view.report_panel.is_some()
            || view.model_picker.is_some()
            || view.session_switcher.is_some()
            || view.inspector.is_some())
    {
        // A hidden draft must not change while another surface owns the keys.
        return InputAction::Ignore;
    }
    if view.gate_modal.is_some() {
        if rows < 5 {
            // The renderer cannot host the gate fallback below five rows;
            // allow a turn stop, not a decision from an invisible modal.
            return if escape && can_interrupt_turn(view.generation) {
                InputAction::Interrupt
            } else if detach {
                route_key(key, false, pending_gate)
            } else {
                InputAction::Ignore
            };
        }
        if !detach {
            return InputAction::Key(key);
        }
    }
    if recovery && (view.help.is_some() || view.session_switcher.is_some()) && !detach {
        // The recovery screen paints neither island; a hidden overlay must not
        // swallow keys it cannot show.
        return if escape && !pending_gate && can_interrupt_turn(view.generation) {
            InputAction::Interrupt
        } else {
            InputAction::Ignore
        };
    }
    if view
        .inspector
        .as_ref()
        .is_some_and(|inspector| inspector.editing.is_some())
        && !detach
    {
        // The queue-row editor owns Enter/Esc and the composer/find chords:
        // routing them to a hidden find query or the draft behind the island
        // would edit text the user cannot see.
        return InputAction::Key(key);
    }
    if view.session_switcher.is_some() && !detach {
        return InputAction::Key(key);
    }
    if view.report_panel.is_some() && !detach {
        // The report panel is informational: Esc dismisses it and every other
        // key stays inside the surface instead of editing a hidden draft.
        return InputAction::Key(key);
    }
    if view.help.is_some()
        && !detach
        && !(control && key.code == KeyCode::Char('h'))
        && key.code != KeyCode::F(1)
    {
        return InputAction::Key(key);
    }
    if escape
        && !finding
        && !pending_gate
        && view.model_picker.is_none()
        && view.inspector.is_none()
        && view.palette.is_none()
    {
        return InputAction::Interrupt;
    }
    route_key(key, finding && view.model_picker.is_none(), pending_gate)
}

fn can_interrupt_turn(generation: crate::GenerationState) -> bool {
    matches!(
        generation,
        crate::GenerationState::Waiting
            | crate::GenerationState::Generating
            | crate::GenerationState::Suspended
    )
}

fn suppress_paste(view: &crate::ViewState) -> bool {
    view.help.is_some()
        || view.report_panel.is_some()
        || view.model_picker.is_some()
        || view.session_switcher.is_some()
        || view
            .inspector
            .as_ref()
            .is_some_and(|inspector| inspector.editing.is_none())
}

fn recovery_key_action(
    key: crossterm::event::KeyEvent,
    cols: u16,
    rows: u16,
    pending_gate: bool,
) -> Option<InputAction> {
    if key.kind == KeyEventKind::Release
        || !key.modifiers.is_empty()
        || key.code != KeyCode::Char('q')
        || crate::capability::LayoutBand::live(cols, rows)
            != crate::capability::LayoutBand::Recovery
    {
        return None;
    }
    Some(if pending_gate {
        InputAction::BlockedDetach
    } else {
        InputAction::Detach
    })
}

#[derive(Clone, Copy, Debug, Default)]
struct PendingRequestFlags {
    chat: bool,
    gate: bool,
    model: bool,
    context: bool,
    queue_change: bool,
    recovery: bool,
    steer: bool,
}

/// A session switch replaces the whole daemon projection. Any correlated
/// request still awaiting its response would have that response applied to the
/// NEW session's surfaces, so no acknowledgement may cross the switch. The
/// gate check comes first because it is a human decision the daemon is waiting
/// on, not merely an unacknowledged delivery.
fn switch_blocked_notice(gate_pending: bool, pending: PendingRequestFlags) -> Option<&'static str> {
    if gate_pending {
        Some("pending gate is still open; resolve it before switching")
    } else if pending.chat
        || pending.gate
        || pending.model
        || pending.context
        || pending.queue_change
        || pending.recovery
        || pending.steer
    {
        Some("a request is awaiting acknowledgement; switch not started")
    } else {
        None
    }
}

/// A disconnected transport cannot deliver these acknowledgements. Forget the
/// correlation IDs so a read-only request can be retried and an uncertain
/// recovery acknowledgement requires a deliberate user retry after reattach.
fn take_disconnect_pending_requests(
    context: &mut Option<Value>,
    recovery: &mut Option<Value>,
) -> (bool, bool) {
    (context.take().is_some(), recovery.take().is_some())
}

/// A local quit must not abort a mutation already queued to the daemon writer.
/// Ctrl-D remains available to send an ordered detach instead.
fn mutation_pending_at_shutdown(pending: PendingRequestFlags) -> bool {
    pending.chat
        || pending.gate
        || pending.model
        || pending.queue_change
        || pending.recovery
        || pending.steer
}

/// A classified terminal command for the swarm surface. Pure parsing of the
/// approved swarm vocabulary; it performs no I/O and never crosses the wire
/// on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmCommandAction {
    /// Not one of the swarm commands.
    NotCommand,
    /// `/steer-agent` without a usable sub-agent id or message.
    Usage,
    /// `/swarm` — open the Swarm inspector tab.
    OpenSwarm,
    /// `/reasoning` — open the Reasoning / Sources inspector tab.
    OpenReasoning,
    /// `/steer-agent <subagent_id> <message>` — steer one live sub-agent.
    Steer {
        subagent_id: String,
        message: String,
    },
}

/// Classify a swarm slash command without performing any effect. The exact
/// inspector commands are intentionally argument-free; only `/steer-agent`
/// accepts arguments, and only from the first pumped token to the end of the
/// line.
pub fn swarm_command_action(input: &str) -> SwarmCommandAction {
    if is_swarm_command(input) {
        SwarmCommandAction::OpenSwarm
    } else if is_reasoning_command(input) {
        SwarmCommandAction::OpenReasoning
    } else {
        match steer_agent_command(input) {
            SteerAgentCommand::NotCommand => SwarmCommandAction::NotCommand,
            SteerAgentCommand::Usage => SwarmCommandAction::Usage,
            SteerAgentCommand::Steer {
                subagent_id,
                message,
            } => SwarmCommandAction::Steer {
                subagent_id,
                message,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmInspectorDispatch {
    NotCommand,
    OpenedSwarm,
    OpenedReasoning,
    BlockedByPendingGate,
}

/// Dispatch the exact, local inspector commands. The returned outcome mirrors
/// the state mutation so callers can distinguish a successful open from a
/// command refused by the pending-gate safety rule.
pub fn dispatch_swarm_inspector(
    view_state: &mut crate::ViewState,
    input: &str,
    pending_gate: bool,
) -> SwarmInspectorDispatch {
    let target = match swarm_command_action(input) {
        SwarmCommandAction::OpenSwarm => Some(true),
        SwarmCommandAction::OpenReasoning => Some(false),
        _ => None,
    };
    let Some(swarm) = target else {
        return SwarmInspectorDispatch::NotCommand;
    };
    if pending_gate {
        return SwarmInspectorDispatch::BlockedByPendingGate;
    }
    if swarm {
        view_state.open_swarm_inspector();
        SwarmInspectorDispatch::OpenedSwarm
    } else {
        view_state.open_reasoning_inspector();
        SwarmInspectorDispatch::OpenedReasoning
    }
}

/// The client-side bound on how long a steering request may wait for its
/// daemon acknowledgement. The daemon link can stay open while a steering
/// request is never acknowledged; without this bound the pending correlation
/// would live until the next disconnect and keep blocking another
/// `/steer-agent`, every session switch and the local quit guard.
pub const STEER_ACK_DEADLINE: Duration = Duration::from_secs(15);

/// One steering request awaiting its correlated daemon response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSteer {
    request_id: Value,
    steering_id: String,
    subagent_id: String,
    /// The monotonic instant at which the request was written to the daemon.
    /// The acknowledgement deadline is measured from here.
    sent_at: std::time::Instant,
}

impl PendingSteer {
    /// Build one pending steering request stamped with the monotonic instant
    /// at which it was sent.
    pub fn new(
        request_id: Value,
        steering_id: String,
        subagent_id: String,
        sent_at: std::time::Instant,
    ) -> Self {
        Self {
            request_id,
            steering_id,
            subagent_id,
            sent_at,
        }
    }

    /// The monotonic instant at which this request was written to the daemon.
    pub fn sent_at(&self) -> std::time::Instant {
        self.sent_at
    }

    /// Whether the acknowledgement deadline has elapsed at `now`.
    pub fn ack_expired(&self, now: std::time::Instant) -> bool {
        now.saturating_duration_since(self.sent_at) >= STEER_ACK_DEADLINE
    }
}

/// Drop a pending steering request whose acknowledgement deadline elapsed.
///
/// The expiry clears ONLY the local pending request: it never resends, never
/// claims a refusal, and never claims a success. The notice reports an
/// uncertain delivery so the user can inspect the session and decide.
///
/// The expired correlation is gone, so a late response for it matches nothing
/// afterwards and can never settle a later request.
pub fn expire_steer_request(
    pending: &mut Option<PendingSteer>,
    now: std::time::Instant,
) -> Option<String> {
    if !pending
        .as_ref()
        .is_some_and(|request| request.ack_expired(now))
    {
        return None;
    }
    let request = pending.take().expect("expired pending steer exists");
    Some(format!(
        "steer-agent acknowledgement for {} did not arrive within {}s; delivery uncertain; nothing was resent",
        request.subagent_id,
        STEER_ACK_DEADLINE.as_secs()
    ))
}

/// Enqueue one daemon-owned steer request. Every refusal path is explicit;
/// this never retries, changes the local swarm projection, or claims success
/// before a matching acknowledgement arrives.
pub fn dispatch_steer_agent(
    client: &mut DaemonClient,
    session_id: &str,
    view_only: bool,
    steer_supported: bool,
    pending: &mut Option<PendingSteer>,
    subagent_id: &str,
    message: &str,
) -> String {
    if view_only {
        return "read-only view; steer-agent not sent".into();
    }
    if !steer_supported {
        return "daemon does not advertise queue.v0 or steer.v1; steer-agent not sent".into();
    }
    if pending.is_some() {
        return "a steer-agent request is awaiting acknowledgement; no duplicate sent".into();
    }
    if !client.is_connected() {
        return "daemon is disconnected; steer-agent not sent".into();
    }
    let steering_id = new_steering_id();
    let payload = build_steer_event(session_id, &steering_id, subagent_id, message);
    match client.send_steer_subagent(&payload) {
        Ok(request_id) => {
            *pending = Some(PendingSteer::new(
                request_id,
                steering_id,
                subagent_id.to_owned(),
                std::time::Instant::now(),
            ));
            "steer-agent sent; waiting for daemon acknowledgement".into()
        }
        Err(error) => format!("steer-agent not sent: {error}"),
    }
}

fn new_steering_id() -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!(
        "tui-{}-{timestamp}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// Correlate one daemon response with the pending steering request.
///
/// Returns `None` when the response belongs to another request (the pending
/// request stays pending). Otherwise the pending request is consumed exactly
/// once and the notice states what the daemon actually said: a refusal keeps
/// the daemon's own code and message, and anything short of an explicit
/// `accepted` for this exact steering id and handle is reported as
/// unconfirmed rather than as success.
pub fn acknowledge_steer_request(
    pending: &mut Option<PendingSteer>,
    response: &kepik_types::RpcResponse,
) -> Option<String> {
    let request = pending.as_ref()?;
    if response.req_id.as_ref() != Some(&request.request_id)
        && response.id.as_ref() != Some(&request.request_id)
    {
        return None;
    }
    let request = pending.take().expect("matched pending steer exists");
    if let Some(error) = response.error.as_ref() {
        return Some(format!(
            "steer-agent refused for {}: {}: {}",
            request.subagent_id, error.code, error.message
        ));
    }
    let Some(result) = response.result.as_ref() else {
        return Some(format!(
            "steer-agent for {} was not confirmed; inspect the session before retrying",
            request.subagent_id
        ));
    };
    let accepted = result.get("accepted").and_then(Value::as_bool) == Some(true);
    let steering_matches =
        result.get("steering_id").and_then(Value::as_str) == Some(request.steering_id.as_str());
    let handle_matches =
        result.get("handle").and_then(Value::as_str) == Some(request.subagent_id.as_str());
    if !(accepted && steering_matches && handle_matches) {
        return Some(format!(
            "steer-agent for {} was not confirmed; inspect the session before retrying",
            request.subagent_id
        ));
    }
    let queued = result
        .get("queued_len")
        .and_then(Value::as_u64)
        .map(|length| length.to_string())
        .unwrap_or_else(|| "unknown".into());
    Some(format!(
        "steer-agent queued for {} (queue length {queued})",
        request.subagent_id
    ))
}

/// Build the wire payload for steering one live sub-agent. `steering_id` is
/// caller-generated and unique per request; the seam and journal sequence are
/// left to the daemon, which owns the projection.
pub fn build_steer_event(
    session_id: &str,
    steering_id: &str,
    subagent_id: &str,
    message: &str,
) -> kepik_types::SubagentSteerEvent {
    kepik_types::SubagentSteerEvent {
        schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
        session_id: session_id.to_owned(),
        handle: subagent_id.to_owned(),
        steering_id: steering_id.to_owned(),
        action: kepik_types::SubagentSteerAction::Queue,
        seam: None,
        instruction: Some(message.to_owned()),
        journal_seq: None,
        extra: Default::default(),
    }
}

/// Verify tmux synchronized-update support WITHOUT assuming a version floor
/// (critique refinement: the blueprint's "tmux 3.7+" claim was unsupported).
/// Ask tmux for the client's termfeatures and look for its own `sync`
/// feature — tmux's positive report of synchronized-update support. Any
/// failure (no tmux binary, no attached client, a tmux too old to know the
/// format) degrades to `None`, which keeps DEC 2026 wrapping off.
fn tmux_sync_feature() -> Option<bool> {
    let output = std::process::Command::new("tmux")
        .args(["display-message", "-p", "#{client_termfeatures}"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let features = String::from_utf8_lossy(&output.stdout);
    Some(
        features
            .split(|c: char| c == ',' || c.is_whitespace())
            .any(|feature| feature == "sync"),
    )
}

pub async fn run_with_alt_screen(use_alt_screen: bool) -> io::Result<()> {
    if let Err(error) = TerminalSessionGuard::require_interactive() {
        eprintln!("kepik-tui: {error}");
        return Err(error);
    }
    let mut stdout = io::stdout();
    let (columns, rows) = terminal::size()?;
    let no_color = CapabilityProfile::color_disabled(
        std::env::var_os("NO_COLOR").is_some(),
        std::env::var("KEPIK_ANSI").ok().as_deref(),
    );
    // A UTF-8 locale cannot tell us whether the selected font has the
    // structural glyphs. Let users opt out of those glyphs without changing
    // the locale used for their messages and draft.
    let force_ascii = std::env::var("KEPIK_TUI_ASCII").as_deref() == Ok("1");
    #[cfg(windows)]
    let colorterm = std::env::var("COLORTERM")
        .ok()
        .or_else(|| Some("truecolor".to_owned()));
    #[cfg(not(windows))]
    let colorterm = std::env::var("COLORTERM").ok();
    let mut capability_profile = CapabilityProfile::detect(
        no_color,
        std::env::var("TERM").ok().as_deref(),
        colorterm.as_deref(),
        stdout.is_terminal(),
        columns,
        rows,
        !force_ascii && locale_supports_unicode(),
    );
    // CLI flag or env var overrides detected capability
    capability_profile.alternate_screen = use_alt_screen && capability_profile.alternate_screen;
    let guard = TerminalSessionGuard::enter_with_alternate_screen(
        &mut stdout,
        capability_profile.alternate_screen,
    )?;
    let endpoint = crate::daemon_client::discover_endpoint(None)?;
    let mut client = match DaemonClient::connect(&endpoint).await {
        Ok(client) => client,
        Err(error) => {
            drop(guard);
            // The recovery lines are width-aware: a tiny terminal must not
            // receive fixed-width lines that wrap into garbage.
            let long = format!("kepik-tui: daemon unavailable at {endpoint}: {error}");
            let short = "daemon unavailable: start the Kepik daemon first";
            for line in [long.as_str(), short] {
                let bounded: String = line.chars().take(usize::from(columns).max(8)).collect();
                eprintln!("{bounded}");
            }
            return Err(error);
        }
    };

    let version = client.request("version", json!({})).await?;
    if let Some(error) = version.error {
        return Err(io::Error::other(format!(
            "daemon version negotiation failed: {}",
            error.message
        )));
    }
    let version_result = version.result.as_ref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon version returned no result",
        )
    })?;
    let steer_supported = parse_version_features(version_result)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let cwd = std::env::current_dir()?;
    let cwd_text = cwd.to_string_lossy().into_owned();
    let sessions = client.request("sessions", json!({"cwd": cwd_text})).await?;
    if let Some(error) = sessions.error {
        return Err(io::Error::other(format!(
            "daemon session listing failed: {}",
            error.message
        )));
    }
    let listing = sessions.result.as_ref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon returned no session listing",
        )
    })?;
    let mut theme = Theme::load();
    // Startup and `/sessions` share one switcher island. An empty listing
    // creates a session directly; nothing else is attached without a key.
    let session_id = match crate::session_switcher::choose_at_startup(
        &mut stdout,
        listing,
        &theme,
        &capability_profile,
    )
    .await?
    {
        Some(crate::session_switcher::StartupChoice::Selected(session_id)) => session_id,
        Some(crate::session_switcher::StartupChoice::New) => {
            crate::session_switcher::create_session(&mut client, &cwd_text).await?
        }
        None => {
            drop(guard);
            eprintln!("kepik-tui: no session selected");
            return Ok(());
        }
    };
    let mut session_id = session_id;
    let (cols, rows) = terminal::size()?;
    let crate::session_switcher::Attached {
        mut reducer,
        mut view_state,
        mut view_only,
        mut python_protocol,
        mut last_journal_n,
    } = crate::session_switcher::attach_session(&mut client, &session_id, &theme, cols, rows)
        .await?;
    view_state.set_glyph_tier(capability_profile.glyph, &theme);
    // The header paints the daemon-reported session identity (short form).
    view_state.session_id = Some(session_id.clone());

    let mut renderer = TerminalRenderer::new(cols, rows);
    let mut input_buffer = ComposerDraft::new();
    let prefs = crate::prefs::load();
    let mut background_detection = crate::background::BackgroundDetection::start(
        crate::background::BackgroundSignals {
            term: std::env::var("TERM").ok().as_deref(),
            stdout_is_tty: stdout.is_terminal(),
            force_ascii,
            auto_theme: prefs.theme_mode == crate::prefs::ThemeMode::Auto,
        },
        std::time::Instant::now(),
        &mut stdout,
    )?;
    let mut prefs = prefs;
    if prefs.details_shown {
        view_state.toggle_activity_details(&theme);
    }
    view_state.set_verbosity(prefs.verbosity, &theme);
    let mut prompt_history = PromptHistory::default();
    let mut edit_history = ComposerEditHistory::default();
    let mut find_input = FindInput::default();
    let mut is_dragging_scrollbar = false;
    // Keep the pointer's position inside the thumb for the full drag. A
    // track click has no grab offset and retains page-up/page-down behavior.
    let mut scrollbar_drag_offset = None;
    let mut needs_render = true;
    let mut animation_tick = std::time::Instant::now();
    // Marty UX wave D4: the last frame's honest wait facts, kept so the Info
    // tab can re-home the wait/stall facts the slim lane no longer paints
    // without deriving them a second time (one derivation, two readers).
    // Late-initialized: the per-frame derive below assigns before any reader
    // in the loop body, so no dead initializer is needed. The Info tab reads
    // the last derived snapshot (one derivation, two readers — D4).
    let mut frame_wait_facts: Option<crate::wait::WaitFacts>;
    // Presentation-only motion governance, resolved once from the persisted
    // TUI preference plus explicit env (KEPIK_TUI_DETERMINISTIC /
    // KEPIK_TUI_REDUCED_MOTION). It never touches the projection reducer or
    // daemon state.
    let mut motion = crate::motion::MotionPolicy::resolve(prefs.reduced_motion);
    let folds_path = crate::reasoning::folds_path(&crate::prefs::prefs_path());
    restore_reasoning_display(
        &mut view_state,
        &theme,
        prefs.reasoning(),
        !motion.deterministic(),
        &folds_path,
    );
    // M3 Expressive rank 2: the motion kernel, adaptive clock, and frame
    // budget are CLIENT presentation state only.
    let mut springs = crate::motion::SpringRegistry::new(motion);
    let mut frame_clock = crate::motion::FrameClock::from_env(motion);
    let frame_budget = crate::motion::FrameBudget::from_env();
    let mut gate_scrim_open = false;
    let mut paint_over_budget = false;
    let mut event_queue: VecDeque<Event> = VecDeque::new();
    // M3 Expressive rank 8: presentation-only gate hero state. The slide,
    // the press pulse, and the resolution ghost are CLIENT state — they never
    // enter the projection reducer, never cross the wire, and never gate
    // content or input. Deterministic mode snaps the slide (offset 0), never
    // starts a press, and skips the ghost entirely.
    let mut gate_exit: Option<crate::gate_modal::GateExit> = None;
    let mut gate_press_started: Option<std::time::Instant> = None;
    // The gate the press belongs to, so a key held across a gate change
    // cannot carry its squish onto the replacement gate.
    let mut gate_press_owner: Option<(kepik_types::GateKind, String)> = None;
    // The gate the entry slide belongs to, so a same-frame A->B replacement
    // restarts the slide while a same-gate update stays idempotent (8a.1).
    let mut gate_slide_owner: Option<(kepik_types::GateKind, String)> = None;
    // When the current ghost appeared; the ~120ms hold runs from here.
    let mut gate_exit_started: Option<std::time::Instant> = None;
    // The semantic keycap of the in-flight press (which chip wears the Press
    // layer). Presentation-only; cleared when the pulse releases.
    let mut gate_press_key: Option<crate::gate_modal::PressKind> = None;
    const GATE_EXIT_HOLD: std::time::Duration = std::time::Duration::from_millis(350);
    // M3 Expressive rank 7: presentation-only wait tracker. Fed every live
    // daemon event at the drain point; it mirrors the reducer's tool-call
    // bookkeeping and owns the client-observed wait/stall clocks. It never
    // writes projection state and never crosses the wire.
    let mut wait_tracker = crate::wait::WaitTracker::new(std::time::Instant::now());
    // Last painted (elapsed, stalled) whole-second pair, so the 1Hz fact tick
    // repaints only when a fact actually changes (no per-frame churn).
    let mut last_wait_fact_key: (Option<u64>, Option<u64>) = (None, None);
    // M3 Expressive rank 3: DEC 2026 synchronized output is capability-gated
    // (known supporters or a verified tmux `sync` termfeature — never a tmux
    // version floor) AND motion-policy-gated (deterministic mode emits no
    // BSU/ESU bytes). Unsupported terminals degrade to the legacy stream.
    let sync_override = std::env::var("KEPIK_TUI_SYNC_OUTPUT").ok();
    let term_env = std::env::var("TERM").ok();
    let term_program_env = std::env::var("TERM_PROGRAM").ok();
    let in_tmux = std::env::var_os("TMUX").is_some();
    let tmux_sync = if in_tmux && sync_override.as_deref().is_none() && motion.synchronized_output()
    {
        tmux_sync_feature()
    } else {
        None
    };
    let sync_output = motion.synchronized_output()
        && crate::capability::synchronized_output_supported(crate::capability::SyncOutputSignals {
            override_value: sync_override.as_deref(),
            in_tmux,
            tmux_sync,
            term: term_env.as_deref(),
            term_program: term_program_env.as_deref(),
            kitty: std::env::var_os("KITTY_WINDOW_ID").is_some(),
            wezterm: std::env::var_os("WEZTERM_PANE").is_some(),
            ghostty: std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some(),
        });
    renderer.set_synchronized_output(sync_output);
    // M3 Expressive rank 5: hover is CAPABILITY-GATED on DEC 1003 any-motion
    // (Alacritty implements 1000/1002/1004/1006/2026 but NOT 1003, so a pointer
    // at rest never reports there). Focus/selection state layers never depend
    // on the pointer. KEPIK_TUI_MOUSE_HOVER=1/0 overrides detection.
    let mouse_hover_override = std::env::var("KEPIK_TUI_MOUSE_HOVER").ok();
    let hover_supported =
        crate::capability::any_motion_mouse_supported(crate::capability::MouseHoverSignals {
            override_value: mouse_hover_override.as_deref(),
            in_tmux,
            term: term_env.as_deref(),
            term_program: term_program_env.as_deref(),
            kitty: std::env::var_os("KITTY_WINDOW_ID").is_some(),
            wezterm: std::env::var_os("WEZTERM_PANE").is_some(),
            ghostty: std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some(),
        });
    // M3 Expressive rank 6: the Oklab LUT store is theme-load state, rebuilt
    // on every palette reload. The renderer samples it for the scrim; the
    // row tracker samples it for the crossfades.
    let mut color_luts = crate::color_anim::ColorLuts::build(&theme, &capability_profile);
    renderer.set_color_luts(color_luts.clone());
    // Presentation-only row crossfade tracker (effects springs, ~230ms).
    let mut row_tracker = crate::color_anim::RowMotionTracker::new(
        hover_supported,
        motion.scheme().effects_default(),
    );
    let mut last_pointer: Option<(u16, u16)> = None;
    let mut press_hit: Option<(crate::color_anim::SurfaceId, usize)> = None;
    let mut daemon_notice: Option<String> = None;
    // M3 Expressive rank 9: presentation-only turn-completion toast. Spawned
    // from the reducer's live terminal-edge signal; dismissed on turn_start /
    // disconnect / gate open / newer notice (event-driven under deterministic
    // mode) or after the live dwell. The last notice snapshot lets a newer
    // daemon notice win the docked band over an aging toast.
    let mut turn_toast: Option<TurnToastState> = None;
    let mut last_notice_snapshot: Option<String> = None;
    let mut pending_chat_request: Option<PendingSend> = None;
    let mut pending_interrupt_request: Option<Value> = None;
    let mut pending_gate_request: Option<PendingGateSend> = None;
    let mut pending_settings: Option<Value> = None;
    let mut pending_preference_change: Option<Value> = None;
    let mut pending_models_request: Option<Value> = None;
    let mut pending_model_request: Option<Value> = None;
    let mut pending_context_request: Option<Value> = None;
    let mut pending_report_request: Option<Value> = None;
    let mut pending_sessions_request: Option<Value> = None;
    let mut pending_switch: Option<crate::session_switcher::SwitchTarget> = None;
    let mut pending_switch_notice: Option<String> = None;
    let mut pending_daemon_command: Option<(Value, crate::commands::DaemonSlashCommand)> = None;
    let mut pending_queue_change: Option<crate::inspector::PendingQueueChange> = None;
    let mut pending_recovery_request: Option<Value> = None;
    let mut pending_steer_request: Option<PendingSteer> = None;
    let mut pending_theme_reload = None;
    const HISTORY_MORE_NOTICE: &str = "Loading older messages is not possible here yet.";
    let mut reconnect_attempt = 0_u32;
    let mut reconnecting: Option<ReconnectAttempt> = None;
    let mut next_reconnect = std::time::Instant::now();
    // Deterministic evidence mode keeps the legacy synchronous `event::poll`
    // cadence so two PTY captures stay byte-for-byte identical.
    let mut terminal_events = if motion.deterministic() {
        None
    } else {
        Some(TerminalEventPump::spawn()?)
    };

    loop {
        // One-shot OSC 11 transaction: a terminal that never answers keeps the
        // default palette after the hard deadline. No read or poll happens here.
        background_detection.expire(std::time::Instant::now());
        if pending_settings.is_none() {
            if let Some(settings) = view_state.settings.as_mut() {
                if let Some(request) = settings.catalog_refresh_due(std::time::Instant::now()) {
                    pending_settings = settings.send(&mut client, request, &cwd_text);
                    needs_render = true;
                }
            }
        }
        let theme_reload = pending_theme_reload.as_mut().and_then(
            |receiver: &mut tokio::sync::oneshot::Receiver<io::Result<Theme>>| match receiver
                .try_recv()
            {
                Ok(result) => Some(result),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => None,
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    Some(Err(io::Error::other("theme loader stopped")))
                }
            },
        );
        if let Some(result) = theme_reload {
            pending_theme_reload = None;
            daemon_notice = Some(commit_theme_reload(result, &mut theme, &mut view_state).into());
            // Rank 6: LUTs resolve once at theme load — rebuild on reload so
            // every animated pair follows the new palette.
            color_luts = crate::color_anim::ColorLuts::build(&theme, &capability_profile);
            renderer.set_color_luts(color_luts.clone());
            needs_render = true;
        }
        // Bounded client acknowledgement deadline for one steering request.
        // The daemon link may stay open while the acknowledgement never
        // arrives; without this bound the pending correlation would live until
        // the next disconnect and keep blocking another `/steer-agent`, every
        // session switch and the local quit guard. Checked here, in the
        // existing event loop (no extra task, no external automation), BEFORE
        // the frame drain: a reply observed at or after the deadline is late
        // and must not settle the request. Expiry clears ONLY the local
        // pending correlation and reports an uncertain delivery — it never
        // resends and never claims a refusal or a success.
        if let Some(notice) =
            expire_steer_request(&mut pending_steer_request, std::time::Instant::now())
        {
            daemon_notice = Some(notice);
            needs_render = true;
        }
        let frames = client.poll_frames();
        let ends_in_text = frames
            .last()
            .is_some_and(|frame| frame.is_text_delta(&session_id));
        if !frames.is_empty() {
            view_state.begin_layout_batch();
        }
        for frame in frames {
            match frame {
                crate::daemon_client::ClientFrame::TransportNotice(notice) => {
                    pending_settings = None;
                    pending_preference_change = None;
                    view_state.settings =
                        crate::settings::Settings::connection_lost(view_state.settings.take());
                    daemon_notice = Some(notice);
                    pending_interrupt_request = None;
                    mark_link_disconnected(&mut reducer);
                    needs_render = true;
                }
                crate::daemon_client::ClientFrame::Server(frame) => match *frame {
                    kepik_types::ServerFrame::Event { event }
                    | kepik_types::ServerFrame::Error { event } => {
                        if event.session_id == session_id {
                            last_journal_n = last_journal_n.max(event.journal_n.unwrap_or(0));
                            // Rank 7: feed the presentation-only wait tracker
                            // the same live event the reducer projects, so the
                            // lane's running-tool count and stall clock track
                            // real daemon facts.
                            wait_tracker.observe(&event, std::time::Instant::now());
                            let was_running = can_interrupt_turn(view_state.generation);
                            reducer.reduce(&event, &mut view_state, &theme);
                            if !was_running
                                && can_interrupt_turn(view_state.generation)
                                && daemon_notice.as_deref() == Some(STOP_IDLE_NOTICE)
                            {
                                daemon_notice = None;
                            }
                            needs_render = true;
                        }
                    }
                    kepik_types::ServerFrame::Response { response } => {
                        let matches_reply = |id: &Value| {
                            response.req_id.as_ref() == Some(id) || response.id.as_ref() == Some(id)
                        };
                        let current = pending_settings.as_ref().is_some_and(matches_reply);
                        if pending_preference_change
                            .as_ref()
                            .is_some_and(matches_reply)
                        {
                            pending_preference_change = None;
                            if !current {
                                if let Some(result) = response.result.as_ref() {
                                    crate::settings::Settings::update_composer(
                                        result,
                                        &session_id,
                                        view_state.model.as_deref().unwrap_or_default(),
                                        &mut view_state.composer,
                                    );
                                } else {
                                    daemon_notice = Some(
                                        "Model settings not confirmed. Reopen to check.".into(),
                                    );
                                }
                                needs_render = true;
                                continue;
                            }
                        }
                        if current {
                            pending_settings = None;
                            if let Some(settings) = view_state.settings.as_mut() {
                                settings.waiting = false;
                                if let Some(result) = response.result.as_ref() {
                                    if let Some(steps) = result["steps"].as_u64() {
                                        view_state.turn_steps = steps as u32;
                                    }
                                    if settings.receive_reasoning(
                                        result,
                                        &session_id,
                                        view_state.model.as_deref(),
                                        &mut view_state.composer,
                                    ) {
                                        needs_render = true;
                                        continue;
                                    }
                                    if let Some(id) = settings.update(result) {
                                        pending_switch = Some(
                                            crate::session_switcher::SwitchTarget::Existing(id),
                                        );
                                        view_state.settings = None;
                                    }
                                } else {
                                    settings.refused(
                                        response
                                            .error
                                            .as_ref()
                                            .map(|e| e.message.clone())
                                            .unwrap_or_else(|| "Settings unavailable".into()),
                                    );
                                }
                                needs_render = true;
                            }
                            continue;
                        }
                        if pending_interrupt_request.as_ref().is_some_and(|id| {
                            response.req_id.as_ref() == Some(id) || response.id.as_ref() == Some(id)
                        }) {
                            pending_interrupt_request = None;
                            if let Some(notice) = stop_response_notice(&response)
                                .filter(|_| daemon_notice.as_deref() == Some(STOP_REQUESTED_NOTICE))
                            {
                                daemon_notice = Some(notice.into());
                                needs_render = true;
                            }
                        }
                        let accepted_prompt = pending_chat_request
                            .as_ref()
                            .filter(|pending| {
                                (response.req_id.as_ref() == Some(&pending.request_id)
                                    || response.id.as_ref() == Some(&pending.request_id))
                                    && prompt_was_accepted(&response)
                            })
                            .map(|pending| pending.draft.as_str().to_owned());
                        let draft = find_input.saved_draft.as_mut().unwrap_or(&mut input_buffer);
                        if acknowledge_pending_send(&mut pending_chat_request, draft, &response) {
                            if let Some(prompt) = accepted_prompt {
                                prompt_history.record(prompt);
                            }
                            daemon_notice = if let Some(error) = response.error.as_ref() {
                                Some(format!("{}: {}", error.code, error.message))
                            } else if prompt_was_accepted(&response) {
                                None
                            } else if response
                                .result
                                .as_ref()
                                .and_then(|result| result.get("delivery"))
                                .and_then(Value::as_str)
                                == Some("indeterminate")
                            {
                                Some("chat acceptance is indeterminate; inspect the session before retrying; draft retained".into())
                            } else {
                                Some("daemon did not confirm acceptance; draft retained".into())
                            };
                            needs_render = true;
                        }
                        if let Some(notice) =
                            acknowledge_steer_request(&mut pending_steer_request, &response)
                        {
                            // A refusal stays visible as the daemon's truth, and
                            // success is shown only when the daemon explicitly
                            // acknowledged this exact steering id.
                            daemon_notice = Some(notice);
                            needs_render = true;
                        }
                        if let Some(notice) = acknowledge_pending_gate_send(
                            &mut pending_gate_request,
                            &mut reducer,
                            &mut view_state,
                            &theme,
                            &response,
                        ) {
                            daemon_notice = Some(notice);
                            needs_render = true;
                        }
                        match acknowledge_pending_models_request(
                            &mut pending_models_request,
                            &mut view_state,
                            &response,
                        ) {
                            ModelsAck::Unrelated => {}
                            ModelsAck::Failed(notice) => {
                                daemon_notice = Some(notice);
                                needs_render = true;
                            }
                            // The picker surface is the only feedback for a
                            // fresh catalog, so the frame must be repainted.
                            ModelsAck::Updated => {
                                needs_render = true;
                            }
                        }
                        if let Some(notice) = acknowledge_pending_model_request(
                            &mut pending_model_request,
                            &mut reducer,
                            &mut view_state,
                            &response,
                        ) {
                            daemon_notice = Some(notice);
                            needs_render = true;
                        }
                        let report = pending_context_request
                            .as_ref()
                            .filter(|id| {
                                response.req_id.as_ref() == Some(*id)
                                    || response.id.as_ref() == Some(*id)
                            })
                            .map(|_| crate::inspector::context_report(&response));
                        if let Some(notice) = acknowledge_pending_context_request(
                            &mut pending_context_request,
                            &response,
                        ) {
                            // The inspector owns the report when it is open;
                            // only a failure also earns a notice line.
                            match (view_state.inspector.as_mut(), report) {
                                (Some(inspector), Some(report)) => {
                                    let failed = matches!(
                                        report,
                                        crate::inspector::ContextReport::Failed(_)
                                    );
                                    inspector.context = report;
                                    daemon_notice = failed.then_some(notice);
                                }
                                _ => daemon_notice = Some(notice),
                            }
                            needs_render = true;
                        }
                        match crate::report::acknowledge_report_response(
                            &mut pending_report_request,
                            &response,
                            &OPEN_REPORT_URL,
                        ) {
                            crate::report::ReportAck::Unrelated => {}
                            crate::report::ReportAck::Settled(panel) => {
                                // The panel is the whole outcome: a URL on
                                // success, the daemon message on failure, and
                                // never both.
                                view_state.report_panel = Some(panel);
                                needs_render = true;
                            }
                        }
                        if let Some(outcome) = crate::inspector::acknowledge_queue_change(
                            &mut pending_queue_change,
                            view_state.inspector.as_mut(),
                            &response,
                        ) {
                            // The refusal named the row as gone from the
                            // daemon's queue; the projection follows that
                            // word instead of showing a row the daemon just
                            // contradicted.
                            if let Some(qid) = outcome.left_queue {
                                reducer.note_queue_left(&qid, &mut view_state);
                            }
                            daemon_notice = Some(outcome.notice);
                            needs_render = true;
                        }
                        if let Some(request_id) = pending_recovery_request.as_ref() {
                            if response.req_id.as_ref() == Some(request_id)
                                || response.id.as_ref() == Some(request_id)
                            {
                                pending_recovery_request = None;
                                let (notice, detail) = if let Some(error) = response.error.as_ref()
                                {
                                    (format!("recovery failed: {}", error.message), None)
                                } else if let Some(result) = response.result.as_ref() {
                                    let acknowledged = result
                                        .get("acknowledged")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    let closed = result
                                        .get("closed_open_turn")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    let through_n = result.get("through_n").and_then(Value::as_u64);
                                    let required = result
                                        .get("recovery_required")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    reducer.set_recovery_required(required);
                                    if acknowledged {
                                        reducer.clear_recovery_in_doubt();
                                    }
                                    let status = if !acknowledged {
                                        "no recovery facts to acknowledge"
                                    } else if closed {
                                        "interrupted turn closed"
                                    } else {
                                        "recovery acknowledged"
                                    };
                                    let scope = through_n.map_or_else(String::new, |n| {
                                        format!(" through journal row {n}")
                                    });
                                    let detail = vec![
                                        ("Result".to_owned(), status.to_owned()),
                                        (
                                            "Journal through".to_owned(),
                                            through_n.map_or("not reported".to_owned(), |n| {
                                                n.to_string()
                                            }),
                                        ),
                                        ("Recovery required".to_owned(), required.to_string()),
                                        ("Replay".to_owned(), "none".to_owned()),
                                    ];
                                    (
                                        format!(
                                            "{status}{scope}; no provider request or effect was replayed"
                                        ),
                                        Some(detail),
                                    )
                                } else {
                                    (
                                        "recovery failed: daemon returned no result".to_owned(),
                                        None,
                                    )
                                };
                                if let Some(rows) = detail {
                                    crate::inspector::open_tab(
                                        &mut view_state.inspector,
                                        crate::inspector::InspectorTab::Debug,
                                    );
                                    if let Some(inspector) = view_state.inspector.as_mut() {
                                        inspector.debug = rows;
                                    }
                                }
                                daemon_notice = Some(notice);
                                needs_render = true;
                            }
                        }
                        if let Some(notice) = crate::session_switcher::acknowledge_sessions_response(
                            &mut pending_sessions_request,
                            &mut view_state.session_switcher,
                            &response,
                        ) {
                            if notice.is_some() {
                                daemon_notice = notice;
                            }
                            needs_render = true;
                        }
                        if let Some((ref request_id, command)) = pending_daemon_command {
                            if response.req_id.as_ref() == Some(request_id)
                                || response.id.as_ref() == Some(request_id)
                            {
                                pending_daemon_command = None;
                                let label = match command {
                                    crate::commands::DaemonSlashCommand::Undo => "/undo",
                                    crate::commands::DaemonSlashCommand::Rewind { .. } => "/rewind",
                                    crate::commands::DaemonSlashCommand::Fork => "/fork",
                                    crate::commands::DaemonSlashCommand::Tools => "/tools",
                                    crate::commands::DaemonSlashCommand::History { .. } => {
                                        "/history"
                                    }
                                    crate::commands::DaemonSlashCommand::Agent => "/agent",
                                };
                                if let Some(error) = response.error.as_ref() {
                                    daemon_notice =
                                        Some(format!("{label} failed: {}", error.message));
                                } else if let Some(result) = response.result.as_ref() {
                                    match command {
                                        crate::commands::DaemonSlashCommand::Undo => {
                                            let notice = crate::notices::format_undo_notice(result);
                                            pending_switch = Some(
                                                crate::session_switcher::SwitchTarget::Existing(
                                                    session_id.clone(),
                                                ),
                                            );
                                            pending_switch_notice = Some(notice);
                                        }
                                        crate::commands::DaemonSlashCommand::Rewind { .. } => {
                                            let notice =
                                                crate::notices::format_rewind_notice(result);
                                            pending_switch = Some(
                                                crate::session_switcher::SwitchTarget::Existing(
                                                    session_id.clone(),
                                                ),
                                            );
                                            pending_switch_notice = Some(notice);
                                        }
                                        crate::commands::DaemonSlashCommand::Fork => {
                                            if let Some((new_id, notice)) =
                                                crate::notices::format_fork_notice(result)
                                            {
                                                pending_switch = Some(
                                                    crate::session_switcher::SwitchTarget::Existing(
                                                        new_id,
                                                    ),
                                                );
                                                pending_switch_notice = Some(notice);
                                            } else {
                                                daemon_notice = Some(
                                                    "/fork failed: daemon returned no session_id"
                                                        .into(),
                                                );
                                            }
                                        }
                                        crate::commands::DaemonSlashCommand::Tools => {
                                            daemon_notice =
                                                Some(crate::notices::format_tools_notice(result));
                                        }
                                        crate::commands::DaemonSlashCommand::History { .. } => {
                                            daemon_notice =
                                                Some(crate::notices::format_history_notice(result));
                                        }
                                        crate::commands::DaemonSlashCommand::Agent => {
                                            daemon_notice =
                                                Some(crate::notices::format_agent_notice(result));
                                        }
                                    }
                                } else {
                                    daemon_notice =
                                        Some(format!("{label} failed: daemon returned no result"));
                                }
                                needs_render = true;
                            }
                        }
                    }
                },
            }
        }
        view_state.end_layout_batch(&theme);
        if reducer.pending_gate.is_some() && view_state.inspector.is_some() {
            view_state.inspector = None;
            daemon_notice = Some("inspector closed: a gate is pending; resolve it first".into());
            needs_render = true;
        }
        if reducer.pending_gate.is_some() {
            view_state.settings = None;
            pending_settings = None;
        }
        if reducer.pending_gate.is_some() && view_state.help.is_some() {
            view_state.close_help();
            daemon_notice = Some("help closed: a gate is pending; resolve it first".into());
            needs_render = true;
        }
        if reconnect_after_poll(
            &client,
            &mut reducer,
            &mut needs_render,
            reconnecting.is_some(),
            next_reconnect,
            std::time::Instant::now(),
        ) {
            let (context_request_interrupted, recovery_request_uncertain) =
                take_disconnect_pending_requests(
                    &mut pending_context_request,
                    &mut pending_recovery_request,
                );
            let report_request_interrupted = pending_report_request.take().is_some();
            if report_request_interrupted {
                if let Some(panel) = view_state.report_panel.as_mut() {
                    *panel = crate::report::ReportPanel::failed(
                        "report request interrupted; retry after reconnect",
                    );
                }
            }
            reducer.set_connected(false);
            pending_models_request = None;
            pending_sessions_request = None;
            pending_interrupt_request = None;
            pending_daemon_command = None;
            pending_switch_notice = None;
            view_state.session_switcher = None;
            let model_delivery_uncertain = pending_model_request.take().is_some();
            let queue_change_uncertain = pending_queue_change.take().is_some();
            if let Some(inspector) = view_state.inspector.as_mut() {
                inspector.busy = None;
                if context_request_interrupted
                    && matches!(inspector.context, crate::inspector::ContextReport::Loading)
                {
                    inspector.context = crate::inspector::ContextReport::Failed(
                        "context request interrupted; retry after reconnect".into(),
                    );
                }
            }
            view_state.model_picker = None;
            let steer_delivery_uncertain = pending_steer_request.take().is_some();
            daemon_notice = Some(if pending_gate_request.take().is_some() {
                "gate delivery uncertain; reconnecting without resending".into()
            } else if steer_delivery_uncertain {
                "steer-agent delivery uncertain; reconnecting without resending".into()
            } else if model_delivery_uncertain {
                "model delivery uncertain; reconnecting without resending".into()
            } else if queue_change_uncertain {
                "queue change delivery uncertain; reconnecting without resending".into()
            } else if recovery_request_uncertain {
                "recovery delivery uncertain; reconnecting without resending".into()
            } else if report_request_interrupted {
                "report request interrupted; reconnecting; retry after attach".into()
            } else if context_request_interrupted {
                "context request interrupted; reconnecting; retry after attach".into()
            } else {
                "disconnected; session outcome unchanged · reconnecting".into()
            });
            reconnecting = Some(client.begin_reconnect(&session_id, last_journal_n));
            needs_render = true;
        }
        let reattached = reconnecting.as_mut().and_then(ReconnectAttempt::try_result);
        if let Some(reattached) = reattached {
            // Only the completed attempt hands its client back to this loop.
            // Editing and rendering continue while connect/attach is pending.
            reconnecting = None;
            match reattached {
                Err(error) => {
                    reconnect_attempt = reconnect_attempt.saturating_add(1);
                    let delay = Duration::from_millis(
                        250_u64.saturating_mul(2_u64.saturating_pow(reconnect_attempt.min(5))),
                    );
                    next_reconnect = std::time::Instant::now() + delay;
                    reducer.set_connected(false);
                    daemon_notice = Some(format!(
                        "disconnected; reconnect {}: {}",
                        reconnect_attempt, error
                    ));
                    needs_render = true;
                }
                Ok((replacement, attach)) => {
                    client = replacement;
                    reconnect_attempt = 0;
                    if let Some(error) = attach.error {
                        daemon_notice = Some(format!("reconnect attach failed: {}", error.message));
                        reducer.set_connected(false);
                        client.disconnect();
                        next_reconnect =
                            std::time::Instant::now() + std::time::Duration::from_secs(1);
                    } else if let Some(result) = attach.result {
                        view_only = parse_attach_view_only(&result)
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                        python_protocol =
                            result.get("replay").is_none() && result.get("live_tail").is_none();
                        if let Some(cursor) =
                            reducer.apply_owned_attach_result(result, &mut view_state, &theme)?
                        {
                            last_journal_n = last_journal_n.max(cursor);
                        }
                        if python_protocol {
                            // Python attach has no replay cursor. Re-read its durable
                            // history after reconnect; the projector/reducer identities
                            // make already-rendered rows idempotent, while newly committed
                            // turns become visible without inventing live-tail IDs.
                            if let Some(cursor) = load_python_history(
                                &mut client,
                                &session_id,
                                &mut reducer,
                                &mut view_state,
                                &theme,
                            )
                            .await?
                            {
                                last_journal_n = last_journal_n.max(cursor);
                            }
                        }
                        daemon_notice = pending_chat_request
                            .take()
                            .map(|_| "delivery uncertain; reattached without resending".into())
                            .or_else(|| Some("reattached without resending gate decisions".into()));
                    }
                    // Rank 7: replayed history is not a live client-observed
                    // wait. Reset the tracker; the daemon's `running` fact
                    // (applied above) re-derives the class and live tool events
                    // rebuild the running count.
                    wait_tracker.reset(std::time::Instant::now());
                    needs_render = true;
                }
            }
        }
        // An explicit switch (switcher Enter/n or `/new`) runs here, between
        // frames: detach, then attach the target through the daemon's RPCs.
        if let Some(target) = pending_switch.take() {
            // Frames are drained before this block, so a gate or correlated
            // response can arrive after the switcher key set `pending_switch`.
            // Revalidate immediately before detach/attach; otherwise the old
            // session can be abandoned while the daemon is waiting on a new
            // decision, or an old response can cross into the replacement.
            if let Some(notice) = switch_blocked_notice(
                reducer.pending_gate.is_some(),
                PendingRequestFlags {
                    chat: pending_chat_request.is_some(),
                    gate: pending_gate_request.is_some(),
                    model: pending_model_request.is_some(),
                    context: pending_context_request.is_some(),
                    queue_change: pending_queue_change.is_some(),
                    recovery: pending_recovery_request.is_some(),
                    steer: pending_steer_request.is_some(),
                },
            ) {
                view_state.session_switcher = None;
                daemon_notice = Some(notice.into());
                needs_render = true;
                continue;
            }
            let (cols, rows) = terminal::size()?;
            let switcher = view_state.session_switcher.get_or_insert_with(|| {
                crate::session_switcher::SessionSwitcher::loading(Some(&session_id))
            });
            switcher.state = crate::session_switcher::SwitcherState::Busy(match target {
                crate::session_switcher::SwitchTarget::New => "creating",
                crate::session_switcher::SwitchTarget::Existing(_) => "attaching",
            });
            renderer.render(
                &mut stdout,
                crate::render::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability_profile,
                    input_buffer: &input_buffer,
                    connection_label: &reducer.connection_label,
                    notice: daemon_notice.as_deref(),
                    cols,
                    rows,
                    cursor_visible: false,
                },
            )?;
            match crate::session_switcher::switch_to(
                &mut client,
                &session_id,
                target,
                &cwd_text,
                &theme,
                cols,
                rows,
            )
            .await
            {
                Ok((next_id, attached)) => {
                    // Local presentation toggles survive; every daemon
                    // projection comes from the new attach.
                    let reasoning_view = view_state.reasoning_view();
                    let show_details = view_state.show_activity_details;
                    let verbosity = prefs.verbosity;
                    session_id = next_id;
                    reducer = attached.reducer;
                    view_state = attached.view_state;
                    view_state.set_glyph_tier(capability_profile.glyph, &theme);
                    view_state.session_id = Some(session_id.clone());
                    view_state.set_verbosity(verbosity, &theme);
                    restore_reasoning_display(
                        &mut view_state,
                        &theme,
                        reasoning_view,
                        !motion.deterministic(),
                        &folds_path,
                    );
                    if view_state.show_activity_details != show_details {
                        view_state.toggle_activity_details(&theme);
                    }
                    view_only = attached.view_only;
                    python_protocol = attached.python_protocol;
                    last_journal_n = attached.last_journal_n;
                    // Rank 7: a new session's wait state starts fresh.
                    wait_tracker.reset(std::time::Instant::now());
                    pending_models_request = None;
                    pending_sessions_request = None;
                    pending_interrupt_request = None;
                    pending_report_request = None;
                    find_input.finish(&mut input_buffer);
                    daemon_notice = Some(pending_switch_notice.take().unwrap_or_else(|| {
                        format!(
                            "attached to session {}",
                            crate::sessions::shortened_session_id(&session_id)
                        )
                    }));
                }
                Err(error) => {
                    // The detach may already have landed: let the reconnect
                    // path reattach the original session rather than guess.
                    view_state.session_switcher = None;
                    pending_sessions_request = None;
                    client.disconnect();
                    daemon_notice = Some(format!(
                        "session switch failed: {error}; reattaching current session"
                    ));
                }
            }
            needs_render = true;
        }
        // M3 Expressive rank 9 (signature moment #2): the turn-completion toast
        // lifecycle. Presentation-only — spawned from the reducer's live
        // terminal-edge signal, never from the wire or the projection. The
        // durable footer STOP badge carries the fact independently. Springs
        // start/retarget here (before tick) so the adaptive clock sees them.
        let toast_now = std::time::Instant::now();
        if let Some(toast) =
            spawn_turn_toast(&mut reducer, &view_state, &mut springs, motion, toast_now)
        {
            pending_interrupt_request = None;
            if matches!(
                daemon_notice.as_deref(),
                Some(STOP_REQUESTED_NOTICE | STOP_UNCONFIRMED_NOTICE)
            ) {
                daemon_notice =
                    Some(terminal_stop_notice(&toast.reason, view_state.generation).into());
                // This notice belongs to this terminal result. Keep the
                // existing outcome toast, then leave the clear text behind.
                last_notice_snapshot = daemon_notice.clone();
            }
            turn_toast = Some(toast);
            needs_render = true;
        }
        if can_interrupt_turn(view_state.generation)
            && matches!(
                daemon_notice.as_deref(),
                Some(STOP_CONFIRMED_NOTICE | STOP_ENDED_NOTICE)
            )
        {
            daemon_notice = None;
            needs_render = true;
        }
        if turn_toast.is_some() {
            // Event-driven dismiss (the ONLY dismiss path under deterministic
            // mode, so captures stay byte-stable): a new turn clears the stop
            // reason, a disconnect/gate-open/newer-notice wins the band. Live
            // mode also fades after the ~4000ms dwell.
            let newer_notice = daemon_notice.is_some() && daemon_notice != last_notice_snapshot;
            let dwell_elapsed = !motion.deterministic()
                && turn_toast.as_ref().is_some_and(|toast| {
                    toast_now.saturating_duration_since(toast.started) >= TURN_TOAST_DWELL
                });
            let dismiss = view_state.stop_reason.is_none()
                || reducer.connection_label != "connected"
                || view_state.gate_modal.is_some()
                || newer_notice
                || dwell_elapsed;
            if dismiss {
                if let Some(toast) = turn_toast.as_mut() {
                    if !toast.dismissing {
                        toast.dismissing = true;
                        // Retarget to 0 carrying the interrupted value+velocity
                        // so an in-flight pop-in never stalls at the handoff.
                        let value = springs.value("turn.toast", toast_now).unwrap_or(1.0);
                        let velocity = springs.velocity("turn.toast", toast_now).unwrap_or(0.0);
                        springs.start_with_velocity(
                            "turn.toast",
                            motion.scheme().effects_default(),
                            value,
                            0.0,
                            velocity,
                            toast_now,
                        );
                        needs_render = true;
                    }
                }
            }
        }
        if last_notice_snapshot != daemon_notice {
            last_notice_snapshot.clone_from(&daemon_notice);
        }
        // Remove the toast once its dismiss fade settles (deterministic mode
        // snaps to 0 instantly, so this clears the same frame).
        if turn_toast.as_ref().is_some_and(|toast| toast.dismissing)
            && springs
                .value("turn.toast", toast_now)
                .is_some_and(|value| value <= 0.0)
        {
            turn_toast = None;
            springs.remove("turn.toast");
            needs_render = true;
        }
        // The modal mirrors the reducer's pending gate; it never outlives it.
        let before = view_state.gate_modal.clone();
        crate::gate_modal::sync_with_scope(
            &mut view_state.gate_modal,
            reducer.pending_gate.as_ref(),
            reducer
                .pending_gate_scope
                .as_ref()
                .and_then(|scope| scope.key.as_deref()),
            reducer
                .pending_gate_scope
                .as_ref()
                .and_then(|scope| scope.label.as_deref()),
        );
        if let Some(modal) = view_state.gate_modal.as_mut() {
            modal.sending = pending_gate_request.is_some();
        }
        if view_state.gate_modal != before {
            needs_render = true;
        }
        // M3 Expressive rank 2: the gate scrim is the first spring-driven
        // surface — an effects spring (critically damped, never overshoots,
        // so the blend cannot flash) eases the transcript scrim 0 -> full on
        // gate appearance. Presentation-only: the modal itself still mirrors
        // the reducer's pending gate instantly, keys dispatch at t=0, and
        // deterministic mode snaps straight to the full scrim (legacy bytes).
        let motion_now = std::time::Instant::now();
        let gate_open = view_state.gate_modal.is_some();
        let gate_identity = view_state
            .gate_modal
            .as_ref()
            .map(|modal| (modal.gate.kind.clone(), modal.gate.gate_id.clone()));
        let scrim_target = if gate_open {
            f64::from(crate::render::FULL_SCRIM)
        } else {
            0.0
        };
        // Rank 8 (8b): the resolution exit is designed BEFORE the modal drop.
        // When the modal closes we read the PROJECTED record — never the
        // local action — and capture a ghost only for a CONFIRMED outcome.
        // `resolve_gate` updates that record BEFORE `set_pending_gate(None)`,
        // so this frame already sees the settled status. Uncertain / Running
        // (and a missing record) drop instantly: motion never lies.
        if let Some(closed) = before.as_ref() {
            if view_state.gate_modal.is_none() && motion.springs_enabled() {
                let entry_id =
                    crate::reducer::gate_entry_id(&closed.gate.kind, &closed.gate.gate_id);
                let status = view_state
                    .entries
                    .iter()
                    .find(|entry| entry.id == entry_id)
                    .and_then(|entry| entry.status.as_deref());
                let outcome = crate::tool_grouping::classify_status(status);
                gate_exit = crate::gate_modal::GateExit::capture(
                    closed,
                    view_state.terminal_width.into(),
                    view_state.terminal_height.into(),
                    capability_profile.glyph,
                    outcome,
                );
                if let Some(exit) = gate_exit.as_mut() {
                    gate_exit_started = Some(motion_now);
                    // The rail ink eases pending voice -> outcome tone. The key
                    // is the SAME shared source the renderer uses (raw theme
                    // colors, matching the LUT store), so the Ask ease starts on
                    // every tier where the pair survives — never silently skipped.
                    let pending_voice = crate::gate_modal::GateExit::pending_voice(
                        closed.gate.kind.clone(),
                        &theme,
                    );
                    if color_luts
                        .gate_voice(pending_voice, outcome.tone(&theme))
                        .is_some()
                    {
                        springs.start(
                            "gate.exit",
                            motion.scheme().effects_default(),
                            0.0,
                            1.0,
                            motion_now,
                        );
                    } else {
                        // No validated pair: the ghost paints the static
                        // outcome ink (never refuses a palette).
                        exit.voice_blend = 1.0;
                    }
                }
            }
        }
        // A new gate arriving during a ghost drops the ghost immediately:
        // the live gate is the truth, and two islands would lie.
        if gate_open {
            gate_exit = None;
            gate_exit_started = None;
            springs.remove("gate.exit");
        }
        if gate_exit.is_some() {
            needs_render = true;
        }
        // Rank 8 (8a.1): the entry slide starts on the SAME rising edge as
        // the scrim, so arrival reads as one gesture. Position only — the
        // island's content paints at full contrast from frame 0 and keys
        // dispatch at t=0. A different gate restarts the slide; a same-gate
        // update does not (the retarget is idempotent).
        gate_entry_springs(
            &mut springs,
            motion,
            gate_open,
            gate_identity.as_ref(),
            &mut gate_slide_owner,
            &mut gate_scrim_open,
            motion_now,
        );
        // Rank 8 (8a.2): cell-native press. The spring is a monotonic
        // effects pulse (never overshoots, never flashes); the paint reads
        // `pressed` = value >= 0.5, so the tell is a DISCRETE cell change
        // (corners squish, ask-row fill insets, keycap Press layer). The
        // release is the enhanced-protocol key-up when available, otherwise
        // the 180ms auto-release cap — legacy terminals never hold a squish.
        let gate_pressed_raw = gate_press_frame(
            &mut springs,
            motion,
            gate_open,
            gate_identity.as_ref(),
            &mut gate_press_owner,
            &mut gate_press_started,
            motion_now,
        );
        // The ghost: ease the rail voice (gate.exit, ~230ms) then hold ~120ms
        // after it settles, and drop. The total is a single bounded hold
        // (~350ms) from the resolution instant; deterministic mode never
        // creates one (the capture is gated on springs_enabled), so PTY
        // stage-1 `!modal_open` timing is byte-identical to legacy.
        if let Some(exit) = gate_exit.as_mut() {
            exit.voice_blend = springs.value("gate.exit", motion_now).unwrap_or(1.0);
        }
        if gate_exit.is_some()
            && gate_exit_started.is_some_and(|started| {
                motion_now.saturating_duration_since(started) >= GATE_EXIT_HOLD
            })
        {
            gate_exit = None;
            gate_exit_started = None;
            springs.remove("gate.exit");
            needs_render = true;
        }
        if gate_exit.is_some() {
            needs_render = true;
        }
        // M3 Expressive ranks 5/6: row crossfades are presentation-only. The
        // tracker READS the projected selections (never writes them), the
        // capability-gated hover hit and the pointer press, and retargets
        // effects springs in the shared registry (value + velocity carried
        // through interruptions). Deterministic policy snaps every blend.
        row_tracker.sync_selection(
            crate::color_anim::SurfaceId::Picker,
            view_state
                .model_picker
                .as_ref()
                .map(|picker| picker.selected),
            &mut springs,
            motion_now,
        );
        row_tracker.sync_selection(
            crate::color_anim::SurfaceId::Palette,
            view_state.palette.as_ref().map(|palette| palette.selected),
            &mut springs,
            motion_now,
        );
        row_tracker.sync_selection(
            crate::color_anim::SurfaceId::Inspector,
            view_state
                .inspector
                .as_ref()
                .filter(|inspector| inspector.tab == crate::inspector::InspectorTab::Queue)
                .map(|inspector| inspector.selected),
            &mut springs,
            motion_now,
        );
        row_tracker.sync_selection(
            crate::color_anim::SurfaceId::Switcher,
            view_state
                .session_switcher
                .as_ref()
                .filter(|switcher| !switcher.visible().is_empty())
                .map(|switcher| switcher.selected_position_clamped()),
            &mut springs,
            motion_now,
        );
        // Rank 8 (8a.4): the ask gate's focused option row crossfades over
        // the rank-5/6 selection LUT (highest rung -> secondary_container).
        // Keyboard-only: no hover ever targets it. Deterministic mode snaps
        // to the exact selection endpoints (byte-identical to static paint).
        row_tracker.sync_selection(
            crate::color_anim::SurfaceId::Gate,
            view_state.gate_modal.as_ref().and_then(|modal| {
                (modal.gate.kind == kepik_types::GateKind::Ask).then_some(modal.cursor)
            }),
            &mut springs,
            motion_now,
        );
        // Re-resolve the hover hit every loop against the CURRENT geometry:
        // a surface that closed under a resting pointer must fade its hover
        // out, not keep a stale row alive.
        let hover_hit = if hover_supported {
            last_pointer.and_then(|(x, y)| {
                crate::color_anim::hover_row_at(
                    &view_state,
                    view_state.terminal_width,
                    view_state.terminal_height,
                    x,
                    y,
                )
            })
        } else {
            None
        };
        needs_render |= row_tracker.sync_hover(hover_hit, &mut springs, motion_now);
        press_hit = press_hit.filter(|(surface, _)| match surface {
            crate::color_anim::SurfaceId::Picker => view_state.model_picker.is_some(),
            crate::color_anim::SurfaceId::Palette => view_state.palette.is_some(),
            crate::color_anim::SurfaceId::Inspector => view_state.inspector.is_some(),
            crate::color_anim::SurfaceId::Switcher => view_state.session_switcher.is_some(),
            // The gate is keyboard-only (hover_row_at never returns it), so
            // no pointer press can belong to it.
            crate::color_anim::SurfaceId::Gate => false,
        });
        row_tracker.sync_press(press_hit, &mut springs, motion_now);
        row_tracker.sync_drag(is_dragging_scrollbar, &mut springs, motion_now);
        let springs_active = springs.tick(motion_now);
        // In-flight crossfades keep the frame clock painting (presentation
        // only; deterministic mode never has an in-flight spring, so PTY
        // capture cadence is unchanged).
        if springs_active {
            needs_render = true;
        }
        let scrim_raw = springs
            .value("gate.scrim", motion_now)
            .unwrap_or(scrim_target);
        // Bytes-per-frame budget: while the fade is in flight and the last
        // frame blew the byte budget, coarsen the full-region blend to <= 6
        // discrete steps (endpoints exact). Settled frames never coarsen.
        let scrim_value = if springs_active && frame_budget.over_bytes(renderer.last_frame_bytes())
        {
            frame_budget.coarsen(scrim_raw, 0.0, f64::from(crate::render::FULL_SCRIM), true)
        } else {
            scrim_raw
        };
        renderer.set_scrim_strength(scrim_value.round() as u16);
        let (cols, rows) = terminal::size()?;
        if cols != view_state.terminal_width || rows != view_state.terminal_height {
            view_state.resize(cols, rows, &theme);
            renderer.resize(cols, rows);
            needs_render = true;
        }
        // Rank 5/6: snapshot this frame's row animation. Deterministic /
        // motion-off policy snaps every blend, so the snapshot equals the
        // exact static targets (byte-identical to the static paint). Over
        // the byte budget, in-flight blends coarsen to <= 6 LUT levels.
        let row_motion = row_tracker.snapshot(
            &theme,
            &color_luts,
            &springs,
            &frame_budget,
            frame_budget.over_bytes(renderer.last_frame_bytes()),
            motion_now,
        );
        // Rank 8 (8a.4): the ask focus fill crossfades over the rank-5/6 effects
        // spring; the rail and bold weight land at t=0.
        let ask_focus = view_state.gate_modal.as_ref().and_then(|modal| {
            if modal.gate.kind != kepik_types::GateKind::Ask {
                return None;
            }
            row_motion.row(crate::color_anim::SurfaceId::Gate, modal.cursor)
        });
        renderer.set_row_motion(row_motion);
        // M3 Expressive rank 8 (gate hero): assemble this frame's
        // presentation-only facts. Deterministic / motion-off policy has no
        // in-flight spring, so the offset is 0, the press never starts, and
        // the ghost is never created — the painted bytes are the legacy
        // static paint plus the DELIBERATE static button-emphasis roles.
        let gate_presentation = crate::gate_modal::GatePresentation {
            // Position only: the island translates; its content never fades.
            offset_rows: springs
                .value("gate.slide", motion_now)
                .unwrap_or(0.0)
                .round() as usize,
            // Cell-native press: a discrete cell change at the spring's
            // halfway point, never an eased sub-cell bounce.
            pressed: gate_open && gate_pressed_raw >= 0.5,
            pressed_key: if gate_open && gate_pressed_raw >= 0.5 {
                gate_press_key
            } else {
                None
            },
            pressed_fill: gate_press_key.and_then(|role| {
                let chips = color_luts.gate_chips();
                let fill = match role {
                    crate::gate_modal::PressKind::Allow => chips.allow_key.fill,
                    crate::gate_modal::PressKind::Default => chips.default_key.fill,
                    crate::gate_modal::PressKind::Ask => chips.ask_key.fill,
                    crate::gate_modal::PressKind::Esc => return None,
                };
                color_luts.gate_press(fill)
            }),
            ask_focus,
            chips: Some(color_luts.gate_chips()),
        };
        renderer.set_gate_presentation(gate_presentation);
        renderer.set_gate_exit(gate_exit.clone());
        // The pop-in eases fill and ink; once settled the band stays on the
        // static inverse pair. Deterministic mode snaps directly to that pair.
        renderer.set_turn_toast(
            turn_toast
                .as_ref()
                .map(|toast| toast.paint(&springs, toast_now)),
        );
        // M3 Expressive rank 7 (wait-class policy): the TURN lane's spinner and
        // words track the REAL daemon wait class, derived presentation-only
        // from projected facts (never in the reducer, never on the wire). The
        // spinner is a discrete glyph loop — NOT a spring — and advances only
        // for live machine waits on a connected link, so it HALTS on resolve
        // and disconnect (motion never lies). Every class transition starts the
        // wait fresh (phase 0). Deterministic / reduced-motion / motion-off
        // freeze the cadence; the static glyph+word still carries the state.
        // Content is never gated.
        let wait_now = std::time::Instant::now();
        let link_connected = reducer.connection_label == "connected";
        // The running-tool count is the projected Running activity rows — the
        // SAME source the transcript paints — so the TURN word never drifts,
        // including after an attach replay (the reducer folds it into the
        // projection). Only live turns consult it (gate/offline/idle outrank
        // tools). The count follows ledger mutations even inside a replay batch.
        let running_tools = if matches!(
            view_state.generation,
            crate::state::GenerationState::Waiting | crate::state::GenerationState::Generating
        ) {
            crate::wait::projected_running_tools(&view_state)
        } else {
            0
        };
        let (wait_class, wait_changed) = wait_tracker.derive(
            view_state.generation,
            view_state.gate_modal.as_ref(),
            link_connected,
            running_tools,
            wait_now,
        );
        if wait_changed {
            view_state.spinner_phase = 0;
            animation_tick = wait_now;
            needs_render = true;
        }
        if let Some(cadence) = motion.spinner_cadence() {
            if wait_class.is_live_machine_wait()
                && link_connected
                && animation_tick.elapsed() >= cadence
            {
                animation_tick = wait_now;
                view_state.advance_spinner();
                needs_render = true;
            }
        }
        // Honest client-observed facts (additive, priority 5). Time-dependent,
        // so they are OMITTED entirely under deterministic mode (byte
        // stability); reduced-motion keeps them (facts, not motion). No
        // streamed-token count is ever invented: the daemon sends no such fact
        // mid-turn and local estimation is forbidden (state.rs usage contract).
        let spinner_live = motion.spinner_cadence().is_some()
            && wait_class.is_live_machine_wait()
            && link_connected;
        let facts_live =
            link_connected && wait_class.is_live_machine_wait() && !motion.deterministic();
        let wait_elapsed = facts_live.then(|| wait_tracker.elapsed(wait_now)).flatten();
        let wait_stalled = facts_live.then(|| wait_tracker.stalled(wait_now)).flatten();
        // One derivation, two readers: the renderer paints the lane from these
        // facts and the Info tab re-homes the wait/stall rows from the same
        // snapshot (D4). Assigned fresh every frame before either reads it.
        let facts = crate::wait::WaitFacts {
            running_tools,
            spinner_live,
            elapsed: wait_elapsed,
            stalled: wait_stalled,
        };
        frame_wait_facts = Some(facts);
        renderer.set_wait_facts(facts);
        // The 1Hz fact tick repaints only when a whole-second fact changes.
        let wait_fact_key = (
            wait_elapsed.map(|duration| duration.as_secs()),
            wait_stalled.map(|duration| duration.as_secs()),
        );
        if wait_fact_key != last_wait_fact_key {
            last_wait_fact_key = wait_fact_key;
            needs_render = true;
        }
        // w29 (Top 1 + Top 2): the live tool card owns its own clock. The
        // transcript's running cards paint the discrete 2 Hz spinner and the
        // honest client-observed elapsed seconds directly in the card; the
        // layout re-lays out only when the painted rows actually change, so
        // the loop repaints on real ticks (a 500ms phase or a whole-second
        // boundary) instead of every iteration. Deterministic mode passes no
        // timing at all, keeping captures byte-identical; reduced motion and
        // motion-off freeze the glyph while the whole-second fact (not motion)
        // keeps advancing.
        if view_state.show_pending_reasoning(&theme) {
            needs_render = true;
        }
        if view_state.sync_timed_tool_cards(
            &reducer,
            &theme,
            wait_now,
            motion.ambient_motion(),
            motion.deterministic(),
        ) {
            needs_render = true;
        }
        // The palette follows the composer: any edit path (typing, paste,
        // undo, history) that leaves `/command` territory closes it.
        if let Some(palette) = view_state.palette.as_mut() {
            if find_input.is_active()
                || reducer.pending_gate.is_some()
                || !palette.sync(input_buffer.as_str())
            {
                view_state.palette = None;
                needs_render = true;
            }
        }
        let mut batch_until = None;
        if needs_render {
            // Rank 2 paint budget: a frame that paints over 8ms drops the
            // adaptive clock to the 30fps tier so animation never starves
            // the renderer.
            let paint_start = std::time::Instant::now();
            renderer.render(
                &mut stdout,
                crate::render::Frame {
                    view_state: &view_state,
                    theme: &theme,
                    capability: &capability_profile,
                    input_buffer: &input_buffer,
                    connection_label: &reducer.connection_label,
                    notice: daemon_notice.as_deref(),
                    cols,
                    rows,
                    cursor_visible: view_state.settings.is_none()
                        && view_state.help.is_none()
                        && view_state.model_picker.is_none()
                        && view_state.gate_modal.is_none()
                        && view_state.session_switcher.is_none()
                        && view_state
                            .inspector
                            .as_ref()
                            .is_none_or(|inspector| inspector.editing.is_some()),
                },
            )?;
            paint_over_budget = paint_start.elapsed() > frame_budget.paint();
            if ends_in_text && terminal_events.is_some() && !motion.deterministic() {
                batch_until = Some(
                    paint_start + frame_clock.next_tick(false, true, false, paint_over_budget),
                );
            }
            needs_render = false;

            // h110: Emit BEL (\x07) when reducer signals a terminal bell event
            // and the user's prefs enable it. The bell crosses SSH and recalls
            // a user who switched away mid-turn or while a gate is pending.
            // M3 Expressive rank 9: the bell is an ACCESSIBILITY alert, not
            // motion — it still rings under reduced-motion and motion-off when
            // prefs.bell. Deterministic mode suppresses the BEL BYTE only (the
            // evidence captures are visual; an audible side-effect would
            // perturb byte baselines); the flags still set/clear so the reducer
            // unit tests and the consumption contract are unchanged.
            if consume_bell_edge(&mut reducer, prefs.bell, motion.deterministic()) {
                let _ = std::io::Write::write_all(&mut stdout, b"\x07");
                let _ = std::io::Write::flush(&mut stdout);
            }
        }

        // M3 Expressive rank 2: adaptive frame clock + drain-before-paint.
        // The live event pump and daemon both wake immediately. Only active
        // springs need a frame cadence between incoming events. Deterministic
        // mode keeps the synchronous 50 ms poll used for evidence captures.
        // Once any event arrives, ALL pending events are drained with
        // poll(0) — hover moves coalesced to the latest position — before
        // the next paint, and the loop never blocks while the queue holds
        // work. The first delta paints immediately. Consecutive deltas can
        // share a display interval. Input, gates and completions end it early.
        if event_queue.is_empty()
            && (motion.deterministic() || batch_until.is_some() || !client.has_pending_frames())
        {
            let stream_live = matches!(
                view_state.generation,
                crate::GenerationState::Waiting | crate::GenerationState::Generating
            );
            let tick =
                frame_clock.next_tick(springs_active, stream_live, spinner_live, paint_over_budget);
            let tick = input_wait(
                tick,
                terminal_events.is_none()
                    || springs_active
                    || gate_exit.is_some()
                    || gate_press_started.is_some()
                    || !client.is_connected()
                    || reconnecting.is_some()
                    || pending_theme_reload.is_some()
                    || pending_steer_request.is_some(),
                std::time::Instant::now(),
                [
                    motion
                        .spinner_cadence()
                        .filter(|_| spinner_live)
                        .map(|period| animation_tick + period),
                    wait_tracker.next_change(wait_now),
                    view_state.next_tool_change,
                    turn_toast
                        .as_ref()
                        .filter(|toast| !toast.dismissing)
                        .map(|toast| toast.started + TURN_TOAST_DWELL),
                ],
            );
            let mut ingest_event = |raw: io::Result<Event>| -> io::Result<()> {
                let event = match raw? {
                    Event::Key(key) => Some(Event::Key(crate::keys::normalize(
                        key,
                        crate::keys::enhanced(),
                    ))),
                    Event::Osc(body) => {
                        if let Some(mode) =
                            background_detection.reply(&body, std::time::Instant::now())
                        {
                            daemon_notice = Some(
                                request_theme_reload(
                                    &mut pending_theme_reload,
                                    ThemeCommand::Detected(mode),
                                    theme.mode,
                                )
                                .into(),
                            );
                            needs_render = true;
                        }
                        None
                    }
                    other => Some(other),
                };
                if let Some(event) = event {
                    push_coalesced(&mut event_queue, event);
                }
                Ok(())
            };
            if let Some(pump) = terminal_events.as_mut() {
                tokio::select! {
                    biased;
                    maybe_ev = pump.rx.recv() => {
                        let first = maybe_ev.ok_or_else(|| io::Error::other("terminal input stopped"))?;
                        ingest_event(first)?;
                        while let Ok(ev) = pump.rx.try_recv() {
                            ingest_event(ev)?;
                        }
                    }
                    () = client.wait_for_batch(&session_id, batch_until) => {
                        // Preserve terminal FIFO when both terminal input and a
                        // daemon frame became ready together.
                        while let Ok(ev) = pump.rx.try_recv() {
                            ingest_event(ev)?;
                        }
                    }
                    () = tokio::time::sleep(tick) => {
                        while let Ok(ev) = pump.rx.try_recv() {
                            ingest_event(ev)?;
                        }
                    }
                }
            } else if event::poll(tick)? {
                loop {
                    ingest_event(event::read())?;
                    if !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
            }
        }
        if let Some(event) = event_queue.pop_front() {
            // A plain move never edits the draft or changes scroll position.
            // Keep the pointer even over the transcript: a panel can open
            // underneath it. The next hover hit decides whether to repaint.
            if let Event::Mouse(mouse) = &event {
                if mouse.kind == MouseEventKind::Moved {
                    if view_state.settings.is_none() {
                        last_pointer = Some((mouse.column, mouse.row));
                    }
                    continue;
                }
            }
            if let Some(mut settings) = view_state.settings.take() {
                use crate::settings::Action;
                let action = settings.event(
                    &event,
                    view_state.terminal_width,
                    view_state.terminal_height,
                );
                needs_render = true;
                match action {
                    Action::Close => {
                        pending_settings = None;
                        continue;
                    }
                    Action::Save(next) => {
                        if crate::prefs::save(&next).is_err() {
                            settings.message =
                                "Could not save preferences. Current values kept.".into();
                        } else {
                            if next.theme_mode != prefs.theme_mode {
                                background_detection.cancel();
                                pending_theme_reload = None;
                                request_theme_reload(
                                    &mut pending_theme_reload,
                                    ThemeCommand::Detected(
                                        crate::theme::ThemeMode::from_preference(next.theme_mode),
                                    ),
                                    theme.mode,
                                );
                            }
                            view_state.set_reasoning_view(next.reasoning(), &theme);
                            if next.details_shown != view_state.show_activity_details {
                                view_state.toggle_activity_details(&theme);
                            }
                            view_state.set_verbosity(next.verbosity, &theme);
                            motion = motion.with_reduced_motion_preference(next.reduced_motion);
                            springs.set_policy(motion);
                            frame_clock.set_policy(motion);
                            view_state.spinner_phase = 0;
                            animation_tick = std::time::Instant::now();
                            prefs = next;
                            settings.prefs = prefs.clone();
                            settings.message = "Saved".into();
                        }
                    }
                    Action::Effort(level) => {
                        pending_settings = settings.send_effort(
                            &mut client,
                            &session_id,
                            view_state.model.as_deref(),
                            Some(level),
                        );
                        pending_preference_change.clone_from(&pending_settings);
                    }
                    Action::Request(mut request) => {
                        let preference = request["op"] == "set_model_override";
                        if preference {
                            request["session_id"] = json!(session_id);
                        }
                        if request["op"] == "start"
                            && (can_interrupt_turn(view_state.generation)
                                || pending_chat_request.is_some()
                                || !input_buffer.is_empty())
                        {
                            settings.message =
                                "Finish this turn and clear the draft before switching.".into();
                        } else {
                            pending_settings = settings.send(&mut client, request, &cwd_text);
                            if preference {
                                pending_preference_change.clone_from(&pending_settings);
                            }
                        }
                    }
                    Action::None => {}
                }
                view_state.settings = Some(settings);
                continue;
            }
            if (matches!(event,Event::Key(k) if k.code==KeyCode::F(2) && k.kind==KeyEventKind::Press)
                || crate::settings::Settings::status_click(&event, &view_state))
                && !view_state.modal_open()
                && reducer.pending_gate.is_none()
                && !find_input.is_active()
            {
                let mut settings = crate::settings::Settings::from_view(&prefs, &view_state, false);
                if std::env::var_os("KEPIK_UI_CONTROL").is_some() {
                    pending_settings =
                        settings.send(&mut client, json!({"op":"status"}), &cwd_text);
                }
                view_state.settings = Some(settings);
                needs_render = true;
                continue;
            }
            let action = match event {
                Event::Key(key) => route_app_key(
                    key,
                    &view_state,
                    find_input.is_active(),
                    reducer.pending_gate.is_some(),
                ),
                _ => InputAction::Ignore,
            };
            match (action, event) {
                // Editors keep caret keys. Draft arrows can recall history.
                (InputAction::Key(key), _)
                    if view_state.modal_open()
                        && Scroll::key(key.code).is_some_and(|motion| {
                            scroll::dispatch(&mut view_state, motion, gate_exit.is_some())
                        }) =>
                {
                    needs_render = true;
                }
                (InputAction::JumpEnd, _) => {
                    // Keep local navigation out of find, gate, and model-picker
                    // modes; Ctrl-End must never edit the composer or send RPC.
                    if !view_state.modal_open()
                        && !find_input.is_active()
                        && reducer.pending_gate.is_none()
                    {
                        scroll::dispatch(
                            &mut view_state,
                            Scroll::Key(PickerNavigation::End),
                            gate_exit.is_some(),
                        );
                        needs_render = true;
                    }
                }
                (InputAction::Help, _) => {
                    if reducer.pending_gate.is_some() {
                        daemon_notice = Some(
                            "cannot open help while a gate is pending; resolve it first".into(),
                        );
                    } else if view_state.help.is_some() {
                        // Ctrl-H toggles: a second press closes the surface.
                        view_state.close_help();
                        daemon_notice = None;
                    } else {
                        // Ctrl-H preserves the exact composer draft and cursor.
                        // A picker cannot retain input focus behind this view.
                        view_state.model_picker = None;
                        pending_models_request = None;
                        view_state.open_help("");
                        daemon_notice = None;
                    }
                    needs_render = true;
                }
                (InputAction::ToggleThinking, _) => {
                    // A picker owns the input surface. Close it before replacing
                    // its only visible instruction, otherwise printable keys
                    // are silently swallowed by a hidden modal.
                    view_state.model_picker = None;
                    // Presentation-only; no gate, find, or transport state changes.
                    daemon_notice = Some(toggle_thinking(
                        &mut view_state,
                        &theme,
                        &mut prefs,
                        &folds_path,
                    ));
                    needs_render = true;
                }
                (InputAction::ToggleNearestThinking, _) => {
                    // Behind an open surface the card would change unseen.
                    if !view_state.modal_open() {
                        daemon_notice =
                            toggle_nearest_thinking(&mut view_state, &theme, &folds_path)
                                .or(daemon_notice);
                        needs_render = true;
                    }
                }
                (InputAction::ToggleActivityDetails, _) => {
                    // Presentation-only; retain the full ledger and do not
                    // issue any daemon request.
                    view_state.toggle_activity_details(&theme);
                    daemon_notice = Some(if view_state.show_activity_details {
                        "details: successful activity bodies shown; Ctrl-E collapses routine output"
                            .into()
                    } else {
                        "details: routine successes collapsed; failures stay visible; Ctrl-E expands".into()
                    });
                    needs_render = true;
                }
                (InputAction::ClearDraft, _) => {
                    edit_history.clear_draft(&mut input_buffer);
                    prompt_history.editing();
                    view_state.palette = None;
                    needs_render = true;
                }
                (InputAction::Interrupt, _) => {
                    if !can_interrupt_turn(view_state.generation) {
                        daemon_notice = Some(STOP_IDLE_NOTICE.into());
                    } else if let Some(notice) =
                        blocked_mutation_notice(view_only, steer_supported, "interrupt")
                    {
                        daemon_notice = Some(notice.into());
                    } else {
                        daemon_notice = Some(
                            match client
                                .send_request("interrupt", json!({"session_id": session_id}))
                            {
                                Ok(request_id) => {
                                    pending_interrupt_request = Some(request_id);
                                    STOP_REQUESTED_NOTICE
                                }
                                Err(_) => "Stop delivery uncertain; reconnect to verify",
                            }
                            .into(),
                        );
                    }
                    needs_render = true;
                }
                (InputAction::Find | InputAction::Newline, _)
                    if view_state.model_picker.is_some() => {}
                (InputAction::Find, _) => {
                    let query = view_state.find_query().unwrap_or_default().to_owned();
                    daemon_notice = Some(
                        enter_find_mode(
                            &mut find_input,
                            &mut input_buffer,
                            &mut view_state,
                            &query,
                        )
                        .to_owned(),
                    );
                    needs_render = true;
                }
                (InputAction::EndFind { clear }, _) => {
                    find_input.finish(&mut input_buffer);
                    if clear {
                        view_state.clear_find();
                        daemon_notice = Some("find: cleared".to_owned());
                    } else {
                        daemon_notice = Some(find_notice(&view_state));
                    }
                    needs_render = true;
                }
                (InputAction::Detach, _) => {
                    // Detach is best effort, but give the ordered writer a
                    // short chance to put it on the wire before the client
                    // is dropped. Never retry: the daemon may already have
                    // received it when the deadline wins.
                    let _ = tokio::time::timeout(
                        Duration::from_millis(100),
                        client.request(
                            "detach",
                            json!({"session_id": session_id, "session": session_id}),
                        ),
                    )
                    .await;
                    break Ok(());
                }
                (InputAction::BlockedDetach, _) => {
                    daemon_notice =
                        Some("pending gate is still open; resolve it before detaching".into());
                    needs_render = true;
                }
                (InputAction::Newline, _) => {
                    edit_history.insert_str(&mut input_buffer, "\n");
                    prompt_history.editing();
                    if find_input.is_active() {
                        view_state.set_find_query(input_buffer.as_str());
                        daemon_notice = Some(find_notice(&view_state));
                    }
                    needs_render = true;
                }
                (InputAction::Tasks, _) if reducer.pending_gate.is_none() => {
                    crate::inspector::toggle_tab(
                        &mut view_state.inspector,
                        crate::inspector::InspectorTab::Tasks,
                    );
                    needs_render = true;
                }
                (InputAction::Review, _) if reducer.pending_gate.is_none() => {
                    crate::inspector::toggle_tab(
                        &mut view_state.inspector,
                        crate::inspector::InspectorTab::Review,
                    );
                    needs_render = true;
                }
                (InputAction::Debug, _) if reducer.pending_gate.is_none() => {
                    let mut rows = crate::inspector::info_detail_rows(&view_state);
                    // Marty UX wave D4: the facts the slim status lane no
                    // longer paints are re-homed here, so nothing the operator
                    // could read off the old bar was lost.
                    rows.extend(crate::chrome::info_status_rows(
                        &view_state,
                        &reducer.connection_label,
                        &theme,
                        capability_profile.glyph,
                        &frame_wait_facts.unwrap_or_default(),
                    ));
                    rows.extend(crate::inspector::debug_rows(&debug_notice(
                        &reducer.connection_label,
                        view_state.generation,
                        view_state.entries.len(),
                        view_state.tasks.len(),
                        reducer.queue.len(),
                        view_state.wrapped_lines.len(),
                        view_state.viewport_height,
                        view_state.max_scroll_offset,
                        view_state.find_hit_count(),
                        view_state.focus_mode,
                        reducer.pending_gate.is_some(),
                        pending_model_request.is_some(),
                        pending_context_request.is_some(),
                        pending_chat_request.is_some(),
                        reconnect_attempt,
                        daemon_notice.as_deref(),
                    )));
                    crate::inspector::toggle_tab(
                        &mut view_state.inspector,
                        crate::inspector::InspectorTab::Debug,
                    );
                    if let Some(inspector) = view_state.inspector.as_mut() {
                        inspector.debug = rows;
                    }
                    needs_render = true;
                }
                (InputAction::Tasks | InputAction::Review | InputAction::Debug, _) => {
                    daemon_notice =
                        Some("cannot open the inspector while a gate is pending".into());
                    needs_render = true;
                }
                (InputAction::Context, _) => {
                    if reducer.pending_gate.is_none() {
                        crate::inspector::open_tab(
                            &mut view_state.inspector,
                            crate::inspector::InspectorTab::Context,
                        );
                    }
                    let already_pending = pending_context_request.is_some();
                    daemon_notice = Some(dispatch_context_request(
                        &mut pending_context_request,
                        || {
                            client.send_request(
                                "context",
                                json!({"session_id": session_id, "session": session_id}),
                            )
                        },
                    ));
                    if let Some(inspector) = view_state.inspector.as_mut() {
                        if pending_context_request.is_some() {
                            if !already_pending {
                                inspector.context = crate::inspector::ContextReport::Loading;
                            }
                            // The island shows the request state itself.
                            daemon_notice = None;
                        } else if let Some(reason) = daemon_notice.clone() {
                            inspector.context = crate::inspector::ContextReport::Failed(reason);
                        }
                    }
                    needs_render = true;
                }
                (InputAction::Report, _) => {
                    // One action, no typing: the daemon builds the draft and
                    // this client only presents its URL. `/report` runs this
                    // exact dispatch, so the shortcut is never required.
                    let blocked = crate::report::report_blocked_notice(
                        view_state.modal_open(),
                        reducer.pending_gate.is_some(),
                        find_input.is_active(),
                    );
                    if let Some(notice) = crate::report::dispatch_report_action(
                        &mut view_state.report_panel,
                        &mut pending_report_request,
                        &session_id,
                        blocked,
                        |method, params| client.send_request(method, params),
                    ) {
                        daemon_notice = Some(notice.into());
                    }
                    needs_render = true;
                }
                (InputAction::HistoryOlder, _) => {
                    // The PythonHistoryProjector intentionally only accepts
                    // chronological pages. Requesting an older page here would
                    // require prepending events and corrupting synthetic turn
                    // identity, so do not issue an RPC or mutate local state.
                    daemon_notice = Some(HISTORY_MORE_NOTICE.into());
                    needs_render = true;
                }
                (InputAction::Models, _) => {
                    daemon_notice = dispatch_models_action(
                        &mut view_state.model_picker,
                        &mut pending_models_request,
                        view_state.model.as_deref(),
                        || client.send_request("models", json!({"session_id":session_id})),
                    );
                    needs_render = true;
                }
                (InputAction::Undo, _) => {
                    if !find_input.is_active()
                        && view_state.model_picker.is_none()
                        && reducer.pending_gate.is_none()
                    {
                        edit_history.undo(&mut input_buffer);
                        prompt_history.editing();
                        needs_render = true;
                    }
                }
                (InputAction::Redo, _) => {
                    if !find_input.is_active()
                        && view_state.model_picker.is_none()
                        && reducer.pending_gate.is_none()
                    {
                        edit_history.redo(&mut input_buffer);
                        prompt_history.editing();
                        needs_render = true;
                    }
                }
                (InputAction::Key(key), _) if view_state.gate_modal.is_some() => {
                    let outcome = view_state
                        .gate_modal
                        .as_mut()
                        .map(|modal| crate::gate_modal::handle_key(modal, key));
                    // Rank 8 (8a.2): a DECISION key starts the cell-native
                    // press pulse. Navigation and free-text typing never
                    // animate — input latency is sacred. Deterministic /
                    // motion-off policy never starts one (the paint is static
                    // and the corners stay rounded).
                    if motion.springs_enabled() {
                        if let Some(role) = outcome
                            .as_ref()
                            .and_then(|outcome| crate::gate_modal::press_kind_for(key, outcome))
                        {
                            gate_press_key = Some(role);
                            gate_press_started = Some(std::time::Instant::now());
                            gate_press_owner = view_state
                                .gate_modal
                                .as_ref()
                                .map(|modal| (modal.gate.kind.clone(), modal.gate.gate_id.clone()));
                            springs.start(
                                "gate.press",
                                motion.scheme().effects_fast(),
                                0.0,
                                1.0,
                                std::time::Instant::now(),
                            );
                        }
                    }
                    match outcome {
                        Some(crate::gate_modal::GateKey::Send(action)) => {
                            if let Some(gate) = reducer.pending_gate.clone() {
                                let method = match gate.kind {
                                    kepik_types::GateKind::Approval => "approve",
                                    kepik_types::GateKind::Ask => "answer",
                                };
                                daemon_notice = Some(
                                    if let Some(notice) =
                                        blocked_mutation_notice(view_only, steer_supported, method)
                                    {
                                        notice.into()
                                    } else {
                                        gate_send_notice(enqueue_pending_gate_send(
                                            &mut pending_gate_request,
                                            &gate,
                                            reducer.pending_gate_generation(),
                                            action,
                                            python_protocol,
                                            |method, payload| client.send_request(method, payload),
                                        ))
                                    },
                                );
                            }
                        }
                        Some(crate::gate_modal::GateKey::Notice(_notice)) => {
                            // Gate-local feedback is stored on the modal and
                            // painted on the notice band while the gate owns
                            // the screen; it must not outlive the gate as a
                            // stale daemon notice.
                        }
                        _ => {}
                    }
                    needs_render = true;
                }
                (InputAction::Key(key), _) if view_state.report_panel.is_some() => {
                    // The panel is informational and dismissible; it owns no
                    // daemon decision. Esc closes it, and the URL can be longer
                    // than the frame, so Up/Down/PgUp/PgDn scroll it.
                    if key.code == KeyCode::Esc && key.modifiers.is_empty() {
                        view_state.report_panel = None;
                        needs_render = true;
                    } else {
                        let (cols, rows) = (view_state.terminal_width, view_state.terminal_height);
                        let mut scrolled = false;
                        if let Some(panel) = view_state.report_panel.as_mut() {
                            match key.code {
                                KeyCode::Up if key.modifiers.is_empty() => {
                                    panel.scroll = panel.scroll.saturating_sub(1);
                                    scrolled = true;
                                }
                                KeyCode::Down if key.modifiers.is_empty() => {
                                    panel.scroll = panel.scroll.saturating_add(1);
                                    scrolled = true;
                                }
                                KeyCode::PageUp if key.modifiers.is_empty() => {
                                    let page = crate::report::page_rows(
                                        panel,
                                        usize::from(cols),
                                        usize::from(rows),
                                        &theme,
                                    );
                                    panel.scroll = panel.scroll.saturating_sub(page);
                                    scrolled = true;
                                }
                                KeyCode::PageDown if key.modifiers.is_empty() => {
                                    let page = crate::report::page_rows(
                                        panel,
                                        usize::from(cols),
                                        usize::from(rows),
                                        &theme,
                                    );
                                    panel.scroll = panel.scroll.saturating_add(page);
                                    scrolled = true;
                                }
                                _ => {}
                            }
                            if scrolled {
                                let max = crate::report::max_scroll(
                                    panel,
                                    usize::from(cols),
                                    usize::from(rows),
                                    &theme,
                                );
                                panel.scroll = panel.scroll.min(max);
                            }
                        }
                        needs_render |= scrolled;
                    }
                }
                (InputAction::Key(key), _) if view_state.session_switcher.is_some() => {
                    let outcome = view_state
                        .session_switcher
                        .as_mut()
                        .map(|switcher| crate::session_switcher::handle_key(switcher, key));
                    let target = match outcome {
                        Some(crate::session_switcher::SwitcherKey::Attach(id)) => {
                            Some(crate::session_switcher::SwitchTarget::Existing(id))
                        }
                        Some(crate::session_switcher::SwitcherKey::New) => {
                            Some(crate::session_switcher::SwitchTarget::New)
                        }
                        Some(crate::session_switcher::SwitcherKey::Close) => {
                            view_state.session_switcher = None;
                            pending_sessions_request = None;
                            daemon_notice = Some("session switcher closed; still attached".into());
                            None
                        }
                        Some(crate::session_switcher::SwitcherKey::Notice(notice)) => {
                            daemon_notice = Some(notice.into());
                            None
                        }
                        _ => None,
                    };
                    if let Some(target) = target {
                        // Never leave a session with an unacknowledged
                        // delivery or a gate the daemon is waiting on.
                        let blocked = switch_blocked_notice(
                            reducer.pending_gate.is_some(),
                            PendingRequestFlags {
                                chat: pending_chat_request.is_some(),
                                gate: pending_gate_request.is_some(),
                                model: pending_model_request.is_some(),
                                context: pending_context_request.is_some(),
                                queue_change: pending_queue_change.is_some(),
                                recovery: pending_recovery_request.is_some(),
                                steer: pending_steer_request.is_some(),
                            },
                        );
                        if let Some(notice) = blocked {
                            daemon_notice = Some(notice.into());
                        } else {
                            pending_switch = Some(target);
                        }
                    }
                    needs_render = true;
                }
                (InputAction::Key(key), _) if view_state.help.is_some() => {
                    match key.code {
                        // Esc peels one layer: clear the filter first, close
                        // the surface only when no query remains.
                        KeyCode::Esc => {
                            view_state.help_escape();
                            daemon_notice = None;
                        }
                        KeyCode::Backspace => view_state.help_backspace(),
                        KeyCode::Char(character)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            view_state.help_push_char(character);
                        }
                        _ => {}
                    }
                    needs_render = true;
                }
                (InputAction::Key(key), _)
                    if view_state.model_picker.is_some() && reducer.pending_gate.is_none() =>
                {
                    let mut close = false;
                    if let Some(picker) = view_state.model_picker.as_mut() {
                        match key.code {
                            KeyCode::Backspace => picker.backspace_query(),
                            KeyCode::Esc => {
                                // Esc peels one layer: clear a filter first,
                                // close only when no query remains.
                                if picker.is_filtering() {
                                    picker.clear_query();
                                } else {
                                    close = true;
                                }
                            }
                            KeyCode::Enter => {
                                if let Some(notice) =
                                    blocked_mutation_notice(view_only, steer_supported, "model")
                                {
                                    daemon_notice = Some(notice.into());
                                } else if pending_model_request.is_some() {
                                    daemon_notice =
                                        Some("model request pending; no duplicate sent".into());
                                } else if let Some(target) =
                                    picker.selected_entry().map(|entry| entry.id.clone())
                                {
                                    match client.send_request(
                                        "model",
                                        json!({
                                            "session_id": session_id,
                                            "session": session_id,
                                            "model": target.clone(),
                                        }),
                                    ) {
                                        Ok(request_id) => {
                                            pending_model_request = Some(
                                                json!({"id": request_id, "model": target.clone()}),
                                            );
                                            picker.mark_applying(target);
                                            daemon_notice = Some(
                                                "model change sent; waiting for daemon acknowledgement"
                                                    .into(),
                                            );
                                        }
                                        Err(error) => {
                                            daemon_notice =
                                                Some(format!("model change not sent: {error}"));
                                        }
                                    }
                                }
                            }
                            KeyCode::Char(character)
                                if !key
                                    .modifiers
                                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                            {
                                picker.push_query_char(character);
                            }
                            _ => {}
                        }
                    }
                    if close {
                        view_state.model_picker = None;
                        // A catalog response for a dismissed surface must not
                        // reopen it; the next open issues a fresh request.
                        pending_models_request = None;
                        daemon_notice = Some("model picker closed; no new change sent".into());
                    }
                    needs_render = true;
                }
                (InputAction::Key(key), _)
                    if view_state.inspector.is_some() && reducer.pending_gate.is_none() =>
                {
                    let data = crate::inspector::InspectorData {
                        queue: &reducer.queue,
                        tasks: &view_state.tasks,
                        working_notes: &view_state.working_notes,
                        review: view_state.review.as_ref(),
                    };
                    let command = view_state
                        .inspector
                        .as_mut()
                        .map(|inspector| {
                            inspector.handle_key(key, data, cols as usize, rows as usize)
                        })
                        .unwrap_or(crate::inspector::InspectorCommand::None);
                    match command {
                        crate::inspector::InspectorCommand::None => {}
                        crate::inspector::InspectorCommand::Close => {
                            view_state.inspector = None;
                            daemon_notice = None;
                        }
                        crate::inspector::InspectorCommand::Notice(notice) => {
                            daemon_notice = Some(notice);
                        }
                        crate::inspector::InspectorCommand::SendEdit { qid, text } => {
                            daemon_notice = Some(send_queue_change(
                                &mut client,
                                &session_id,
                                view_only,
                                &mut pending_queue_change,
                                view_state.inspector.as_mut(),
                                qid,
                                Some(text),
                            ));
                        }
                        crate::inspector::InspectorCommand::SendCancel { qid } => {
                            daemon_notice = Some(send_queue_change(
                                &mut client,
                                &session_id,
                                view_only,
                                &mut pending_queue_change,
                                view_state.inspector.as_mut(),
                                qid,
                                None,
                            ));
                        }
                    }
                    needs_render = true;
                }
                (InputAction::Key(key), _)
                    if view_state.palette.is_some()
                        && reducer.pending_gate.is_none()
                        && matches!(key.code, KeyCode::Tab | KeyCode::Esc) =>
                {
                    let action = view_state.palette.as_mut().map(|palette| match key.code {
                        KeyCode::Tab => palette.tab(),
                        _ => crate::palette::PaletteAction::Close,
                    });
                    match action {
                        Some(crate::palette::PaletteAction::Complete(command)) => {
                            edit_history.clear_draft(&mut input_buffer);
                            edit_history.insert_str(&mut input_buffer, &command);
                            prompt_history.editing();
                        }
                        Some(crate::palette::PaletteAction::Close) => {
                            // Esc closes the list; the typed text stays.
                            view_state.palette = None;
                        }
                        _ => {}
                    }
                    needs_render = true;
                }
                (InputAction::Key(key), _) => match key.code {
                    KeyCode::Char(c)
                        if find_input.is_active()
                            && reducer.pending_gate.is_none()
                            && !c.is_control() =>
                    {
                        edit_history.insert_char(&mut input_buffer, c);
                        prompt_history.editing();
                        view_state.set_find_query(input_buffer.as_str());
                        daemon_notice = Some(find_notice(&view_state));
                        needs_render = true;
                    }
                    KeyCode::Backspace if find_input.is_active() => {
                        edit_history.backspace(&mut input_buffer);
                        prompt_history.editing();
                        view_state.set_find_query(input_buffer.as_str());
                        daemon_notice = Some(find_notice(&view_state));
                        needs_render = true;
                    }
                    KeyCode::Enter if find_input.is_active() => {}
                    KeyCode::Char('n')
                        if !find_input.is_active()
                            && reducer.pending_gate.is_none()
                            && input_buffer.is_empty()
                            && view_state.find_query().is_some() =>
                    {
                        view_state.find_next();
                        daemon_notice = Some(find_notice(&view_state));
                        needs_render = true;
                    }
                    KeyCode::Char('N')
                        if !find_input.is_active()
                            && reducer.pending_gate.is_none()
                            && input_buffer.is_empty()
                            && view_state.find_query().is_some() =>
                    {
                        view_state.find_previous();
                        daemon_notice = Some(find_notice(&view_state));
                        needs_render = true;
                    }
                    KeyCode::Left if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        input_buffer.move_word_left();
                        needs_render = true;
                    }
                    KeyCode::Right if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        input_buffer.move_word_right();
                        needs_render = true;
                    }
                    // Kill line (r10/family finding 5): Ctrl-U clears the
                    // whole draft, composer or find query alike.
                    KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                        edit_history.clear_draft(&mut input_buffer);
                        prompt_history.editing();
                        if find_input.is_active() {
                            view_state.set_find_query(input_buffer.as_str());
                            daemon_notice = Some(find_notice(&view_state));
                        }
                        needs_render = true;
                    }
                    KeyCode::Left => {
                        input_buffer.move_left();
                        needs_render = true;
                    }
                    KeyCode::Right => {
                        input_buffer.move_right();
                        needs_render = true;
                    }
                    KeyCode::Home => {
                        input_buffer.move_home();
                        needs_render = true;
                    }
                    KeyCode::End => {
                        input_buffer.move_end();
                        needs_render = true;
                    }
                    KeyCode::Delete => {
                        edit_history.delete(&mut input_buffer);
                        prompt_history.editing();
                        if find_input.is_active() {
                            view_state.set_find_query(input_buffer.as_str());
                            daemon_notice = Some(find_notice(&view_state));
                        }
                        needs_render = true;
                    }
                    KeyCode::Char(c) => {
                        edit_history.insert_char(&mut input_buffer, c);
                        prompt_history.editing();
                        // `/` opens the palette only as the first character;
                        // a slash typed mid-text is ordinary text.
                        if crate::palette::should_open(input_buffer.as_str(), c)
                            && reducer.pending_gate.is_none()
                            && view_state.palette.is_none()
                        {
                            view_state.palette = Some(crate::palette::Palette::new());
                        }
                        needs_render = true;
                    }
                    KeyCode::Backspace => {
                        edit_history.backspace(&mut input_buffer);
                        prompt_history.editing();
                        needs_render = true;
                    }
                    KeyCode::Enter if !input_buffer.is_empty() => {
                        if let Some(palette) = view_state.palette.take() {
                            match palette.enter(input_buffer.as_str()) {
                                crate::palette::PaletteAction::Refuse(notice) => {
                                    daemon_notice = Some(notice);
                                    view_state.palette = Some(palette);
                                    needs_render = true;
                                    continue;
                                }
                                crate::palette::PaletteAction::Run(command) => {
                                    // Submit through the normal path below so
                                    // every gate/view-only check still applies.
                                    edit_history.clear_draft(&mut input_buffer);
                                    edit_history.insert_str(&mut input_buffer, &command);
                                }
                                _ => {}
                            }
                        }
                        match clear_dispatch(input_buffer.as_str(), reducer.pending_gate.is_some())
                        {
                            ClearDispatch::Blocked => {
                                daemon_notice = Some(CLEAR_BLOCKED_NOTICE.into());
                                needs_render = true;
                                continue;
                            }
                            ClearDispatch::Clear => {
                                reducer.clear_visible_transcript(&mut view_state, &theme);
                                edit_history.clear_draft(&mut input_buffer);
                                prompt_history.editing();
                                daemon_notice = Some(CLEAR_NOTICE.into());
                                needs_render = true;
                                continue;
                            }
                            ClearDispatch::NotCommand => {}
                        }
                        if is_focus_command(input_buffer.as_str()) {
                            view_state.toggle_focus();
                            daemon_notice = Some(if view_state.focus_mode {
                                "focus: bounded summary enabled · /focus restores transcript".into()
                            } else {
                                "focus: transcript restored".into()
                            });
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if is_details_command(input_buffer.as_str()) {
                            view_state.toggle_activity_details(&theme);
                            daemon_notice = Some(if view_state.show_activity_details {
                                "details: successful activity bodies shown; Ctrl-E collapses routine output"
                                    .into()
                            } else {
                                "details: routine successes collapsed; failures stay visible; Ctrl-E expands"
                                    .into()
                            });
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if is_thinking_command(input_buffer.as_str()) {
                            daemon_notice = Some(toggle_thinking(
                                &mut view_state,
                                &theme,
                                &mut prefs,
                                &folds_path,
                            ));
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if let Some(cmd) = crate::commands::bell_command(input_buffer.as_str()) {
                            match cmd {
                                crate::commands::BellCommand::Set(on) => {
                                    prefs.bell = on;
                                    let _ = crate::prefs::save(&prefs);
                                }
                                crate::commands::BellCommand::Report => {}
                            }
                            daemon_notice = Some(format!(
                                "bell is {} — rings at turn end and on approvals",
                                if prefs.bell { "on" } else { "off" }
                            ));
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if let Some(cmd) = crate::commands::verbosity_command(input_buffer.as_str())
                        {
                            match cmd {
                                crate::commands::VerbosityCommand::Set(level) => {
                                    prefs.verbosity = level;
                                    let _ = crate::prefs::save(&prefs);
                                    view_state.set_verbosity(level, &theme);
                                }
                                crate::commands::VerbosityCommand::Report => {}
                            }
                            let verb_str = prefs.verbosity.label();
                            daemon_notice = Some(format!(
                                "verbosity → {}{}",
                                verb_str,
                                if prefs.verbosity == crate::prefs::Verbosity::Quiet {
                                    "  (errors still expand)"
                                } else {
                                    ""
                                }
                            ));
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if let Some(cmd) = crate::commands::motion_command(input_buffer.as_str()) {
                            let mut save_failed = false;
                            if let crate::commands::MotionCommand::Set(enabled) = cmd {
                                match crate::prefs::save_reduced_motion(enabled) {
                                    Ok(()) => {
                                        prefs.reduced_motion = enabled;
                                        let next = motion.with_reduced_motion_preference(enabled);
                                        if next != motion {
                                            motion = next;
                                            springs.set_policy(motion);
                                            frame_clock.set_policy(motion);
                                            view_state.spinner_phase = 0;
                                            animation_tick = std::time::Instant::now();
                                        }
                                    }
                                    Err(_) => save_failed = true,
                                }
                            }
                            let mode = if motion.deterministic() {
                                "deterministic"
                            } else if motion.reduced_motion() {
                                "reduced"
                            } else {
                                "expressive"
                            };
                            daemon_notice = Some(if save_failed {
                                "motion preference save failed; current mode kept".into()
                            } else {
                                format!(
                                    "motion: {mode}; saved preference: {} · /motion on|off",
                                    if prefs.reduced_motion { "on" } else { "off" },
                                )
                            });
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if is_quit_command(input_buffer.as_str()) {
                            if reducer.pending_gate.is_some() {
                                daemon_notice = Some(
                                    "pending gate is still open; resolve it before quitting".into(),
                                );
                                input_buffer.clear();
                                needs_render = true;
                                continue;
                            }
                            // A queued mutation must not be silently dropped:
                            // Ctrl-D sends an ordered detach instead of a local
                            // exit. The daemon may still deliver these effects.
                            if mutation_pending_at_shutdown(PendingRequestFlags {
                                chat: pending_chat_request.is_some(),
                                gate: pending_gate_request.is_some(),
                                model: pending_model_request.is_some(),
                                queue_change: pending_queue_change.is_some(),
                                recovery: pending_recovery_request.is_some(),
                                steer: pending_steer_request.is_some(),
                                context: false,
                            }) {
                                daemon_notice = Some(
                                    "a request is still awaiting acknowledgement; Ctrl-D detaches without dropping it"
                                        .into(),
                                );
                                input_buffer.clear();
                                needs_render = true;
                                continue;
                            }
                            break Ok(());
                        }
                        if is_detach_command(input_buffer.as_str()) {
                            if reducer.pending_gate.is_some() {
                                daemon_notice = Some(
                                    "pending gate is still open; resolve it before detaching"
                                        .into(),
                                );
                                input_buffer.clear();
                                needs_render = true;
                                continue;
                            }
                            let _ = tokio::time::timeout(
                                Duration::from_millis(100),
                                client.request(
                                    "detach",
                                    json!({"session_id": session_id, "session": session_id}),
                                ),
                            )
                            .await;
                            break Ok(());
                        }
                        if let Some(command) = theme_command(input_buffer.as_str()) {
                            if let ThemeCommand::Select(mode) = command {
                                prefs.theme_mode = mode.to_preference();
                            }
                            // An explicit local choice always wins over the
                            // in-flight startup background query.
                            background_detection.cancel();
                            daemon_notice = Some(
                                request_theme_reload(
                                    &mut pending_theme_reload,
                                    command,
                                    theme.mode,
                                )
                                .into(),
                            );
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if matches!(input_buffer.as_str(), "/settings" | "/connect" | "/effort") {
                            let effort = input_buffer.as_str() == "/effort";
                            let accounts = input_buffer.as_str() == "/connect";
                            input_buffer.clear();
                            if reducer.pending_gate.is_none() {
                                pending_models_request = None;
                                let mut settings = crate::settings::Settings::from_view(
                                    &prefs,
                                    &view_state,
                                    accounts || effort,
                                );
                                if effort {
                                    settings.open_effort();
                                    pending_settings = settings.send_effort(
                                        &mut client,
                                        &session_id,
                                        view_state.model.as_deref(),
                                        None,
                                    );
                                } else if std::env::var_os("KEPIK_UI_CONTROL").is_some() {
                                    pending_settings = settings.send(
                                        &mut client,
                                        json!({"op":"status"}),
                                        &cwd_text,
                                    );
                                }
                                view_state.settings = Some(settings);
                                daemon_notice = None;
                            } else {
                                daemon_notice = Some("Resolve the pending gate first.".into());
                            }
                            needs_render = true;
                            continue;
                        }
                        if is_help_command(input_buffer.as_str()) {
                            let requested_help = input_buffer.as_str().to_owned();
                            // The slash command itself is always consumed;
                            // pending gates only refuse opening the surface.
                            input_buffer.clear();
                            if reducer.pending_gate.is_some() {
                                daemon_notice = Some(
                                    "cannot open help while a gate is pending; resolve it first"
                                        .into(),
                                );
                            } else {
                                view_state.model_picker = None;
                                pending_models_request = None;
                                let prefilter = requested_help
                                    .strip_prefix("/help")
                                    .map(str::trim)
                                    .unwrap_or_default();
                                view_state.open_help(prefilter);
                                daemon_notice = None;
                            }
                            needs_render = true;
                            continue;
                        }
                        if is_report_command(input_buffer.as_str()) {
                            // The slash command takes the exact Ctrl-O path:
                            // the same pending correlation guard, the same
                            // panel, and the same opener on the correlated
                            // response. The command itself is always consumed;
                            // a gate or another surface only refuses the action.
                            input_buffer.clear();
                            let blocked = crate::report::report_blocked_notice(
                                view_state.modal_open(),
                                reducer.pending_gate.is_some(),
                                find_input.is_active(),
                            );
                            match crate::report::dispatch_report_action(
                                &mut view_state.report_panel,
                                &mut pending_report_request,
                                &session_id,
                                blocked,
                                |method, params| client.send_request(method, params),
                            ) {
                                Some(notice) => daemon_notice = Some(notice.into()),
                                None => daemon_notice = None,
                            }
                            needs_render = true;
                            continue;
                        }
                        let entered = input_buffer.as_str().to_owned();
                        match swarm_command_action(&entered) {
                            SwarmCommandAction::OpenSwarm | SwarmCommandAction::OpenReasoning => {
                                input_buffer.clear();
                                match dispatch_swarm_inspector(
                                    &mut view_state,
                                    &entered,
                                    reducer.pending_gate.is_some(),
                                ) {
                                    SwarmInspectorDispatch::OpenedSwarm
                                    | SwarmInspectorDispatch::OpenedReasoning => {
                                        view_state.model_picker = None;
                                        daemon_notice = None;
                                    }
                                    SwarmInspectorDispatch::BlockedByPendingGate => {
                                        daemon_notice = Some(
                                            "cannot open the inspector while a gate is pending"
                                                .into(),
                                        );
                                    }
                                    SwarmInspectorDispatch::NotCommand => unreachable!(
                                        "swarm command classifier returned an inspector action"
                                    ),
                                }
                                needs_render = true;
                                continue;
                            }
                            SwarmCommandAction::Usage => {
                                input_buffer.clear();
                                daemon_notice = Some(STEER_AGENT_USAGE.into());
                                needs_render = true;
                                continue;
                            }
                            SwarmCommandAction::Steer {
                                subagent_id,
                                message,
                            } => {
                                input_buffer.clear();
                                daemon_notice = Some(dispatch_steer_agent(
                                    &mut client,
                                    &session_id,
                                    view_only,
                                    steer_supported,
                                    &mut pending_steer_request,
                                    &subagent_id,
                                    &message,
                                ));
                                needs_render = true;
                                continue;
                            }
                            SwarmCommandAction::NotCommand => {}
                        }
                        if let Some(notice) = find_alias_notice(
                            &entered,
                            &mut find_input,
                            &mut input_buffer,
                            &mut view_state,
                        ) {
                            daemon_notice = Some(notice.to_owned());
                            needs_render = true;
                            continue;
                        }
                        let inspector_tab = match read_only_alias_dispatch(&entered) {
                            ReadOnlyAliasDispatch::Tasks => {
                                Some(crate::inspector::InspectorTab::Tasks)
                            }
                            ReadOnlyAliasDispatch::Queue => {
                                Some(crate::inspector::InspectorTab::Queue)
                            }
                            ReadOnlyAliasDispatch::Review => {
                                Some(crate::inspector::InspectorTab::Review)
                            }
                            ReadOnlyAliasDispatch::NotCommand => None,
                        };
                        if let Some(tab) = inspector_tab {
                            input_buffer.clear();
                            if reducer.pending_gate.is_some() {
                                daemon_notice = Some(
                                    "cannot open the inspector while a gate is pending".into(),
                                );
                            } else {
                                crate::inspector::open_tab(&mut view_state.inspector, tab);
                                daemon_notice = None;
                            }
                            needs_render = true;
                            continue;
                        }
                        if is_debug_command(&entered) {
                            let mut rows = crate::inspector::info_detail_rows(&view_state);
                            // Marty UX wave D4: same re-homed status facts as
                            // the Ctrl-G path, so both entries to the Info tab
                            // show one identical panel.
                            rows.extend(crate::chrome::info_status_rows(
                                &view_state,
                                &reducer.connection_label,
                                &theme,
                                capability_profile.glyph,
                                &frame_wait_facts.unwrap_or_default(),
                            ));
                            rows.extend(crate::inspector::debug_rows(&debug_notice(
                                &reducer.connection_label,
                                view_state.generation,
                                view_state.entries.len(),
                                view_state.tasks.len(),
                                reducer.queue.len(),
                                view_state.wrapped_lines.len(),
                                view_state.viewport_height,
                                view_state.max_scroll_offset,
                                view_state.find_hit_count(),
                                view_state.focus_mode,
                                reducer.pending_gate.is_some(),
                                pending_model_request.is_some(),
                                pending_context_request.is_some(),
                                pending_chat_request.is_some(),
                                reconnect_attempt,
                                daemon_notice.as_deref(),
                            )));
                            input_buffer.clear();
                            if reducer.pending_gate.is_some() {
                                daemon_notice = Some(
                                    "cannot open the inspector while a gate is pending".into(),
                                );
                            } else {
                                crate::inspector::open_tab(
                                    &mut view_state.inspector,
                                    crate::inspector::InspectorTab::Debug,
                                );
                                if let Some(inspector) = view_state.inspector.as_mut() {
                                    inspector.debug = rows;
                                }
                                daemon_notice = None;
                            }
                            needs_render = true;
                            continue;
                        }
                        match crate::session_switcher::session_command(&entered) {
                            crate::session_switcher::SessionCommand::NotCommand => {}
                            command if reducer.pending_gate.is_some() => {
                                let _ = command;
                                daemon_notice = Some(
                                    "pending gate is still open; resolve it before switching"
                                        .into(),
                                );
                                input_buffer.clear();
                                needs_render = true;
                                continue;
                            }
                            command => {
                                input_buffer.clear();
                                view_state.model_picker = None;
                                pending_models_request = None;
                                view_state.close_help();
                                let switcher = crate::session_switcher::SessionSwitcher::loading(
                                    Some(&session_id),
                                );
                                if command == crate::session_switcher::SessionCommand::New {
                                    // `/new` creates and attaches, like `n` in
                                    // the switcher, without listing first.
                                    if let Some(notice) = switch_blocked_notice(
                                        false,
                                        PendingRequestFlags {
                                            chat: pending_chat_request.is_some(),
                                            gate: pending_gate_request.is_some(),
                                            model: pending_model_request.is_some(),
                                            context: pending_context_request.is_some(),
                                            queue_change: pending_queue_change.is_some(),
                                            recovery: pending_recovery_request.is_some(),
                                            steer: pending_steer_request.is_some(),
                                        },
                                    ) {
                                        daemon_notice = Some(notice.into());
                                    } else {
                                        view_state.session_switcher = Some(switcher);
                                        pending_switch =
                                            Some(crate::session_switcher::SwitchTarget::New);
                                    }
                                    needs_render = true;
                                    continue;
                                } else {
                                    view_state.session_switcher = Some(switcher);
                                    daemon_notice = None;
                                }
                                if pending_sessions_request.is_none() {
                                    match client.send_request("sessions", json!({"cwd": cwd_text}))
                                    {
                                        Ok(request_id) => {
                                            pending_sessions_request = Some(request_id);
                                        }
                                        Err(error) => {
                                            if let Some(switcher) =
                                                view_state.session_switcher.as_mut()
                                            {
                                                switcher.fail(format!(
                                                    "session list not requested: {error}"
                                                ));
                                            }
                                        }
                                    }
                                }
                                needs_render = true;
                                continue;
                            }
                        }
                        if let Some(rest) = entered
                            .strip_prefix("/recover")
                            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                        {
                            input_buffer.clear();
                            match crate::recovery_input::plan_recovery(
                                rest,
                                &reducer.recovery_in_doubt,
                                reducer.pending_gate.is_some(),
                                view_state.generation != crate::GenerationState::Idle
                                    && !matches!(
                                        view_state.generation,
                                        crate::GenerationState::Error
                                    ),
                                pending_recovery_request.is_some(),
                                session_id.as_str(),
                            ) {
                                crate::recovery_input::RecoveryPlan::Notice(message) => {
                                    daemon_notice = Some(message)
                                }
                                crate::recovery_input::RecoveryPlan::Send(params) => {
                                    match client.send_request("recover", params) {
                                        Ok(request_id) => {
                                            pending_recovery_request = Some(request_id);
                                            daemon_notice = Some("recovery request sent; waiting for daemon acknowledgement".into());
                                        }
                                        Err(error) => {
                                            daemon_notice =
                                                Some(format!("recovery request not sent: {error}"))
                                        }
                                    }
                                }
                            }
                            needs_render = true;
                            continue;
                        }
                        if let Some(command) = crate::commands::daemon_slash_command(&entered) {
                            if pending_daemon_command.is_some() {
                                daemon_notice = Some(
                                    "previous daemon command still pending; wait for response"
                                        .into(),
                                );
                            } else if view_only
                                && matches!(
                                    command,
                                    crate::commands::DaemonSlashCommand::Undo
                                        | crate::commands::DaemonSlashCommand::Rewind { .. }
                                        | crate::commands::DaemonSlashCommand::Fork
                                )
                            {
                                daemon_notice = Some(
                                    "session is view-only; cannot mutate or fork session".into(),
                                );
                            } else {
                                let (method, params, status) = match command {
                                    crate::commands::DaemonSlashCommand::Undo => (
                                        "undo",
                                        json!({"session_id": session_id}),
                                        "undoing last turn...".to_owned(),
                                    ),
                                    crate::commands::DaemonSlashCommand::Rewind { turns } => (
                                        "rewind",
                                        json!({"session_id": session_id, "turns": turns}),
                                        format!("rewinding {turns} turn(s)..."),
                                    ),
                                    crate::commands::DaemonSlashCommand::Fork => (
                                        "fork",
                                        json!({"session_id": session_id}),
                                        "forking session...".to_owned(),
                                    ),
                                    crate::commands::DaemonSlashCommand::Tools => (
                                        "tools",
                                        json!({"session_id": session_id}),
                                        "fetching active tools...".to_owned(),
                                    ),
                                    crate::commands::DaemonSlashCommand::History { limit } => (
                                        "history",
                                        json!({"session_id": session_id, "limit": limit}),
                                        "fetching session history...".to_owned(),
                                    ),
                                    crate::commands::DaemonSlashCommand::Agent => (
                                        "agent",
                                        json!({"session_id": session_id}),
                                        "fetching agent profile...".to_owned(),
                                    ),
                                };
                                match client.send_request(method, params) {
                                    Ok(request_id) => {
                                        pending_daemon_command = Some((request_id, command));
                                        daemon_notice = Some(status);
                                    }
                                    Err(error) => {
                                        daemon_notice =
                                            Some(format!("/{method} request not sent: {error}"));
                                    }
                                }
                            }
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if let Some(notice) = unsupported_command_notice(&entered) {
                            daemon_notice = Some(notice.into());
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        match slash_alias_dispatch(&entered) {
                            SlashAliasDispatch::Model => {
                                daemon_notice = dispatch_models_action(
                                    &mut view_state.model_picker,
                                    &mut pending_models_request,
                                    view_state.model.as_deref(),
                                    || {
                                        client.send_request(
                                            "models",
                                            json!({"session_id":session_id}),
                                        )
                                    },
                                );
                                input_buffer.clear();
                                needs_render = true;
                                continue;
                            }
                            SlashAliasDispatch::Context => {
                                if reducer.pending_gate.is_none() {
                                    crate::inspector::open_tab(
                                        &mut view_state.inspector,
                                        crate::inspector::InspectorTab::Context,
                                    );
                                }
                                let already_pending = pending_context_request.is_some();
                                daemon_notice = Some(dispatch_context_request(
                                    &mut pending_context_request,
                                    || {
                                        client.send_request(
                                        "context",
                                        json!({"session_id": session_id, "session": session_id}),
                                    )
                                    },
                                ));
                                if let Some(inspector) = view_state.inspector.as_mut() {
                                    if pending_context_request.is_some() {
                                        if !already_pending {
                                            inspector.context =
                                                crate::inspector::ContextReport::Loading;
                                        }
                                        daemon_notice = None;
                                    } else if let Some(reason) = daemon_notice.clone() {
                                        inspector.context =
                                            crate::inspector::ContextReport::Failed(reason);
                                    }
                                }
                                input_buffer.clear();
                                needs_render = true;
                                continue;
                            }
                            SlashAliasDispatch::NotCommand => {}
                        }
                        if entered == "/usage" {
                            daemon_notice = Some(usage_notice(
                                view_state.model.as_deref(),
                                view_state.usage_in,
                                view_state.usage_out,
                                view_state.usage_requests,
                            ));
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        if let Some(notice) = unknown_slash_notice(&entered) {
                            daemon_notice = Some(notice);
                            input_buffer.clear();
                            needs_render = true;
                            continue;
                        }
                        let method = if matches!(
                            view_state.generation,
                            crate::GenerationState::Generating | crate::GenerationState::Waiting
                        ) {
                            "queue"
                        } else {
                            "chat"
                        };
                        if let Some(notice) =
                            blocked_mutation_notice(view_only, steer_supported, method)
                        {
                            daemon_notice = Some(notice.into());
                        } else {
                            match enqueue_pending_send(
                                &mut pending_chat_request,
                                &input_buffer,
                                |prompt| {
                                    client.send_request(
                                        method,
                                        json!({
                                            "session_id": session_id,
                                            "text": prompt,
                                        }),
                                    )
                                },
                            ) {
                                Ok(true) => {
                                    daemon_notice =
                                        Some("sending; waiting for daemon acknowledgement".into());
                                }
                                Ok(false) => {
                                    daemon_notice =
                                        Some("awaiting send response; draft retained".into());
                                }
                                Err(error) => {
                                    daemon_notice = Some(format!("delivery failed: {error}"))
                                }
                            }
                        }
                        needs_render = true;
                    }
                    KeyCode::Up | KeyCode::Down
                        if key.modifiers.is_empty()
                            && !find_input.is_active()
                            && reducer.pending_gate.is_none()
                            && !view_state.modal_open()
                            && crate::capability::LayoutBand::live(cols, rows)
                                != crate::capability::LayoutBand::Recovery =>
                    {
                        let upward = key.code == KeyCode::Up;
                        let direction = if upward {
                            DraftDirection::Up
                        } else {
                            DraftDirection::Down
                        };
                        let motion = input_buffer.move_vertical(
                            ComposerGeometry::for_size(cols, rows).text.w,
                            direction,
                        );
                        if motion != DraftVerticalMove::Moved {
                            // A multiline draft owns the arrows, including at
                            // its edges. A recalled prompt can still cycle out
                            // of history once it has no further row to visit.
                            let recalling = prompt_history.is_navigating();
                            let used_history = if upward
                                && (recalling
                                    || (motion == DraftVerticalMove::SingleRow
                                        && input_buffer.cursor() == 0))
                            {
                                prompt_history.navigate_up(&mut input_buffer)
                            } else if !upward && recalling {
                                prompt_history.navigate_down(&mut input_buffer)
                            } else {
                                false
                            };
                            if !used_history && input_buffer.is_empty() {
                                if let Some(motion) = Scroll::key(key.code) {
                                    scroll::dispatch(&mut view_state, motion, gate_exit.is_some());
                                }
                            }
                        }
                        needs_render = true;
                    }
                    _ => {
                        if let Some(motion) = Scroll::key(key.code) {
                            scroll::dispatch(&mut view_state, motion, gate_exit.is_some());
                            needs_render = true;
                        }
                    }
                },
                (_, Event::Paste(text)) if view_state.gate_modal.is_some() => {
                    if let Some(modal) = view_state
                        .gate_modal
                        .as_mut()
                        .filter(|modal| modal.is_editing())
                    {
                        modal.insert_text(&text);
                        needs_render = true;
                    }
                }
                (_, Event::Paste(_)) if suppress_paste(&view_state) => {}
                (_, Event::Paste(text)) if view_state.inspector.is_some() => {
                    if let Some(edit) = view_state
                        .inspector
                        .as_mut()
                        .and_then(|inspector| inspector.editing.as_mut())
                    {
                        let room = crate::inspector::QUEUE_EDIT_MAX_CHARS
                            .saturating_sub(edit.draft.as_str().chars().count());
                        let text: String = sanitize_paste_input(&text)
                            .chars()
                            .map(|c| if c == '\n' { ' ' } else { c })
                            .take(room)
                            .collect();
                        edit.draft.insert_str(&text);
                    }
                    needs_render = true;
                }
                (_, Event::Paste(text)) => {
                    let outcome =
                        edit_history.insert_paste(&mut input_buffer, &sanitize_paste_input(&text));
                    prompt_history.editing();
                    if find_input.is_active() {
                        view_state.set_find_query(input_buffer.as_str());
                        daemon_notice = Some(find_notice(&view_state));
                    } else if let Some(notice) = outcome.truncation_notice() {
                        // A paste that exceeded the composer bound is an honest
                        // truncation fact; do not clobber the find notice above.
                        daemon_notice = Some(notice);
                    }
                    needs_render = true;
                }
                (_, Event::Mouse(mouse)) => {
                    // Rank 5: remember the pointer for capability-gated hover
                    // hit-testing; coalesced Moves already collapsed to the
                    // latest position, and the hit re-resolves every loop.
                    last_pointer = Some((mouse.column, mouse.row));
                    // Clicks and drags require a painted scrollbar. Wheel
                    // events follow the same foreground route as navigation keys.
                    let scrollbar_is_visible =
                        scrollbar_painted(&view_state, cols, rows, gate_exit.is_some());
                    let on_scrollbar =
                        scrollbar_hit_test(&view_state, mouse.row, mouse.column, cols, rows);
                    let composer = ComposerGeometry::for_size(cols, rows);
                    let (x, y) = (usize::from(mouse.column), usize::from(mouse.row));
                    let on_dock = !find_input.is_active()
                        && reducer.pending_gate.is_none()
                        && !view_state.modal_open()
                        && gate_exit.is_none()
                        && crate::capability::LayoutBand::live(cols, rows)
                            != crate::capability::LayoutBand::Recovery
                        && composer.contains(x, y);
                    match mouse.kind {
                        MouseEventKind::ScrollUp if on_dock => {
                            input_buffer.scroll_draft(composer.text.w, DraftDirection::Up);
                        }
                        MouseEventKind::ScrollDown if on_dock => {
                            input_buffer.scroll_draft(composer.text.w, DraftDirection::Down);
                        }
                        kind @ (MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) => {
                            if let Some(motion) = Scroll::wheel(kind) {
                                scroll::dispatch(&mut view_state, motion, gate_exit.is_some());
                            }
                        }
                        MouseEventKind::Down(crossterm::event::MouseButton::Left)
                            if on_scrollbar && scrollbar_is_visible =>
                        {
                            // Capture before the track click can page. On a
                            // thumb, this prevents the first drag event from
                            // snapping its top edge to the pointer row.
                            scrollbar_drag_offset = view_state.scrollbar_drag_offset(mouse.row);
                            is_dragging_scrollbar = scrollbar_drag_offset.is_some();
                            view_state.handle_scrollbar_click(mouse.row, rows);
                        }
                        MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                            if let Some((column, row)) =
                                on_dock.then(|| composer.text_cell_at(x, y)).flatten()
                            {
                                input_buffer.click_draft(composer.text.w, column, row);
                                press_hit = None;
                            } else if toggle_thinking_at_pointer(
                                &mut view_state,
                                &theme,
                                (cols, rows),
                                (mouse.column, mouse.row),
                                gate_exit.is_some(),
                            ) || toggle_activity_at_pointer(
                                &mut view_state,
                                &theme,
                                (cols, rows),
                                (mouse.column, mouse.row),
                                gate_exit.is_some(),
                            ) {
                                if let Some(notice) =
                                    remember_thinking_choice(&mut view_state, &folds_path)
                                {
                                    daemon_notice = Some(notice);
                                }
                                press_hit = None;
                            } else {
                                // Rank 5: the press state layer rides the row
                                // under the pointer. Clicks work on every mouse
                                // terminal (1000), even without any-motion hover.
                                press_hit = crate::color_anim::hover_row_at(
                                    &view_state,
                                    cols,
                                    rows,
                                    mouse.column,
                                    mouse.row,
                                );
                            }
                        }
                        MouseEventKind::Drag(crossterm::event::MouseButton::Left)
                            if is_dragging_scrollbar && scrollbar_is_visible =>
                        {
                            if let Some(grab_offset) = scrollbar_drag_offset {
                                view_state.handle_scrollbar_drag(mouse.row, rows, grab_offset);
                            }
                        }
                        MouseEventKind::Up(crossterm::event::MouseButton::Left) => {
                            is_dragging_scrollbar = false;
                            scrollbar_drag_offset = None;
                            press_hit = None;
                        }
                        _ => {}
                    }
                    needs_render = true;
                }
                (_, Event::Resize(width, height)) => {
                    view_state.resize(width, height, &theme);
                    needs_render = true;
                }
                _ => {}
            }
        }
    }
}

/// Send one queue edit (`text = Some`) or cancel through the daemon and
/// remember its correlation id. The queue itself only changes when the
/// daemon publishes a new snapshot; this never edits local state.
fn send_queue_change(
    client: &mut DaemonClient,
    session_id: &str,
    view_only: bool,
    pending: &mut Option<crate::inspector::PendingQueueChange>,
    inspector: Option<&mut crate::inspector::Inspector>,
    qid: String,
    text: Option<String>,
) -> String {
    let (method, verb) = if text.is_some() {
        ("queue_edit", "edit")
    } else {
        ("queue_cancel", "cancel")
    };
    if view_only {
        return format!("read-only view; queue {verb} not sent");
    }
    if pending.is_some() {
        return "a queue change is pending; no duplicate sent".into();
    }
    let mut params = json!({"session_id": session_id, "session": session_id, "qid": qid});
    if let Some(text) = text.as_ref() {
        params["text"] = json!(text);
    }
    match client.send_request(method, params) {
        Ok(request_id) => {
            let change = crate::inspector::PendingQueueChange {
                request_id,
                qid,
                cancel: text.is_none(),
            };
            if let Some(inspector) = inspector {
                inspector.busy = Some(change.busy_text());
            }
            let notice = format!("queue {verb} sent; waiting for daemon acknowledgement");
            *pending = Some(change);
            notice
        }
        Err(error) => format!("queue {verb} not sent: {error}"),
    }
}

/// Rank 8 (8a.1): the gate entry springs (scrim + slide). The scrim starts on
/// the rising edge and retargets idempotently every frame. The slide starts
/// on arrival or replacement, at rest two rows from its target.
/// Deterministic and reduced-motion modes paint the final position and scrim
/// immediately. Input dispatch does not consult either spring.
fn gate_entry_springs(
    springs: &mut crate::motion::SpringRegistry,
    motion: crate::motion::MotionPolicy,
    gate_open: bool,
    gate_identity: Option<&(kepik_types::GateKind, String)>,
    gate_slide_owner: &mut Option<(kepik_types::GateKind, String)>,
    gate_scrim_open: &mut bool,
    motion_now: std::time::Instant,
) {
    let scrim_target = if gate_open {
        f64::from(crate::render::FULL_SCRIM)
    } else {
        0.0
    };
    // Gate arrival uses the calm effects spring; release is intentionally
    // faster so the transcript regains focus promptly. `retarget` is
    // idempotent per frame and only changes the spring when closing.
    let scrim_spring = if gate_open {
        motion.scheme().effects_default()
    } else {
        motion.scheme().effects_fast()
    };
    if !motion.springs_enabled() || motion.reduced_motion() {
        springs.remove("gate.scrim");
        springs.remove("gate.slide");
    } else {
        if gate_open && !*gate_scrim_open {
            springs.start("gate.scrim", scrim_spring, 0.0, scrim_target, motion_now);
        }
        // A replacement restarts the slide without restarting the scrim:
        // the transcript must not flash bright between two decision gates.
        if gate_open && (!*gate_scrim_open || gate_identity != gate_slide_owner.as_ref()) {
            springs.start(
                "gate.slide",
                crate::motion::MotionScheme::spatial_calm(),
                2.0,
                0.0,
                motion_now,
            );
        } else if !gate_open {
            springs.remove("gate.slide");
        }
        springs.retarget("gate.scrim", scrim_spring, scrim_target, motion_now);
    }
    *gate_slide_owner = if gate_open {
        gate_identity.cloned()
    } else {
        None
    };
    *gate_scrim_open = gate_open;
}

/// Rank 8 (8a.2): resolve this frame's press pulse and return its raw value.
/// The 180ms auto-release cap and the close cleanup decay the pulse; a press
/// belongs to the gate it started on, so an owner mismatch releases it.
/// Presentation-only: deterministic policy snaps the spring.
fn gate_press_frame(
    springs: &mut crate::motion::SpringRegistry,
    motion: crate::motion::MotionPolicy,
    gate_open: bool,
    gate_identity: Option<&(kepik_types::GateKind, String)>,
    gate_press_owner: &mut Option<(kepik_types::GateKind, String)>,
    gate_press_started: &mut Option<std::time::Instant>,
    motion_now: std::time::Instant,
) -> f64 {
    const GATE_PRESS_CAP: std::time::Duration = std::time::Duration::from_millis(180);
    let press_spring = motion.scheme().effects_fast();
    if gate_press_started
        .is_some_and(|started| motion_now.saturating_duration_since(started) >= GATE_PRESS_CAP)
    {
        springs.retarget("gate.press", press_spring, 0.0, motion_now);
        *gate_press_started = None;
    }
    if !gate_open {
        // The gate closed while pressed: no stale squish may survive.
        if gate_press_started.take().is_some() {
            springs.retarget("gate.press", press_spring, 0.0, motion_now);
        }
        *gate_press_owner = None;
        springs.remove("gate.press");
    }
    // A press belongs to the gate it started on: a replacement gate never
    // inherits the squish. SNAP (remove) rather than decay — a retarget carries
    // the old value+velocity, so the replacement frame could still read pressed
    // for ~30-60ms. Sample AFTER the owner check so the replacement frame reads 0.
    if gate_press_owner.as_ref() != gate_identity {
        *gate_press_started = None;
        springs.remove("gate.press");
        *gate_press_owner = gate_identity.cloned();
    }
    springs.value("gate.press", motion_now).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState, MouseEvent};

    #[test]
    fn event_driven_wait_wakes_on_the_first_visual_deadline() {
        let now = std::time::Instant::now();
        let frame = Duration::from_millis(16);
        let ms = |n| Duration::from_millis(n);
        let deadlines = [
            Some(now + ms(490)),
            Some(now + ms(227)),
            None,
            Some(now + ms(850)),
        ];
        assert_eq!(
            input_wait(frame, false, now, [None; 4]),
            Duration::from_secs(1)
        );
        assert_eq!(input_wait(frame, false, now, deadlines), ms(227));
        assert_eq!(input_wait(frame, true, now, deadlines), frame);
        assert_eq!(
            input_wait(frame, false, now + ms(240), deadlines),
            Duration::ZERO
        );
    }

    #[tokio::test]
    async fn reconnect_waits_for_second_queued_batch_and_preserves_terminal_order() {
        let budget = crate::daemon_client::POLL_FRAME_BUDGET;
        let terminal_n = budget as u64 + 1;
        let mut frames: Vec<_> = (0..=terminal_n)
            .map(|n| {
                let (kind, payload) = match n {
                    0 => ("turn_start", json!({})),
                    1 => ("tool", json!({"call_id":"read-1","tool":"read"})),
                    n if n == terminal_n - 1 => (
                        "result",
                        json!({"call_id":"read-1","status":"succeeded","executed":true}),
                    ),
                    n if n == terminal_n => ("turn_end", json!({"reason":"done"})),
                    _ => ("text", json!({"text":n.to_string()})),
                };
                let event = kepik_types::WireEvent::new("session", n, kind, payload);
                crate::daemon_client::ClientFrame::Server(Box::new(
                    kepik_types::ServerFrame::Event { event },
                ))
            })
            .collect();
        let inbox = frames.split_off(budget);
        let mut client = DaemonClient::disconnected_with_buffered(frames, inbox).await;
        assert!(!client.is_connected());
        let now = std::time::Instant::now();
        let mut reduced = Vec::new();
        let mut reducer = crate::ProjectionReducer::default();
        reducer.set_connected(true);
        let mut view = crate::ViewState::new(80, 24);
        let theme = crate::Theme::load();
        let mut last_journal_n = 0;

        for (first_poll, observed_at) in [(true, now), (false, now + Duration::from_secs(4))] {
            for frame in client.poll_frames() {
                let crate::daemon_client::ClientFrame::Server(frame) = frame else {
                    panic!("the stopped transport did not send a notice");
                };
                let kepik_types::ServerFrame::Event { event } = *frame else {
                    panic!("expected a journal event");
                };
                last_journal_n = last_journal_n.max(event.journal_n.unwrap_or(0));
                reducer.reduce_at(&event, &mut view, &theme, observed_at);
                reduced.push((event.journal_n, event.event));
            }
            let mut needs_render = false;
            let reconnect =
                reconnect_after_poll(&client, &mut reducer, &mut needs_render, false, now, now);
            assert_eq!(reducer.connection_label, "disconnected");
            assert_eq!(client.has_pending_frames(), first_poll);
            assert_eq!(reconnect, !first_poll);

            if first_poll {
                assert!(needs_render);
                assert_eq!(last_journal_n, terminal_n - 2);
                assert_ne!(view.generation, crate::GenerationState::Idle);
                assert_eq!(
                    client
                        .send_request("chat", json!({"text":"must not send"}))
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::NotConnected,
                );
            }
        }
        assert_eq!(last_journal_n, terminal_n);
        assert_eq!(view.generation, crate::GenerationState::Idle);
        assert_eq!(
            reduced.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            (0..=terminal_n).map(Some).collect::<Vec<_>>(),
        );
        assert_eq!(reduced.last(), Some(&(Some(terminal_n), "turn_end".into())));

        // Reconnect's existing timing cleanup must keep the settled result.
        reducer.set_connected(false);
        view.sync_timed_tool_cards(&reducer, &theme, now + Duration::from_secs(8), false, false);
        assert!(view.wrapped_lines.iter().any(|line| {
            let text: String = line.spans.iter().map(|span| span.text.as_str()).collect();
            text.contains("succeeded · 4s")
        }));
    }

    #[test]
    fn thinking_notice_distinguishes_absent_summaries_and_focus() {
        let theme = Theme::load();
        let mut view = crate::ViewState::new(80, 24);
        view.toggle_thinking(&theme);
        assert!(super::thinking_notice(&view).contains("nothing received"));
        view.push_activity("summary", '~', "Check".into(), "thinking", &theme);
        assert!(!super::thinking_notice(&view).contains("nothing received"));
        view.toggle_focus();
        assert!(super::thinking_notice(&view).contains("/focus"));
    }

    fn raw_reasoning(view: &mut crate::ViewState, response: &str, theme: &Theme) {
        view.apply_reasoning(
            crate::reasoning::ReasoningDelta {
                id: format!("thinking:s:t:{response}"),
                response_id: response,
                text: &format!("secret of {response}"),
                raw: true,
                elapsed_ms: Some(2000),
            },
            false,
            theme,
        );
    }

    #[test]
    fn a_card_folded_by_key_or_click_stays_so_after_a_restart() {
        use crate::prefs::ReasoningView;
        let theme = Theme::load();
        let dir = tempfile::tempdir().unwrap();
        let folds = crate::reasoning::folds_path(&dir.path().join("tui.json"));
        let open = |session: &str| {
            let mut view = crate::ViewState::new(80, 24);
            view.session_id = Some(session.into());
            for response in ["r1", "r2"] {
                raw_reasoning(&mut view, response, &theme);
            }
            view.finish_thinking(&theme);
            super::restore_reasoning_display(&mut view, &theme, ReasoningView::Auto, true, &folds);
            view
        };
        let shows = |view: &crate::ViewState| {
            ["r1", "r2"].map(|response| {
                view.wrapped_lines.iter().any(|line| {
                    line.spans
                        .iter()
                        .any(|span| span.text.contains(&format!("secret of {response}")))
                })
            })
        };
        let mut view = open("s");
        assert_eq!(shows(&view), [false, false]);
        assert!(!folds.exists(), "only an action of the person writes");
        assert_eq!(
            super::toggle_nearest_thinking(&mut view, &theme, &folds),
            None
        );
        assert_eq!(shows(&view), [false, true]);
        let heading = view.field_top() as u16;
        assert!(toggle_thinking_at_pointer(
            &mut view,
            &theme,
            (80, 24),
            (4, heading),
            false
        ));
        assert_eq!(super::remember_thinking_choice(&mut view, &folds), None);

        assert_eq!(shows(&open("s")), [true, true]);
        assert_eq!(shows(&open("another")), [false, false]);
        let mut view = open("s");
        super::toggle_nearest_thinking(&mut view, &theme, &folds);
        assert_eq!(shows(&open("s")), [true, false]);

        // A store that cannot be written is said, and the fold still works.
        let blocked = dir.path().join("tui.json").join("folds.json");
        std::fs::write(dir.path().join("tui.json"), "{}").unwrap();
        let notice = super::toggle_nearest_thinking(&mut view, &theme, &blocked);
        assert!(notice.unwrap().contains("could not be saved"));
        assert_eq!(shows(&view), [true, true]);

        let mut empty = crate::ViewState::new(80, 24);
        let notice = super::toggle_nearest_thinking(&mut empty, &theme, &folds);
        assert!(notice.unwrap().contains("No reasoning"));
    }

    #[test]
    fn thinking_click_hits_only_the_heading_and_keeps_it_in_view() {
        let theme = Theme::load();
        let size = (80, 24);
        let mut view = crate::ViewState::new(size.0, size.1);
        view.push_activity(
            "thinking-1",
            '~',
            "A long provider summary.\n\n".repeat(36),
            "thinking",
            &theme,
        );
        let heading_row = view.field_top() as u16;
        assert!(!toggle_thinking_at_pointer(
            &mut view,
            &theme,
            size,
            (40, heading_row),
            false,
        ));
        assert!(!toggle_thinking_at_pointer(
            &mut view,
            &theme,
            size,
            (4, heading_row),
            true,
        ));
        view.open_help("");
        assert!(!toggle_thinking_at_pointer(
            &mut view,
            &theme,
            size,
            (4, heading_row),
            false,
        ));
        view.close_help();

        assert!(toggle_thinking_at_pointer(
            &mut view,
            &theme,
            size,
            (4, heading_row),
            false,
        ));
        assert!(view.total_lines > view.viewport_height);
        assert_eq!(view.scroll_offset, 0);
        assert!(!toggle_thinking_at_pointer(
            &mut view,
            &theme,
            size,
            (4, heading_row + 1),
            false,
        ));
        assert!(toggle_thinking_at_pointer(
            &mut view,
            &theme,
            size,
            (4, heading_row),
            false,
        ));
        assert_eq!(view.total_lines, 1);
    }

    #[test]
    fn activity_click_toggles_single_card_and_quiet_group_independently() {
        let theme = Theme::load();
        let size = (100, 30);
        let mut view = crate::ViewState::new(size.0, size.1);
        view.push_activity(
            "activity:m1",
            '>',
            "mcp_search docs".into(),
            "running",
            &theme,
        );
        assert!(view.update_activity_result_with_receipt(
            "m1",
            "line-one\nline-two\nline-three",
            "succeeded",
            None,
            &theme,
        ));
        view.push_activity(
            "activity:m2",
            '>',
            "mcp_call fetch".into(),
            "running",
            &theme,
        );
        assert!(view.update_activity_result_with_receipt(
            "m2",
            "other-card-body",
            "succeeded",
            None,
            &theme,
        ));
        view.push_activity("activity:q1", '>', "list_dir src".into(), "running", &theme);
        assert!(view.update_activity_result_with_receipt("q1", "a.rs", "succeeded", None, &theme));
        view.push_activity(
            "activity:q2",
            '>',
            "read src/a.rs".into(),
            "running",
            &theme,
        );
        assert!(view.update_activity_result_with_receipt(
            "q2",
            "fn a() {}",
            "succeeded",
            None,
            &theme
        ));

        let visible_text = |v: &crate::ViewState| {
            v.wrapped_lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .map(|span| span.text.as_str())
                .collect::<String>()
        };
        let row_of = |v: &crate::ViewState, needle: &str| -> u16 {
            let line_idx = v
                .wrapped_lines
                .iter()
                .position(|line| {
                    let row: String = line.spans.iter().map(|s| s.text.as_str()).collect();
                    row.contains(needle)
                })
                .expect("expected row in transcript");
            (v.field_top() + line_idx - v.scroll_offset) as u16
        };

        // Initially everything routine is collapsed.
        assert!(!visible_text(&view).contains("line-one"));
        assert!(!visible_text(&view).contains("other-card-body"));
        assert!(visible_text(&view).contains("▸ Explored 1 list · 1 read"));

        // Clicking right gutter or while modal open does nothing.
        let m1_row = row_of(&view, "Search external tools · docs");
        assert!(!toggle_activity_at_pointer(
            &mut view,
            &theme,
            size,
            (98, m1_row),
            false
        ));
        view.open_help("");
        assert!(!toggle_activity_at_pointer(
            &mut view,
            &theme,
            size,
            (10, m1_row),
            false
        ));
        view.close_help();

        // Click m1 header -> expands ONLY m1.
        assert!(toggle_activity_at_pointer(
            &mut view,
            &theme,
            size,
            (10, m1_row),
            false
        ));
        assert!(visible_text(&view).contains("line-one"));
        assert!(!visible_text(&view).contains("other-card-body"));
        assert!(visible_text(&view).contains("▸ Explored 1 list · 1 read"));

        // Clicking m1 body row does NOT collapse it; clicking m1 header DOES.
        let m1_body_row = row_of(&view, "line-one");
        assert!(!toggle_activity_at_pointer(
            &mut view,
            &theme,
            size,
            (10, m1_body_row),
            false
        ));
        assert!(toggle_activity_at_pointer(
            &mut view,
            &theme,
            size,
            (10, m1_row),
            false
        ));
        assert!(!visible_text(&view).contains("line-one"));

        // Click quiet group summary row -> expands ONLY that group with ▾ header.
        let group_row = row_of(&view, "▸ Explored 1 list · 1 read");
        assert!(toggle_activity_at_pointer(
            &mut view,
            &theme,
            size,
            (10, group_row),
            false
        ));
        assert!(visible_text(&view).contains("▾ Explored 1 list · 1 read"));
        assert!(visible_text(&view).contains("List files · src"));
        assert!(visible_text(&view).contains("Read src/a.rs"));
        assert!(!visible_text(&view).contains("fn a() {}"));

        // Click member card inside expanded group -> expands ONLY that member.
        let q2_row = row_of(&view, "Read src/a.rs");
        assert!(toggle_activity_at_pointer(
            &mut view,
            &theme,
            size,
            (10, q2_row),
            false
        ));
        assert!(visible_text(&view).contains("fn a() {}"));
        assert!(!visible_text(&view).contains("other-card-body"));

        // Click ▾ group header -> collapses ONLY that group back to ▸ summary.
        let expanded_group_row = row_of(&view, "▾ Explored 1 list · 1 read");
        assert!(toggle_activity_at_pointer(
            &mut view,
            &theme,
            size,
            (10, expanded_group_row),
            false,
        ));
        assert!(visible_text(&view).contains("▸ Explored 1 list · 1 read"));
        assert!(!visible_text(&view).contains("fn a() {}"));
    }

    fn mouse(kind: MouseEventKind, column: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row: 3,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn key(c: char) -> Event {
        Event::Key(KeyEvent {
            code: KeyCode::Char(c),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    /// A lost link must forget the read-only request correlations it can
    /// never acknowledge. Leaving them behind permanently wedges `/context`
    /// ("pending; no duplicate sent"), `/recover`, and every session switch
    /// (the guard still sees an unacknowledged request), with no way out
    /// short of restarting the TUI.
    #[test]
    fn disconnect_forgets_context_and_recovery_correlations() {
        let mut context = Some(json!(41));
        let mut recovery = Some(json!(42));
        assert_eq!(
            take_disconnect_pending_requests(&mut context, &mut recovery),
            (true, true)
        );
        assert!(
            context.is_none(),
            "context correlation survived the link loss"
        );
        assert!(
            recovery.is_none(),
            "recovery correlation survived the link loss"
        );
        assert_eq!(
            take_disconnect_pending_requests(&mut context, &mut recovery),
            (false, false),
            "a second disconnect must not report a request it never held"
        );
    }

    #[test]
    fn steer_acknowledgement_requires_matching_id_and_exact_daemon_facts() {
        let mut pending = Some(PendingSteer::new(
            json!(7),
            "tui-steer-1".into(),
            "child-1".into(),
            std::time::Instant::now(),
        ));
        let unrelated = kepik_types::RpcResponse {
            req_id: Some(json!(8)),
            id: None,
            result: Some(json!({
                "accepted": true,
                "steering_id": "tui-steer-1",
                "handle": "child-1"
            })),
            error: None,
            extra: Default::default(),
        };
        assert!(acknowledge_steer_request(&mut pending, &unrelated).is_none());
        assert!(
            pending.is_some(),
            "an unrelated response consumed the steer"
        );

        let unconfirmed = kepik_types::RpcResponse {
            req_id: Some(json!(7)),
            id: None,
            result: Some(json!({
                "accepted": true,
                "steering_id": "wrong-id",
                "handle": "child-1"
            })),
            error: None,
            extra: Default::default(),
        };
        let notice = acknowledge_steer_request(&mut pending, &unconfirmed).unwrap();
        assert!(notice.contains("was not confirmed"), "{notice}");
        assert!(pending.is_none());
    }

    #[test]
    fn steer_acknowledgement_reports_refusal_without_claiming_success() {
        let mut pending = Some(PendingSteer::new(
            json!(11),
            "tui-steer-2".into(),
            "child-2".into(),
            std::time::Instant::now(),
        ));
        let refused = kepik_types::RpcResponse {
            req_id: Some(json!(11)),
            id: None,
            result: None,
            error: Some(kepik_types::RpcError {
                code: "read_only_slice".into(),
                message: "steering is disabled".into(),
                data: None,
            }),
            extra: Default::default(),
        };
        assert_eq!(
            acknowledge_steer_request(&mut pending, &refused).as_deref(),
            Some("steer-agent refused for child-2: read_only_slice: steering is disabled")
        );
        assert!(pending.is_none());
    }

    /// The daemon link can stay open while a steering acknowledgement never
    /// arrives. The bounded deadline must clear ONLY the local pending
    /// request — no resend, no claim of refusal, no claim of success — and it
    /// must leave the navigation guards usable again.
    #[test]
    fn steer_acknowledgement_deadline_clears_only_the_local_request() {
        let sent_at = std::time::Instant::now();
        let mut pending = Some(PendingSteer::new(
            json!(21),
            "tui-steer-3".into(),
            "child-3".into(),
            sent_at,
        ));
        // Before the deadline nothing expires: the pending correlation stays
        // exactly as it was.
        assert!(expire_steer_request(&mut pending, sent_at).is_none());
        assert!(
            expire_steer_request(&mut pending, sent_at + STEER_ACK_DEADLINE / 2).is_none(),
            "the request expired before its deadline"
        );
        assert!(pending.is_some());

        let notice = expire_steer_request(&mut pending, sent_at + STEER_ACK_DEADLINE)
            .expect("the deadline must expire the pending request");
        assert!(notice.contains("delivery uncertain"), "{notice}");
        assert!(!notice.contains("refused"), "{notice}");
        assert!(!notice.contains("queued"), "{notice}");
        assert!(
            !notice.contains("resent") || notice.contains("nothing was resent"),
            "{notice}"
        );
        assert!(
            pending.is_none(),
            "the pending request survived its deadline"
        );

        // The guard no longer blocks: the same flag the switch and the local
        // quit guard read from this pending state is now false.
        assert_eq!(
            switch_blocked_notice(
                false,
                PendingRequestFlags {
                    steer: pending.is_some(),
                    ..PendingRequestFlags::default()
                },
            ),
            None,
            "an expired steer kept the switch guard blocked"
        );
        assert!(!mutation_pending_at_shutdown(PendingRequestFlags {
            steer: pending.is_some(),
            ..PendingRequestFlags::default()
        }));

        // A response draining after the expiry settles nothing: the expired
        // correlation is gone, so no late acknowledgement can be reported as
        // the daemon's answer for this request.
        let late = kepik_types::RpcResponse {
            req_id: Some(json!(21)),
            id: None,
            result: Some(json!({
                "accepted": true,
                "steering_id": "tui-steer-3",
                "handle": "child-3",
                "queued_len": 1
            })),
            error: None,
            extra: Default::default(),
        };
        assert!(acknowledge_steer_request(&mut pending, &late).is_none());
        assert!(pending.is_none());
    }

    /// A late response for an expired request must never settle a later
    /// request: the expired correlation is gone, and the new one carries a
    /// different request id and steering id.
    #[test]
    fn a_late_steer_response_never_settles_a_later_request() {
        let sent_at = std::time::Instant::now();
        let mut pending = Some(PendingSteer::new(
            json!(31),
            "tui-steer-old".into(),
            "child-old".into(),
            sent_at,
        ));
        assert!(expire_steer_request(&mut pending, sent_at + STEER_ACK_DEADLINE).is_some());
        assert!(pending.is_none());

        let later = PendingSteer::new(
            json!(32),
            "tui-steer-new".into(),
            "child-new".into(),
            sent_at + STEER_ACK_DEADLINE,
        );
        let later_request_id = later.request_id.clone();
        pending = Some(later);

        let late = kepik_types::RpcResponse {
            req_id: Some(json!(31)),
            id: None,
            result: Some(json!({
                "accepted": true,
                "steering_id": "tui-steer-old",
                "handle": "child-old",
                "queued_len": 1
            })),
            error: None,
            extra: Default::default(),
        };
        assert!(acknowledge_steer_request(&mut pending, &late).is_none());
        assert!(pending.is_some(), "a late response settled a later request");
        assert_eq!(
            pending.as_ref().map(|request| request.request_id.clone()),
            Some(later_request_id),
            "the later request correlation changed"
        );
    }

    /// A reply that arrives inside the deadline keeps the exact correlation
    /// and reports the daemon's own acknowledgement.
    #[test]
    fn a_timely_steer_reply_keeps_the_exact_correlation() {
        let sent_at = std::time::Instant::now();
        let mut pending = Some(PendingSteer::new(
            json!(41),
            "tui-steer-4".into(),
            "child-4".into(),
            sent_at,
        ));
        let timely = kepik_types::RpcResponse {
            req_id: Some(json!(41)),
            id: None,
            result: Some(json!({
                "accepted": true,
                "steering_id": "tui-steer-4",
                "handle": "child-4",
                "queued_len": 2
            })),
            error: None,
            extra: Default::default(),
        };
        assert_eq!(
            acknowledge_steer_request(&mut pending, &timely).as_deref(),
            Some("steer-agent queued for child-4 (queue length 2)")
        );
        assert!(pending.is_none());
        // A settled request never expires later.
        assert!(expire_steer_request(&mut pending, sent_at + STEER_ACK_DEADLINE * 2).is_none());
    }

    /// queue change and recovery acknowledgement that used to be omitted. A
    /// response arriving after a detach/attach would be applied to the NEW
    /// session's inspector and gates.
    #[test]
    fn session_switch_is_blocked_by_every_awaiting_request() {
        assert_eq!(
            switch_blocked_notice(true, PendingRequestFlags::default()),
            Some("pending gate is still open; resolve it before switching")
        );
        for index in 0..7 {
            let mut flags = [false; 7];
            flags[index] = true;
            assert_eq!(
                switch_blocked_notice(
                    false,
                    PendingRequestFlags {
                        chat: flags[0],
                        gate: flags[1],
                        model: flags[2],
                        context: flags[3],
                        queue_change: flags[4],
                        recovery: flags[5],
                        steer: flags[6],
                    },
                ),
                Some("a request is awaiting acknowledgement; switch not started"),
                "pending request {index} did not block the session switch"
            );
        }
        assert_eq!(
            switch_blocked_notice(false, PendingRequestFlags::default()),
            None,
            "an idle client must be allowed to switch"
        );
    }

    /// `/quit` must not silently drop a queued mutation. Only a clean client
    /// may exit locally; otherwise the notice points at Ctrl-D, which detaches
    /// through the ordered writer instead of aborting the transport.
    #[test]
    fn local_quit_never_abandons_a_queued_mutation() {
        assert!(!mutation_pending_at_shutdown(PendingRequestFlags::default()));
        for index in 0..6 {
            let mut flags = [false; 6];
            flags[index] = true;
            assert!(
                mutation_pending_at_shutdown(PendingRequestFlags {
                    chat: flags[0],
                    gate: flags[1],
                    model: flags[2],
                    context: false,
                    queue_change: flags[3],
                    recovery: flags[4],
                    steer: flags[5],
                }),
                "pending mutation {index} was abandoned by /quit"
            );
        }
    }

    /// The recovery band's `q` chord is documented as a quit, but a pending
    /// gate is a decision the daemon is still waiting on. In the recovery band
    /// the gate band may not be visible, so `q` must fall back to the same
    /// BlockedDetach policy as Ctrl-D rather than bypassing it.
    #[test]
    fn recovery_quit_cannot_bypass_a_pending_gate() {
        let q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        assert_eq!(
            recovery_key_action(q, 19, 7, false),
            Some(InputAction::Detach),
            "the documented recovery quit must still detach"
        );
        assert_eq!(
            recovery_key_action(q, 19, 7, true),
            Some(InputAction::BlockedDetach),
            "recovery quit bypassed the pending-gate guard"
        );
        // Never outside the recovery band; modified / release keys are not it.
        assert_eq!(recovery_key_action(q, 80, 24, false), None);
        assert_eq!(
            recovery_key_action(
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT),
                19,
                7,
                false
            ),
            None
        );
        assert_eq!(
            recovery_key_action(
                KeyEvent::new_with_kind(
                    KeyCode::Char('q'),
                    KeyModifiers::NONE,
                    KeyEventKind::Release
                ),
                19,
                7,
                false
            ),
            None
        );
    }

    #[test]
    fn stop_feedback_distinguishes_delivery_from_interruption() {
        use crate::GenerationState::{Error, Idle};
        use kepik_types::{RpcRequest, RpcResponse};
        let request = RpcRequest::new("stop-fixture", "interrupt", json!({}));
        let acknowledged = RpcResponse::ok(
            &request,
            json!({"accepted": true, "delivery": "accepted", "interrupted": true}),
        );
        let idle = RpcResponse::ok(
            &request,
            json!({"accepted": true, "delivery": "idle", "interrupted": false}),
        );
        let unknown = RpcResponse::ok(&request, json!({"ok": true}));
        let refused = RpcResponse::failure(&request, "interrupt", "fixture-private-detail");
        assert_eq!(stop_response_notice(&acknowledged), None);
        assert_eq!(stop_response_notice(&idle), Some(STOP_IDLE_NOTICE));
        assert_eq!(
            stop_response_notice(&unknown),
            Some(STOP_UNCONFIRMED_NOTICE)
        );
        assert_eq!(
            stop_response_notice(&refused),
            Some("Stop refused by daemon")
        );
        assert_eq!(
            terminal_stop_notice("interrupted", Idle),
            STOP_CONFIRMED_NOTICE
        );
        assert_eq!(terminal_stop_notice("done", Idle), STOP_ENDED_NOTICE);
        assert_eq!(
            terminal_stop_notice("interrupted", Error),
            STOP_ENDED_NOTICE
        );
    }

    #[test]
    fn composer_clear_and_turn_stop_do_not_escape_their_input_scope() {
        let mut view = crate::ViewState::new(80, 24);
        let clear = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        let repeated_escape =
            KeyEvent::new_with_kind(KeyCode::Esc, KeyModifiers::NONE, KeyEventKind::Repeat);
        let alt_escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::ALT);
        assert_eq!(
            route_app_key(clear, &view, false, false),
            InputAction::ClearDraft
        );
        assert_eq!(
            route_app_key(escape, &view, false, false),
            InputAction::Interrupt
        );
        view.generation = crate::GenerationState::Generating;
        assert_eq!(
            route_app_key(clear, &view, false, false),
            InputAction::ClearDraft
        );
        assert_eq!(
            route_app_key(escape, &view, false, false),
            InputAction::Interrupt
        );
        for invalid in [repeated_escape, alt_escape] {
            assert_eq!(
                route_app_key(invalid, &view, false, false),
                InputAction::Ignore
            );
        }
        view.palette = Some(crate::palette::Palette::new());
        assert_eq!(
            route_app_key(clear, &view, false, false),
            InputAction::ClearDraft
        );
        assert_eq!(
            route_app_key(escape, &view, false, false),
            InputAction::Key(escape)
        );
        view.palette = None;
        view.open_help("");
        assert_eq!(
            route_app_key(clear, &view, false, false),
            InputAction::Ignore
        );
        assert_eq!(
            route_app_key(escape, &view, false, false),
            InputAction::Key(escape)
        );
        view.close_help();
        assert_eq!(
            route_app_key(clear, &view, true, false),
            InputAction::Ignore
        );
        assert_eq!(
            route_app_key(escape, &view, true, false),
            InputAction::EndFind { clear: true }
        );
    }

    #[test]
    fn ctrl_o_reports_from_the_composer_and_the_panel_owns_its_own_keys() {
        let mut view = crate::ViewState::new(80, 24);
        let report = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
        let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(
            route_app_key(report, &view, false, false),
            InputAction::Report
        );
        view.report_panel = Some(crate::report::ReportPanel::pending());
        // The panel is dismissible and informational: Esc and every other key
        // stay inside it instead of acting on a hidden composer.
        assert_eq!(
            route_app_key(escape, &view, false, false),
            InputAction::Key(escape)
        );
        assert_eq!(
            route_app_key(report, &view, false, false),
            InputAction::Key(report)
        );
    }

    #[test]
    fn the_report_slash_command_emits_exactly_one_request_for_the_attached_session() {
        // `/report` is the typed form of Ctrl-O; both call this one action.
        assert!(is_report_command("/report"));
        let mut panel = None;
        let mut pending = None;
        let mut calls: Vec<(String, Value)> = Vec::new();
        let notice = crate::report::dispatch_report_action(
            &mut panel,
            &mut pending,
            "session-7",
            crate::report::report_blocked_notice(false, false, false),
            |method, params| {
                calls.push((method.to_owned(), params));
                Ok(json!(11))
            },
        );
        assert_eq!(notice, None, "an attached session is not refused");
        assert_eq!(calls.len(), 1, "one command must emit one request");
        assert_eq!(calls[0].0, crate::report::REPORT_METHOD);
        assert_eq!(calls[0].1, json!({"session_id": "session-7"}));
        assert_eq!(pending, Some(json!(11)));
        assert!(
            panel.is_some_and(|panel| panel.pending),
            "the pending panel must be the only surface claimed"
        );
    }

    #[test]
    fn a_second_report_slash_command_while_pending_emits_nothing() {
        let mut panel = None;
        let mut pending = None;
        let mut calls = 0;
        let send = |method: &str, params: Value| {
            calls += 1;
            assert_eq!(method, crate::report::REPORT_METHOD);
            assert_eq!(params, json!({"session_id": "session-7"}));
            Ok(json!(11))
        };
        assert_eq!(
            crate::report::dispatch_report_action(
                &mut panel,
                &mut pending,
                "session-7",
                None,
                send
            ),
            None
        );
        let notice = crate::report::dispatch_report_action(
            &mut panel,
            &mut pending,
            "session-7",
            None,
            |_, _| {
                calls += 1;
                Ok(json!(12))
            },
        );
        assert_eq!(notice, None);
        assert_eq!(calls, 1, "the pending request must not be duplicated");
        assert_eq!(pending, Some(json!(11)), "the first correlation is kept");
        assert!(panel.is_some_and(|panel| panel.pending));
    }

    #[test]
    fn a_report_slash_command_blocked_by_a_gate_or_surface_emits_nothing() {
        for (modal_open, pending_gate, find_active, expected) in [
            (
                false,
                true,
                false,
                "cannot draft a report while a gate is pending; resolve it first",
            ),
            (
                true,
                false,
                false,
                "cannot draft a report while another surface is open; close it first",
            ),
            (
                false,
                false,
                true,
                "cannot draft a report while another surface is open; close it first",
            ),
        ] {
            let mut panel = None;
            let mut pending = None;
            let mut calls = 0;
            let notice = crate::report::dispatch_report_action(
                &mut panel,
                &mut pending,
                "session-7",
                crate::report::report_blocked_notice(modal_open, pending_gate, find_active),
                |_, _| {
                    calls += 1;
                    Ok(json!(11))
                },
            );
            assert_eq!(notice, Some(expected));
            assert_eq!(calls, 0, "a blocked action must not reach the daemon");
            assert!(panel.is_none() && pending.is_none());
        }
    }

    #[test]
    fn resize_below_gate_band_suppresses_decisions_but_keeps_interrupt() {
        let theme = crate::Theme::load();
        let mut view = crate::ViewState::new(80, 24);
        let mut reducer = crate::ProjectionReducer::default();
        reducer.reduce(
            &kepik_types::WireEvent::new(
                "session",
                1,
                "approve_request",
                json!({"gate_id":"g1", "gate_kind":"approval", "description":"review first"}),
            ),
            &mut view,
            &theme,
        );
        crate::gate_modal::sync(&mut view.gate_modal, reducer.pending_gate.as_ref());
        assert!(view.gate_modal.is_some());
        view.generation = crate::GenerationState::Waiting;
        let allow = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(
            route_app_key(allow, &view, false, true),
            InputAction::Key(allow)
        );
        assert_eq!(
            route_app_key(escape, &view, false, true),
            InputAction::Key(escape)
        );
        view.resize(19, 4, &theme);
        for code in [KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Enter] {
            assert_eq!(
                route_app_key(KeyEvent::new(code, KeyModifiers::NONE), &view, false, true),
                InputAction::Ignore,
                "hidden gate handled {code:?}"
            );
        }
        assert_eq!(
            route_app_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &view,
                false,
                true
            ),
            InputAction::Ignore
        );
        assert_eq!(
            route_app_key(escape, &view, false, true),
            InputAction::Interrupt
        );
        assert_eq!(
            route_app_key(
                KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
                &view,
                false,
                true
            ),
            InputAction::BlockedDetach
        );
        view.resize(19, 5, &theme);
        assert_eq!(
            route_app_key(allow, &view, false, true),
            InputAction::Key(allow)
        );
    }

    #[test]
    fn paste_is_suppressed_by_help_and_non_editing_overlays() {
        let mut view = crate::ViewState::new(80, 24);
        assert!(!suppress_paste(&view));
        view.open_help("");
        assert!(suppress_paste(&view));
        view.close_help();
        crate::inspector::open_tab(&mut view.inspector, crate::inspector::InspectorTab::Queue);
        assert!(suppress_paste(&view));
    }

    #[test]
    fn recovery_quit_outranks_hidden_help_and_switcher() {
        let mut view = crate::ViewState::new(19, 7);
        view.open_help("");
        view.session_switcher = Some(crate::session_switcher::SessionSwitcher::loading(Some(
            "session",
        )));
        assert_eq!(
            route_app_key(
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
                &view,
                false,
                false
            ),
            InputAction::Detach
        );
        assert_eq!(
            route_app_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &view,
                false,
                false
            ),
            InputAction::Ignore
        );
    }

    #[test]
    fn inspector_keys_cannot_edit_a_find_query_or_hidden_composer() {
        let mut view = crate::ViewState::new(80, 24);
        crate::inspector::open_tab(&mut view.inspector, crate::inspector::InspectorTab::Queue);
        // A browsing inspector keeps the global chords; only an ACTIVE row
        // editor owns the keys that would otherwise edit hidden text.
        assert_eq!(
            route_app_key(
                KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
                &view,
                false,
                false
            ),
            InputAction::ToggleActivityDetails
        );
        let inspector = view.inspector.as_mut().expect("inspector open");
        inspector.editing = Some(crate::inspector::QueueEdit {
            qid: "q-1".into(),
            draft: crate::ComposerDraft::from("queued text"),
        });
        for (code, modifiers) in [
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Esc, KeyModifiers::NONE),
            (KeyCode::Char('f'), KeyModifiers::CONTROL),
            (KeyCode::Char('j'), KeyModifiers::CONTROL),
            (KeyCode::Char('z'), KeyModifiers::CONTROL),
            (KeyCode::Char('u'), KeyModifiers::CONTROL),
        ] {
            let key = KeyEvent::new(code, modifiers);
            assert_eq!(
                route_app_key(key, &view, true, false),
                InputAction::Key(key),
                "{code:?} escaped the row editor"
            );
        }
    }

    /// Rank 2 drain-before-paint: a hover storm collapses to the latest
    /// position, so a burst of mouse moves paints once, not once per move.
    #[test]
    fn hover_moves_coalesce_to_the_latest_position() {
        let mut queue = VecDeque::new();
        for column in 0..50 {
            push_coalesced(&mut queue, mouse(MouseEventKind::Moved, column));
        }
        assert_eq!(queue.len(), 1, "hover storm was not coalesced");
        let Event::Mouse(last) = queue.back().unwrap() else {
            panic!("expected a mouse event")
        };
        assert_eq!(last.column, 49);
    }

    /// Coalescing never eats ordered input: keys, clicks, drags and scrolls
    /// keep their exact sequence, and a move only coalesces with an
    /// immediately preceding move.
    #[test]
    fn coalescing_preserves_keys_clicks_drags_and_order() {
        let mut queue = VecDeque::new();
        push_coalesced(&mut queue, mouse(MouseEventKind::Moved, 1));
        push_coalesced(&mut queue, mouse(MouseEventKind::Moved, 2));
        push_coalesced(&mut queue, key('a'));
        push_coalesced(&mut queue, mouse(MouseEventKind::Moved, 3));
        push_coalesced(
            &mut queue,
            mouse(MouseEventKind::Down(crossterm::event::MouseButton::Left), 4),
        );
        push_coalesced(
            &mut queue,
            mouse(MouseEventKind::Drag(crossterm::event::MouseButton::Left), 5),
        );
        push_coalesced(
            &mut queue,
            mouse(MouseEventKind::Drag(crossterm::event::MouseButton::Left), 6),
        );
        push_coalesced(
            &mut queue,
            mouse(MouseEventKind::Up(crossterm::event::MouseButton::Left), 6),
        );
        push_coalesced(&mut queue, mouse(MouseEventKind::Moved, 7));
        push_coalesced(&mut queue, mouse(MouseEventKind::Moved, 8));
        push_coalesced(&mut queue, key('b'));
        assert_eq!(queue.len(), 9, "ordered input was lost: {queue:?}");
        assert!(matches!(queue[0], Event::Mouse(m) if m.column == 2));
        assert!(matches!(queue[1], Event::Key(k) if k.code == KeyCode::Char('a')));
        assert!(matches!(queue[2], Event::Mouse(m) if m.column == 3));
        assert!(
            matches!(queue[3], Event::Mouse(m) if m.kind == MouseEventKind::Down(crossterm::event::MouseButton::Left))
        );
        assert!(matches!(queue[4], Event::Mouse(m) if m.column == 5));
        assert!(matches!(queue[5], Event::Mouse(m) if m.column == 6));
        assert!(
            matches!(queue[6], Event::Mouse(m) if m.kind == MouseEventKind::Up(crossterm::event::MouseButton::Left))
        );
        assert!(matches!(queue[7], Event::Mouse(m) if m.column == 8));
        assert!(matches!(queue[8], Event::Key(k) if k.code == KeyCode::Char('b')));
    }

    /// Rank 8 (8a.1): a replacement restarts the two-row slide, while a
    /// same-gate update leaves the trajectory alone.
    #[test]
    fn gate_replacement_restarts_the_slide_and_same_gate_update_does_not() {
        use crate::motion::{MotionPolicy, SpringRegistry};
        let motion = MotionPolicy::new(true, false, false);
        let mut springs = SpringRegistry::new(motion);
        let mut owner = None;
        let mut scrim = false;
        let a = (kepik_types::GateKind::Approval, "a".to_string());
        let b = (kepik_types::GateKind::Approval, "b".to_string());
        let t0 = std::time::Instant::now();
        gate_entry_springs(
            &mut springs,
            motion,
            true,
            Some(&a),
            &mut owner,
            &mut scrim,
            t0,
        );
        assert_eq!(springs.value("gate.slide", t0), Some(2.0));
        let t1 = t0 + Duration::from_millis(40);
        let mid = springs.value("gate.slide", t1).expect("slide in flight");
        let scrim_mid = springs.value("gate.scrim", t1);
        assert!(
            mid > 0.0 && mid < 2.0,
            "the slide must have advanced: {mid}"
        );
        gate_entry_springs(
            &mut springs,
            motion,
            true,
            Some(&a),
            &mut owner,
            &mut scrim,
            t1,
        );
        assert_eq!(springs.value("gate.slide", t1), Some(mid));
        gate_entry_springs(
            &mut springs,
            motion,
            true,
            Some(&b),
            &mut owner,
            &mut scrim,
            t1,
        );
        assert_eq!(springs.value("gate.slide", t1), Some(2.0));
        assert_eq!(springs.value("gate.scrim", t1), scrim_mid);
    }

    #[test]
    fn gate_entry_offset_strictly_decreases_until_settled_and_never_overshoots() {
        use crate::motion::{MotionPolicy, SpringRegistry};
        let motion = MotionPolicy::new(true, false, false);
        let mut springs = SpringRegistry::new(motion);
        let gate = (kepik_types::GateKind::Approval, "gate".to_string());
        let mut owner: Option<(kepik_types::GateKind, String)> = None;
        let mut scrim = false;
        let t0 = std::time::Instant::now();
        gate_entry_springs(
            &mut springs,
            motion,
            true,
            Some(&gate),
            &mut owner,
            &mut scrim,
            t0,
        );
        let mut previous = springs.value("gate.slide", t0).unwrap();
        assert_eq!(previous, 2.0);
        assert_eq!(springs.velocity("gate.slide", t0), Some(0.0));
        for millis in 1..=1_000 {
            let now = t0 + Duration::from_millis(millis);
            let raw = springs.value("gate.slide", now).unwrap();
            assert!(raw >= 0.0, "overshoot at {millis}ms: {raw}");
            assert!(
                previous == 0.0 || raw < previous,
                "reversal at {millis}ms: {previous} -> {raw}"
            );
            springs.tick(now);
            previous = springs.value("gate.slide", now).unwrap();
        }
        assert_eq!(previous, 0.0);
        assert!(!springs.is_active("gate.slide", t0 + Duration::from_secs(1)));
    }

    #[test]
    fn gate_entry_deterministic_and_reduced_motion_skip_both_springs() {
        use crate::motion::{MotionPolicy, SpringRegistry};
        let gate = (kepik_types::GateKind::Approval, "gate".to_string());
        let now = std::time::Instant::now();
        for motion in [
            MotionPolicy::new(true, false, true),
            MotionPolicy::new(true, true, false),
        ] {
            let mut springs = SpringRegistry::new(motion);
            let mut owner: Option<(kepik_types::GateKind, String)> = None;
            let mut scrim = false;
            gate_entry_springs(
                &mut springs,
                motion,
                true,
                Some(&gate),
                &mut owner,
                &mut scrim,
                now,
            );
            assert_eq!(springs.value("gate.slide", now), None);
            assert_eq!(springs.value("gate.scrim", now), None);
            assert!(!springs.tick(now));
        }
    }

    /// Rank 8 (8a.2): a replacement gate shows pressed=false on the replacement
    /// frame — the old keycap's squish is snapped away, never inherited.
    #[test]
    fn replacement_gate_never_inherits_the_press_squish() {
        use crate::motion::{MotionPolicy, SpringRegistry};
        let motion = MotionPolicy::new(true, false, false);
        let mut springs = SpringRegistry::new(motion);
        let a = (kepik_types::GateKind::Approval, "a".to_string());
        let b = (kepik_types::GateKind::Approval, "b".to_string());
        let t0 = std::time::Instant::now();
        // Keydown on gate A starts the press pulse.
        springs.start("gate.press", motion.scheme().effects_fast(), 0.0, 1.0, t0);
        let mut owner = Some(a.clone());
        let mut started = Some(t0);
        let t1 = t0 + std::time::Duration::from_millis(40);
        // Same gate: the press is still high.
        let raw = gate_press_frame(
            &mut springs,
            motion,
            true,
            Some(&a),
            &mut owner,
            &mut started,
            t1,
        );
        assert!(raw >= 0.5, "the same-gate press must survive: {raw}");
        // Replacement A->B: the replacement frame must show pressed=false,
        // sampled AFTER the owner check (no inherited squish).
        let t2 = t1 + std::time::Duration::from_millis(1);
        let raw = gate_press_frame(
            &mut springs,
            motion,
            true,
            Some(&b),
            &mut owner,
            &mut started,
            t2,
        );
        assert_eq!(
            raw, 0.0,
            "the replacement gate inherited the old keycap's squish"
        );
        assert_eq!(owner, Some(b));
        assert!(started.is_none());
    }

    /// Rank 9 truthfulness follow-up (FA): a clean live terminal edge that
    /// arrives while the bell is MUTED must still be consumed. Otherwise the
    /// armed flag survives and a later `/bell on` rings a phantom BEL for an
    /// OLD terminal edge — a ring caused by the toggle, not a live edge. Drives
    /// the REAL reduce() plus the app consumption helper.
    #[test]
    fn muted_bell_edge_is_consumed_and_cannot_resurrect_on_toggle() {
        let mut reducer = crate::reducer::ProjectionReducer::default();
        let mut view = crate::ViewState::new(80, 24);
        let theme = crate::Theme::load();
        reducer.reduce(
            &kepik_types::WireEvent::new("session", 1, "turn_start", json!({})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &kepik_types::WireEvent::new(
                "session",
                2,
                "turn_end",
                json!({"stop_reason":"done","status":"done"}),
            ),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &kepik_types::WireEvent::new(
                "session",
                3,
                "approve_request",
                json!({"gate_id":"g1","gate_kind":"approval","description":"x"}),
            ),
            &mut view,
            &theme,
        );
        assert!(reducer.should_emit_bell_on_turn_end, "clean edge must arm");
        assert!(reducer.should_emit_bell_on_gate, "new gate must arm");

        // Bell muted: no BEL byte, and BOTH edges must still be consumed.
        assert!(
            !consume_bell_edge(&mut reducer, false, false),
            "a muted bell must not emit a BEL byte"
        );
        assert!(
            !reducer.should_emit_bell_on_turn_end && !reducer.should_emit_bell_on_gate,
            "a muted bell left an armed flag behind"
        );

        // `/bell on` later: nothing is armed, so no phantom BEL can ring.
        assert!(
            !consume_bell_edge(&mut reducer, true, false),
            "a later bell-enable rang a phantom BEL for an old terminal edge"
        );
    }

    /// FA companion: an enabled bell rings once and consumes the edge; a
    /// deterministic run suppresses the BYTE but still consumes the edge so the
    /// consumption contract is identical across motion modes.
    #[test]
    fn enabled_bell_rings_once_and_deterministic_still_consumes() {
        let mut reducer = crate::reducer::ProjectionReducer::default();
        let mut view = crate::ViewState::new(80, 24);
        let theme = crate::Theme::load();
        reducer.reduce(
            &kepik_types::WireEvent::new("session", 1, "turn_start", json!({})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &kepik_types::WireEvent::new(
                "session",
                2,
                "turn_end",
                json!({"stop_reason":"done","status":"done"}),
            ),
            &mut view,
            &theme,
        );
        // Enabled + live: ring once, then the edge is consumed.
        assert!(consume_bell_edge(&mut reducer, true, false));
        assert!(!reducer.should_emit_bell_on_turn_end);
        assert!(!consume_bell_edge(&mut reducer, true, false), "double-rang");

        // A fresh clean edge under deterministic mode: no byte, still consumed.
        reducer.reduce(
            &kepik_types::WireEvent::new("session", 3, "turn_start", json!({})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &kepik_types::WireEvent::new(
                "session",
                4,
                "turn_end",
                json!({"stop_reason":"done","status":"done"}),
            ),
            &mut view,
            &theme,
        );
        assert!(reducer.should_emit_bell_on_turn_end);
        assert!(
            !consume_bell_edge(&mut reducer, true, true),
            "deterministic mode must suppress the BEL byte"
        );
        assert!(
            !reducer.should_emit_bell_on_turn_end,
            "deterministic mode must still consume the edge"
        );
    }

    #[test]
    fn clean_turn_completion_never_pulses_but_the_toast_still_settles() {
        use crate::motion::{MotionPolicy, SpringRegistry};
        let theme = crate::Theme::load();
        let t0 = std::time::Instant::now();

        for policy in [
            MotionPolicy::new(true, false, false),
            MotionPolicy::new(true, true, false),
            MotionPolicy::new(true, false, true),
        ] {
            for frame in [
                json!({"status":"ok","stop_reason":"done"}),
                json!({"status":"error","stop_reason":"done"}),
            ] {
                let mut reducer = crate::reducer::ProjectionReducer::default();
                let mut view = crate::ViewState::new(80, 24);
                reducer.reduce(
                    &kepik_types::WireEvent::new("session", 1, "turn_start", json!({})),
                    &mut view,
                    &theme,
                );
                reducer.reduce(
                    &kepik_types::WireEvent::new("session", 2, "turn_end", frame.clone()),
                    &mut view,
                    &theme,
                );
                let mut springs = SpringRegistry::new(policy);
                let toast = spawn_turn_toast(&mut reducer, &view, &mut springs, policy, t0)
                    .expect("the toast announces every terminal edge");
                assert_eq!(
                    springs.value("turn.toast", t0),
                    Some(if policy.springs_enabled() { 0.0 } else { 1.0 })
                );
                let settled = t0 + Duration::from_millis(500);
                springs.tick(settled);
                let paint = toast.paint(&springs, settled);
                assert_eq!(paint.blend, 1.0, "the pop-in must settle");
                assert_eq!(springs.value("turn.pulse", settled), None);
                assert!(crate::chrome::stop_badge_word(
                    view.stop_reason.as_deref().unwrap_or_default(),
                    crate::capability::GlyphTier::UnicodeSafe,
                )
                .contains("STOP"));
            }
        }
    }

    fn overflowing_transcript_view() -> crate::ViewState {
        let theme = crate::Theme::load();
        let mut view = crate::ViewState::new(80, 24);
        for i in 0..40 {
            view.push_turn(format!("transcript line {i}"), false, &theme);
        }
        view.jump_home();
        view.scroll_down(10);
        view
    }

    #[test]
    fn unified_scroll_honors_editor_recovery_and_palette_focus() {
        let mut view = overflowing_transcript_view();
        let before = view.scroll_offset;
        view.palette = Some(crate::palette::Palette::new());
        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert_eq!(view.palette.as_ref().unwrap().selected, 3);
        scroll::dispatch(&mut view, Scroll::key(KeyCode::Up).unwrap(), false);
        assert_eq!(view.palette.as_ref().unwrap().selected, 2);
        scroll::dispatch(&mut view, Scroll::WheelUp, false);
        assert_eq!(view.palette.as_ref().unwrap().selected, 0);
        assert_eq!(view.scroll_offset, before);
        view.resize(18, 7, &crate::Theme::load());
        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert_eq!(view.palette.as_ref().unwrap().selected, 0);
        view.resize(80, 24, &crate::Theme::load());
        view.palette = None;
        let before_edit = view.scroll_offset;
        let mut inspector = crate::inspector::Inspector::new(crate::inspector::InspectorTab::Queue);
        inspector.editing = Some(crate::inspector::QueueEdit {
            qid: "q0".into(),
            draft: ComposerDraft::from("draft"),
        });
        view.queue_items = (0..6)
            .map(|i| json!({"qid": format!("q{i}"), "text": "queued"}))
            .collect();
        view.inspector = Some(inspector);
        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert_eq!(view.inspector.as_ref().unwrap().selected, 0);
        assert_eq!(view.scroll_offset, before_edit);
    }

    #[test]
    fn unified_scroll_routes_mouse_wheel_to_help_without_leaking_to_transcript() {
        let mut view = overflowing_transcript_view();
        let before_transcript = view.scroll_offset;
        view.open_help("");

        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        let scrolled = view.help.as_ref().unwrap().scroll_offset;
        assert_eq!(scrolled, 3);
        assert_eq!(
            view.scroll_offset, before_transcript,
            "Help wheel scroll must never leak to Transcript"
        );

        scroll::dispatch(&mut view, Scroll::WheelUp, false);
        assert_eq!(view.help.as_ref().unwrap().scroll_offset, 0);
        assert_eq!(view.scroll_offset, before_transcript);
    }

    #[test]
    fn unified_scroll_routes_mouse_wheel_to_inspector_without_leaking_to_transcript() {
        let mut view = overflowing_transcript_view();
        let before_transcript = view.scroll_offset;
        view.queue_items = (0..12)
            .map(|i| json!({"qid": format!("q{i}"), "text": format!("queued {i}"), "state": "queued"}))
            .collect();
        let inspector = crate::inspector::Inspector::new(crate::inspector::InspectorTab::Queue);
        view.inspector = Some(inspector);
        view.inspector.as_mut().unwrap().confirm_cancel = Some("q0".into());
        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert!(view.inspector.as_ref().unwrap().confirm_cancel.is_none());
        assert_eq!(view.inspector.as_ref().unwrap().selected, 3);
        assert_eq!(
            view.scroll_offset, before_transcript,
            "Inspector wheel scroll must never leak to Transcript"
        );

        scroll::dispatch(&mut view, Scroll::WheelUp, false);
        assert_eq!(view.inspector.as_ref().unwrap().selected, 0);
        assert_eq!(view.scroll_offset, before_transcript);

        // Text tab (Debug) scrolls `inspector.scroll` without touching Transcript.
        let mut info_view = overflowing_transcript_view();
        let mut info_inspector =
            crate::inspector::Inspector::new(crate::inspector::InspectorTab::Debug);
        info_inspector.debug = (0..40)
            .map(|i| (format!("key_{i}"), format!("debug value {i}")))
            .collect();
        info_view.inspector = Some(info_inspector);
        scroll::dispatch(&mut info_view, Scroll::WheelDown, false);
        assert_eq!(info_view.inspector.as_ref().unwrap().scroll, 3);
        assert_eq!(info_view.scroll_offset, before_transcript);
    }

    #[test]
    fn unified_scroll_routes_mouse_wheel_to_model_picker_without_leaking_to_transcript() {
        let mut view = overflowing_transcript_view();
        let before_transcript = view.scroll_offset;
        let mut picker = crate::models::ModelPicker::loading(None);
        let payload = json!({
            "models": (0..10).map(|i| json!({"id": format!("model-{i}"), "label": format!("Model {i}")})).collect::<Vec<_>>()
        });
        let (entries, source, detail) = crate::models::parse_catalog(&payload);
        picker.set_catalog(entries, source, detail);
        view.model_picker = Some(picker);

        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert_eq!(
            view.model_picker
                .as_ref()
                .unwrap()
                .selected_entry()
                .map(|e| e.id.as_str()),
            Some("model-3")
        );
        assert_eq!(
            view.scroll_offset, before_transcript,
            "ModelPicker wheel scroll must never leak to Transcript"
        );

        scroll::dispatch(&mut view, Scroll::WheelUp, false);
        assert_eq!(
            view.model_picker
                .as_ref()
                .unwrap()
                .selected_entry()
                .map(|e| e.id.as_str()),
            Some("model-0")
        );
        assert_eq!(view.scroll_offset, before_transcript);
    }

    #[test]
    fn unified_scroll_routes_mouse_wheel_to_session_switcher_without_leaking_to_transcript() {
        let mut view = overflowing_transcript_view();
        let before_transcript = view.scroll_offset;
        let mut switcher = crate::session_switcher::SessionSwitcher::loading(None);
        let payload = json!({
            "sessions": (0..10).map(|i| json!({"session_id": format!("sess-{i}"), "label": format!("Session {i}")})).collect::<Vec<_>>()
        });
        switcher.set_listing(&payload).expect("valid session list");
        view.session_switcher = Some(switcher);

        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert_eq!(
            view.session_switcher
                .as_ref()
                .unwrap()
                .selected_entry()
                .map(|e| e.id.as_str()),
            Some("sess-3")
        );
        assert_eq!(
            view.scroll_offset, before_transcript,
            "SessionSwitcher wheel scroll must never leak to Transcript"
        );

        scroll::dispatch(&mut view, Scroll::WheelUp, false);
        assert_eq!(
            view.session_switcher
                .as_ref()
                .unwrap()
                .selected_entry()
                .map(|e| e.id.as_str()),
            Some("sess-0")
        );
        assert_eq!(view.scroll_offset, before_transcript);
    }

    #[test]
    fn unified_scroll_routes_mouse_wheel_to_gate_preview_and_transcript() {
        let mut view = overflowing_transcript_view();
        let before_transcript = view.scroll_offset;
        let preview = (0..30)
            .map(|i| format!("+line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let gate = kepik_types::PendingGate {
            session_id: "sess-1".into(),
            gate_id: "g1".into(),
            call_id: None,
            kind: kepik_types::GateKind::Approval,
            description: "approve edit".into(),
            fingerprint: None,
            preview: Some(preview),
            options: Vec::new(),
            multiple: false,
        };
        view.gate_modal = Some(crate::gate_modal::GateModal::new(gate));

        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert_eq!(view.gate_modal.as_ref().unwrap().scroll, 3);
        assert_eq!(
            view.scroll_offset, before_transcript,
            "GatePreview wheel scroll must never leak to Transcript"
        );

        view.gate_modal.as_ref().unwrap().scroll_max.set(Some(0));
        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert_eq!(view.gate_modal.as_ref().unwrap().scroll, 0);

        // Close gate: Transcript becomes the active target.
        view.gate_modal = None;
        // Gate-exit ghost suppresses Transcript wheel scrolling.
        scroll::dispatch(&mut view, Scroll::WheelUp, true);
        assert_eq!(view.scroll_offset, before_transcript);
        // Live transcript scrolls cleanly up and down.
        scroll::dispatch(&mut view, Scroll::WheelUp, false);
        assert_eq!(view.scroll_offset, before_transcript - 3);
        scroll::dispatch(&mut view, Scroll::WheelDown, false);
        assert_eq!(view.scroll_offset, before_transcript);
    }
}
