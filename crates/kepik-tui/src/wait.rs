//! M3 Expressive rank 7: presentation-only wait-class policy.
//!
//! The TURN status lane's spinner and words are tied to the REAL daemon wait
//! class (thinking / streaming / tool / gate-ack), halt on resolve and
//! disconnect so motion never lies, and stay readable as glyph+word in
//! monochrome. Everything here is CLIENT presentation state: it is derived
//! from projected daemon facts, never enters the projection reducer
//! (`reducer.rs`), never crosses the wire, and never gates content rendering.
//!
//! The spinner is a DISCRETE glyph loop ([`crate::surface::spinner_glyph`]),
//! NOT a spring — easing braille frames would smear them. It advances at the
//! uniform 500ms (2Hz < WCAG 2.3.3 3Hz) cadence from
//! [`crate::motion::MotionPolicy`], only for live machine waits on a connected
//! link. Deterministic / reduced-motion / motion-off freeze it; the static
//! glyph+word still carries the state. Elapsed and stalled are honest
//! client-observed durations, omitted entirely under deterministic mode.

use crate::gate_modal::GateModal;
use crate::state::GenerationState;
use kepik_types::WireEvent;
use std::time::{Duration, Instant};

/// No daemon frame for this long during a live machine wait reads as stalled.
/// The fact is uncertain (warning voice), never a success or a hard failure.
pub(crate) const STALL_THRESHOLD: Duration = Duration::from_secs(10);

/// The daemon wait class the TURN lane paints. Derived only from real daemon
/// facts; the ordering is the precedence policy (see [`wait_class`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaitClass {
    Idle,
    /// A live turn waiting on the model (starting/finalizing/thinking).
    Thinking,
    /// A live turn streaming text.
    Streaming,
    /// A live turn with at least one unresolved tool call.
    Tool,
    /// A human decision is pending: visually still, no spinner.
    Gate,
    /// A decision was sent and awaits daemon acknowledgement: a machine wait.
    GateAck,
    /// The link is down (disconnected or reconnecting): we cannot see the
    /// daemon, so we never claim a live state. Spinner frozen.
    Offline,
    Suspended,
    Error,
}

impl WaitClass {
    /// Live MACHINE waits earn the spinner (when ambient motion is allowed and
    /// the link is up). A pending human decision ([`Self::Gate`]) is visually
    /// still; idle/suspended/error/offline are not machine waits.
    pub(crate) fn is_live_machine_wait(self) -> bool {
        matches!(
            self,
            Self::Thinking | Self::Streaming | Self::Tool | Self::GateAck
        )
    }
}

/// Pure precedence function for the TURN lane wait class. A pending human
/// gate stays visible even offline (still, awaiting the operator). A sent
/// decision is a machine wait only while connected; otherwise the lane
/// reports a down link. Idle, Suspended and Error are non-live; a live turn
/// ranks unresolved tools above streaming, which ranks above thinking.
pub(crate) fn wait_class(
    generation: GenerationState,
    gate_modal: Option<&GateModal>,
    connected: bool,
    running_tools: usize,
) -> WaitClass {
    if gate_modal.is_some_and(|modal| !modal.sending) {
        return WaitClass::Gate;
    }
    if !connected {
        return WaitClass::Offline;
    }
    if gate_modal.is_some() {
        return WaitClass::GateAck;
    }
    match generation {
        // 4-6. Non-live states stay still even with tools outstanding.
        GenerationState::Idle => WaitClass::Idle,
        GenerationState::Suspended => WaitClass::Suspended,
        GenerationState::Error => WaitClass::Error,
        // 7. A live turn: unresolved tools outrank streaming, which outranks
        // thinking.
        GenerationState::Waiting | GenerationState::Generating => {
            if running_tools > 0 {
                WaitClass::Tool
            } else if generation == GenerationState::Generating {
                WaitClass::Streaming
            } else {
                WaitClass::Thinking
            }
        }
    }
}

/// The authoritative running-tool count: the projected activity rows still in
/// the Running outcome. This is the SAME source the transcript paints, so the
/// TURN word can never drift from the visible rows — including after an attach
/// replay, which the reducer folds into the projection before this is read.
/// Presentation-only: reads the view, never writes it.
pub(crate) fn projected_running_tools(view: &crate::state::ViewState) -> usize {
    view.projected_running_tools()
}

/// Presentation-only facts the TURN lane paints, built once per frame in the
/// app loop. The default carries no time-dependent values, so a renderer that
/// never sets facts (tests, static callers) keeps the exact legacy bytes.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct WaitFacts {
    /// Unresolved tool calls this turn (mirrors the projected activity rows).
    pub(crate) running_tools: usize,
    /// Whether the spinner may animate this frame (ambient motion allowed AND
    /// a live machine wait AND a connected link). When false the lane paints
    /// the static glyph byte-identical to the legacy deterministic frame.
    pub(crate) spinner_live: bool,
    /// Client-observed wait duration since the live wait began. `None` under
    /// deterministic mode (byte-stability) or when not in a live machine wait.
    pub(crate) elapsed: Option<Duration>,
    /// Time since the last daemon frame, once past [`STALL_THRESHOLD`]. `None`
    /// under deterministic mode, when not stalled, or when not a live wait.
    pub(crate) stalled: Option<Duration>,
}

/// Presentation-only wait tracker owning the client-observed wait/stall clocks
/// and wait-class transition detection. The running-tool count is NOT mirrored
/// here: it is derived from the projected Running activity rows
/// ([`projected_running_tools`]) — the SAME source the transcript paints — so
/// the TURN word can never drift from the visible rows, including after an
/// attach replay (which the reducer folds into the projection). It never writes
/// projection state.
pub(crate) struct WaitTracker {
    /// Last derived class, for transition detection.
    class: WaitClass,
    /// When the current live machine-wait episode began (client-observed).
    wait_started: Option<Instant>,
    /// When the last daemon frame arrived (any event resets the stall clock).
    last_frame: Instant,
}

impl WaitTracker {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            class: WaitClass::Idle,
            wait_started: None,
            last_frame: now,
        }
    }

    /// Refresh the client-observed stall clock on any live daemon frame. The
    /// running-tool count is derived from the projected Running rows
    /// ([`projected_running_tools`]), not mirrored here, so it cannot drift from
    /// the transcript (including attach replay).
    pub(crate) fn observe(&mut self, _event: &WireEvent, now: Instant) {
        self.last_frame = now;
    }

    /// Reset the client-observed clocks on (re)attach / session switch. The
    /// running-tool count is read from the freshly replayed projection, so it
    /// is correct immediately after attach without re-observing live events.
    pub(crate) fn reset(&mut self, now: Instant) {
        self.class = WaitClass::Idle;
        self.wait_started = None;
        self.last_frame = now;
    }

    /// Derive the current class, returning `(class, changed)`. On any
    /// transition the caller resets the spinner phase so each wait begins
    /// fresh. Entering the live machine-wait set from a non-live state starts
    /// the client-observed wait clock; leaving it clears the clock. Live->live
    /// transitions keep the clock (one continuous wait episode).
    pub(crate) fn derive(
        &mut self,
        generation: GenerationState,
        gate_modal: Option<&GateModal>,
        connected: bool,
        running_tools: usize,
        now: Instant,
    ) -> (WaitClass, bool) {
        let class = wait_class(generation, gate_modal, connected, running_tools);
        let changed = class != self.class;
        if changed {
            if class.is_live_machine_wait() {
                // Entering the live set from a non-live state starts a fresh
                // client-observed wait; live->live keeps the same episode.
                if !self.class.is_live_machine_wait() {
                    self.wait_started = Some(now);
                }
            } else {
                self.wait_started = None;
            }
            self.class = class;
        }
        (class, changed)
    }

    /// Client-observed wait duration, or `None` outside a live wait episode.
    pub(crate) fn elapsed(&self, now: Instant) -> Option<Duration> {
        self.wait_started.map(|start| now.duration_since(start))
    }

    /// Time without a daemon frame during this live wait, once past the
    /// stall threshold. Time spent idle, at a human gate, or offline does
    /// not count toward a stall in the next episode.
    pub(crate) fn stalled(&self, now: Instant) -> Option<Duration> {
        let quiet = now.duration_since(self.last_frame.max(self.wait_started?));
        (quiet >= STALL_THRESHOLD).then_some(quiet)
    }

    /// Whole-second facts have independent origins. A provider delta resets
    /// only the stall clock, so its boundary can fall between elapsed ticks.
    pub(crate) fn next_change(&self, now: Instant) -> Option<Instant> {
        let start = self.wait_started?;
        let quiet_start = self.last_frame.max(start);
        let next_second = |origin: Instant| {
            origin + Duration::from_secs(now.duration_since(origin).as_secs() + 1)
        };
        Some(next_second(start).min(next_second(quiet_start).max(quiet_start + STALL_THRESHOLD)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ViewState;
    use kepik_types::{GateKind, PendingGate};
    use serde_json::json;
    use serde_json::Value;

    fn gate(sending: bool) -> GateModal {
        let mut modal = GateModal::new(PendingGate {
            gate_id: "1".into(),
            session_id: "s".into(),
            kind: GateKind::Approval,
            description: "run cargo test".into(),
            call_id: None,
            fingerprint: None,
            preview: None,
            options: Vec::new(),
            multiple: false,
        });
        modal.sending = sending;
        modal
    }

    #[test]
    fn only_live_machine_waits_earn_the_spinner() {
        for class in [
            WaitClass::Thinking,
            WaitClass::Streaming,
            WaitClass::Tool,
            WaitClass::GateAck,
        ] {
            assert!(class.is_live_machine_wait(), "{class:?} should be live");
        }
        for class in [
            WaitClass::Idle,
            WaitClass::Gate,
            WaitClass::Offline,
            WaitClass::Suspended,
            WaitClass::Error,
        ] {
            assert!(!class.is_live_machine_wait(), "{class:?} should be still");
        }
    }

    #[test]
    fn wait_class_precedence_is_human_gate_then_offline_then_ack_then_state() {
        use GenerationState::*;
        let pending = gate(false);
        let sending = gate(true);
        // A human gate outranks even a down link and a running tool.
        assert_eq!(
            wait_class(Generating, Some(&pending), false, 3),
            WaitClass::Gate
        );
        assert_eq!(
            wait_class(Generating, Some(&sending), true, 3),
            WaitClass::GateAck
        );
        // A down link outranks any generation state or tool count.
        assert_eq!(wait_class(Generating, None, false, 3), WaitClass::Offline);
        assert_eq!(wait_class(Waiting, None, false, 0), WaitClass::Offline);
        assert_eq!(wait_class(Idle, None, false, 0), WaitClass::Offline);
        // Non-live states stay still even with tools outstanding.
        assert_eq!(wait_class(Idle, None, true, 0), WaitClass::Idle);
        assert_eq!(wait_class(Suspended, None, true, 2), WaitClass::Suspended);
        assert_eq!(wait_class(Error, None, true, 2), WaitClass::Error);
        // A live turn: tools outrank streaming, which outranks thinking.
        assert_eq!(wait_class(Generating, None, true, 2), WaitClass::Tool);
        assert_eq!(wait_class(Waiting, None, true, 2), WaitClass::Tool);
        assert_eq!(wait_class(Generating, None, true, 0), WaitClass::Streaming);
        assert_eq!(wait_class(Waiting, None, true, 0), WaitClass::Thinking);
    }

    #[test]
    fn running_count_derives_from_projected_rows_including_attach_replay() {
        let theme = crate::theme::Theme::stock_for_tests(crate::theme::ThemeMode::Dark);
        let mut reducer = crate::reducer::ProjectionReducer::default();
        let mut view = ViewState::new(80, 24);
        let sequence: Vec<(&str, Value)> = vec![
            ("turn_start", json!({})),
            ("tool", json!({"call_id": "a", "tool": "read"})),
            ("tool", json!({"call_id": "b", "tool": "exec"})),
            (
                "result",
                json!({"call_id": "a", "status": "succeeded", "executed": true}),
            ),
            // An unpaired result resolves nothing (no matching activity row).
            ("result", json!({"call_id": "ghost", "status": "succeeded"})),
            // Re-running the same call id keeps a single running row.
            ("tool", json!({"call_id": "a", "tool": "read"})),
            ("result", json!({"call_id": "a", "status": "succeeded"})),
            ("turn_end", json!({"reason": "done", "status": "done"})),
            ("turn_start", json!({})),
            ("tool", json!({"call_id": "c", "tool": "write"})),
            // turn_end sweeps the still-running call to interrupted.
            ("turn_end", json!({"reason": "done"})),
        ];
        for (n, (kind, payload)) in sequence.into_iter().enumerate() {
            let event = WireEvent::new("session", n as u64 + 1, kind, payload);
            reducer.reduce(&event, &mut view, &theme);
            let projected = view
                .entries
                .iter()
                .filter(|entry| {
                    entry.id.starts_with("activity:")
                        && crate::tool_grouping::classify_status(entry.status.as_deref())
                            == crate::tool_grouping::Outcome::Running
                })
                .count();
            assert_eq!(
                projected_running_tools(&view),
                projected,
                "running count drifted after {kind}"
            );
            if matches!(
                view.generation,
                GenerationState::Waiting | GenerationState::Generating
            ) && projected > 0
            {
                assert_eq!(
                    wait_class(view.generation, None, true, projected_running_tools(&view)),
                    WaitClass::Tool
                );
            }
        }
        // REGRESSION (adversarial review CONFIRMED medium): a mid-turn attach
        // replay with an open tool call must surface Tool, not Thinking. The
        // reducer folds replay into the projection; the derived count reads it.
        // The old live-only mirror reset to 0 on attach and mislabeled the word.
        let mut reducer = crate::reducer::ProjectionReducer::default();
        let mut view = ViewState::new(80, 24);
        let replay = vec![
            WireEvent::new("s", 1, "turn_start", json!({})),
            WireEvent::new("s", 2, "tool", json!({"call_id": "open", "tool": "exec"})),
        ];
        reducer.reduce_replay(&replay, &mut view, &theme);
        reducer
            .apply_attach_result(&json!({"running": true}), &mut view, &theme)
            .unwrap();
        assert!(
            projected_running_tools(&view) > 0,
            "replayed open tool must count after attach"
        );
        assert_eq!(
            wait_class(view.generation, None, true, projected_running_tools(&view)),
            WaitClass::Tool,
            "mid-turn attach with an open tool must read Tool, not Thinking/Streaming"
        );
    }

    #[test]
    fn next_change_follows_elapsed_and_stall_boundaries_independently() {
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        let mut tracker = WaitTracker::new(start);
        assert_eq!(tracker.next_change(start), None);
        tracker.derive(GenerationState::Waiting, None, true, 0, start);
        tracker.observe(&WireEvent::live("s", 1, "text", json!({})), time(470));
        assert_eq!(tracker.next_change(time(491)), Some(time(1000)));
        assert_eq!(tracker.next_change(time(10_020)), Some(time(10_470)));
        assert_eq!(tracker.next_change(time(10_470)), Some(time(11_000)));
        tracker.derive(GenerationState::Idle, None, true, 0, time(10_550));
        assert_eq!(tracker.next_change(time(10_551)), None);
    }

    #[test]
    fn elapsed_and_stalled_are_honest_client_observed_durations() {
        let now = Instant::now();
        let mut tracker = WaitTracker::new(now);
        let (class, changed) = tracker.derive(GenerationState::Waiting, None, true, 0, now);
        assert_eq!(class, WaitClass::Thinking);
        assert!(changed);
        assert_eq!(tracker.elapsed(now), Some(Duration::ZERO));
        let later = now + Duration::from_secs(3);
        assert_eq!(tracker.elapsed(later), Some(Duration::from_secs(3)));
        // Below the threshold there is no stall fact.
        assert_eq!(tracker.stalled(now + Duration::from_secs(9)), None);
        assert_eq!(
            tracker.stalled(now + Duration::from_secs(10)),
            Some(Duration::from_secs(10))
        );
        // Any daemon frame resets the stall clock.
        tracker.observe(
            &WireEvent::new("s", 1, "text", json!({"text": "x"})),
            now + Duration::from_secs(12),
        );
        assert_eq!(tracker.stalled(now + Duration::from_secs(13)), None);
        // Leaving the live set clears the wait clock.
        tracker.derive(
            GenerationState::Idle,
            None,
            true,
            0,
            now + Duration::from_secs(14),
        );
        assert_eq!(tracker.elapsed(now + Duration::from_secs(15)), None);
    }

    #[test]
    fn class_transitions_signal_the_spinner_and_manage_the_wait_clock() {
        let now = Instant::now();
        let mut tracker = WaitTracker::new(now);
        let (class, changed) = tracker.derive(GenerationState::Waiting, None, true, 0, now);
        assert_eq!(class, WaitClass::Thinking);
        assert!(changed);
        // Live -> live keeps the wait clock (one episode) but still signals a
        // transition so the spinner phase resets.
        let t1 = now + Duration::from_secs(2);
        let (class, changed) = tracker.derive(GenerationState::Generating, None, true, 0, t1);
        assert_eq!(class, WaitClass::Streaming);
        assert!(changed);
        assert_eq!(tracker.elapsed(t1), Some(Duration::from_secs(2)));
        // Disconnect halts the wait and clears the clock.
        let t2 = now + Duration::from_secs(3);
        let (class, changed) = tracker.derive(GenerationState::Generating, None, false, 0, t2);
        assert_eq!(class, WaitClass::Offline);
        assert!(changed);
        assert_eq!(tracker.elapsed(t2), None);
        // Reattach with a running fact starts a fresh wait.
        let t3 = now + Duration::from_secs(4);
        tracker.reset(t3);
        let (class, changed) = tracker.derive(GenerationState::Waiting, None, true, 0, t3);
        assert_eq!(class, WaitClass::Thinking);
        assert!(changed);
        assert_eq!(tracker.elapsed(t3), Some(Duration::ZERO));
    }

    #[test]
    fn stall_clock_starts_with_the_live_episode_and_clears_offline() {
        let now = Instant::now();
        let start = now + Duration::from_secs(90);
        let mut tracker = WaitTracker::new(now);
        tracker.derive(GenerationState::Waiting, None, true, 0, start);
        assert_eq!(tracker.stalled(start), None);
        assert_eq!(
            tracker.stalled(start + STALL_THRESHOLD - Duration::from_millis(1)),
            None
        );
        tracker.derive(
            GenerationState::Generating,
            None,
            true,
            1,
            start + STALL_THRESHOLD,
        );
        for secs in 10..=12 {
            let duration = Duration::from_secs(secs);
            assert_eq!(tracker.stalled(start + duration), Some(duration));
        }
        let sending = gate(true);
        let offline = start + Duration::from_secs(13);
        assert_eq!(
            tracker
                .derive(
                    GenerationState::Generating,
                    Some(&sending),
                    false,
                    1,
                    offline
                )
                .0,
            WaitClass::Offline
        );
        assert_eq!(tracker.stalled(offline), None);
        assert_eq!(tracker.elapsed(offline), None);
    }

    #[test]
    fn default_facts_carry_no_time_dependent_values() {
        let facts = WaitFacts::default();
        assert_eq!(facts.elapsed, None);
        assert_eq!(facts.stalled, None);
        assert!(!facts.spinner_live);
        assert_eq!(facts.running_tools, 0);
    }
}
