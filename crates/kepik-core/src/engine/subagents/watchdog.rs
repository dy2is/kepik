//! M8d-d1-scout — the subagent watchdog: injectable-clock stall detection
//! and budget enforcement as a pure state machine (no I/O, no tasks, no
//! provider). Folded from `kern/engine/subagents.py` `_stall_watchdog` /
//! `_wd_guarded` and the `run_subagent` race.
//!
//! Contract, unchanged from the frozen oracle:
//! - A stall fires ONLY after the stall window with no observable progress
//!   (streamed text/thinking/tool-label or a live-request count delta) —
//!   active work resets the clock. The window is `KEPIK_SUBAGENT_STALL_S`
//!   when set, else [`DEFAULT_STALL_WINDOW_S`]; an override must be a finite
//!   number of seconds inside [`MIN_STALL_WINDOW_S`]..=[`MAX_STALL_WINDOW_S`]
//!   and a malformed value is REFUSED, never silently replaced by the default.
//!   The live executor does not yet drive this watchdog (no stall poller is
//!   wired in `subagent_exec.rs`), so today the knob changes the state machine
//!   and its tests, not a running child. `from_env` is the constructor the
//!   executor must call once the poller lands.
//! - Queue time is NOT idle time: while the child waits for a permit, every
//!   poll refreshes the progress stamp, and the wall-clock budget deadline is
//!   stamped at permit ACQUISITION, never at spawn (h127 C1).
//! - Wall-clock and token ceilings are checked BEFORE the stall window; they
//!   kill as CONTRACT events whose error lines start with "budget".
//! - A watchdog that CRASHES is never a death sentence: the guarded fold
//!   swallows the fault, traces it, and keeps polling; the race classifies a
//!   watchdog exit without a stall/breaker/budget diagnosis as "re-wait the
//!   body alone" (the 2026-10-04 murder-bug fix).
//!
//! All times are SECONDS (injectable `f64` clocks, no `Instant`).

use serde_json::Value;

use super::{
    FinishJournaled, FinishLedger, SubagentFinishRow, Trace, STEP_FINISH, STEP_RELEASE,
    STEP_SALVAGE,
};

/// Default stall window, used when `KEPIK_SUBAGENT_STALL_S` is unset.
pub(crate) const DEFAULT_STALL_WINDOW_S: f64 = 240.0;

/// The environment knob that overrides the stall window.
pub(crate) const STALL_WINDOW_ENV: &str = "KEPIK_SUBAGENT_STALL_S";

/// Smallest accepted override. A zero or negative window would kill the child
/// on its first poll, so it is a configuration error, not a shortcut.
pub(crate) const MIN_STALL_WINDOW_S: f64 = 1.0;

/// Largest accepted override (one day). Beyond this the window no longer
/// guards against a hang; it silently permits one.
pub(crate) const MAX_STALL_WINDOW_S: f64 = 86_400.0;

/// Why a configured stall window was refused.
///
/// A refusal is an ERROR the caller must surface: replacing a malformed value
/// with the default would hide an operator typo behind a four-minute hang.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StallWindowRefusal {
    /// `env::var` would report this as unset and select the default.
    NotUnicode,
    Empty,
    NotANumber,
    OutOfBounds,
}

impl std::fmt::Display for StallWindowRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotUnicode => write!(f, "{STALL_WINDOW_ENV} must be valid UTF-8"),
            Self::Empty => write!(f, "{STALL_WINDOW_ENV} must not be empty"),
            Self::NotANumber => write!(f, "{STALL_WINDOW_ENV} must be a number of seconds"),
            Self::OutOfBounds => write!(
                f,
                "{STALL_WINDOW_ENV} must be within {MIN_STALL_WINDOW_S}..={MAX_STALL_WINDOW_S} seconds"
            ),
        }
    }
}

impl std::error::Error for StallWindowRefusal {}

/// Resolve the stall window from a raw `KEPIK_SUBAGENT_STALL_S` value.
///
/// `None` (unset) selects [`DEFAULT_STALL_WINDOW_S`]. A present value must
/// parse as a finite number of seconds inside
/// [`MIN_STALL_WINDOW_S`]..=[`MAX_STALL_WINDOW_S`]; everything else is
/// refused so the caller can fail closed instead of running with a window the
/// operator never asked for.
pub(crate) fn parse_stall_window(raw: Option<&str>) -> Result<f64, StallWindowRefusal> {
    let Some(raw) = raw else {
        return Ok(DEFAULT_STALL_WINDOW_S);
    };
    let text = raw.trim();
    if text.is_empty() {
        return Err(StallWindowRefusal::Empty);
    }
    let seconds: f64 = text.parse().map_err(|_| StallWindowRefusal::NotANumber)?;
    if !seconds.is_finite() || !(MIN_STALL_WINDOW_S..=MAX_STALL_WINDOW_S).contains(&seconds) {
        return Err(StallWindowRefusal::OutOfBounds);
    }
    Ok(seconds)
}

/// Read [`STALL_WINDOW_ENV`] from the process environment.
///
/// A non-Unicode value is refused too: `env::var` maps it to `None`, which
/// would silently select the default.
pub(crate) fn stall_window_from_env() -> Result<f64, StallWindowRefusal> {
    match std::env::var_os(STALL_WINDOW_ENV) {
        None => Ok(DEFAULT_STALL_WINDOW_S),
        Some(value) => match value.to_str() {
            Some(text) => parse_stall_window(Some(text)),
            None => Err(StallWindowRefusal::NotUnicode),
        },
    }
}

/// The h194-m mark that the watchdog is driving the shutdown, so the dying
/// body's own cancelled-handler stays SILENT and the outer kill path owns
/// the ONE `subagent_finish` (salvage first).
pub(crate) const WATCHDOG_KILL_MARK: &str = "watchdog_kill";

/// One observable at a poll instant. The oracle's progress signals are the
/// stream (text/thinking/tool-label) and a live-request count delta.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ProgressEvent {
    /// A poll tick with nothing observable since the previous one.
    IdleTick { at: f64 },
    /// Observable progress (streamed output or a request-count delta):
    /// refreshes the idle clock.
    Progress { at: f64 },
}

impl ProgressEvent {
    fn at(self) -> f64 {
        match self {
            ProgressEvent::IdleTick { at } => at,
            ProgressEvent::Progress { at } => at,
        }
    }
}

/// What the runner knows at a poll instant.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WatchdogRuntime {
    /// `None` while queued for a permit: queue time is NOT idle time.
    pub granted_at: Option<f64>,
    /// Wall-clock budget deadline, stamped at permit acquisition (h127 C1).
    pub deadline_s: Option<f64>,
    /// Token ceiling (`max_tokens`); `used > max` is a budget kill.
    pub max_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WatchdogDecision {
    /// Keep polling (still queued, or making observable progress).
    Polling,
    /// `idle_for_s >= stall window` with no observable progress after grant.
    Stall { idle_for_s: f64 },
    /// Wall-clock budget deadline reached (checked BEFORE the stall window).
    BudgetDeadline { timeout_s: f64 },
    /// Token ceiling exceeded (checked BEFORE the stall window).
    BudgetTokens { used: u64, max_tokens: u64 },
}

impl WatchdogDecision {
    /// True for the genuine kill orders the race acts on (stall/budget); a
    /// `Polling` iteration just keeps the babysitter alive.
    pub(crate) fn is_kill(&self) -> bool {
        !matches!(self, WatchdogDecision::Polling)
    }
}

/// The babysitter's injectable-clock state.
#[derive(Debug, Clone)]
pub(crate) struct WatchdogState {
    /// Stamp of the last observable progress (or the last queued refresh).
    pub last_progress: f64,
    pub window_s: f64,
}

impl WatchdogState {
    /// Construct from the process environment: the constructor every runner
    /// must use so `KEPIK_SUBAGENT_STALL_S` actually applies.
    ///
    /// A malformed or out-of-range value is REFUSED (fail closed) instead of
    /// falling back to the default window.
    pub(crate) fn from_env(now: f64) -> Result<Self, StallWindowRefusal> {
        Ok(Self::with_window(now, stall_window_from_env()?))
    }

    /// Explicit stall window (an injected value, or a validated env override).
    pub(crate) fn with_window(now: f64, window_s: f64) -> Self {
        Self {
            last_progress: now,
            window_s,
        }
    }

    /// One babysitter iteration (the oracle `_stall_watchdog` loop body,
    /// minus the sleep). Decision order is the oracle's exactly:
    /// queued-refresh -> deadline -> tokens -> progress -> stall.
    pub(crate) fn poll(
        &mut self,
        event: ProgressEvent,
        runtime: &WatchdogRuntime,
        tokens_used: u64,
    ) -> WatchdogDecision {
        match event {
            // Queue time is NOT idle time: every queued poll refreshes the
            // progress stamp, so a queued child can never stall.
            ProgressEvent::IdleTick { at } if runtime.granted_at.is_none() => {
                self.last_progress = at;
                return WatchdogDecision::Polling;
            }
            _ => {}
        }
        let now = event.at();
        // Wall-clock budget BEFORE the stall window (the oracle checks the
        // deadline first).
        if let Some(deadline) = runtime.deadline_s {
            if now >= deadline {
                let timeout_s = deadline - runtime.granted_at.unwrap_or(self.last_progress);
                return WatchdogDecision::BudgetDeadline { timeout_s };
            }
        }
        if let Some(max_tokens) = runtime.max_tokens {
            if tokens_used > max_tokens {
                return WatchdogDecision::BudgetTokens {
                    used: tokens_used,
                    max_tokens,
                };
            }
        }
        match event {
            ProgressEvent::Progress { at } => {
                self.last_progress = at;
                WatchdogDecision::Polling
            }
            ProgressEvent::IdleTick { at } => {
                let idle_for_s = at - self.last_progress;
                if idle_for_s >= self.window_s {
                    WatchdogDecision::Stall { idle_for_s }
                } else {
                    WatchdogDecision::Polling
                }
            }
        }
    }
}

/// The error line a stall kill journals.
pub(crate) fn stall_error(idle_for_s: f64) -> String {
    format!("stalled {}s with no progress", idle_for_s as i64)
}

/// The error line a wall-clock budget kill journals.
pub(crate) fn budget_deadline_error(timeout_s: f64) -> String {
    format!(
        "budget timeout: exceeded the timeout_s={:.0}s wall-clock budget while running",
        timeout_s
    )
}

/// The error line a token-ceiling kill journals.
pub(crate) fn budget_tokens_error(used: u64, max_tokens: u64) -> String {
    format!("budget tokens: {used} used > max_tokens={max_tokens}")
}

/// True when a preset entry error is a WATCHDOG DIAGNOSIS (`stalled*`,
/// `breaker*`, `budget*`): the race then treats the watchdog exit as the
/// kill order. A watchdog exit WITHOUT one must re-wait the body alone.
pub(crate) fn is_kill_diagnosis(error: Option<&str>) -> bool {
    error.is_some_and(|line| {
        line.starts_with("stalled") || line.starts_with("breaker") || line.starts_with("budget")
    })
}

/// The race outcome (oracle `run_subagent` + `_wd_guarded`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RaceResolution {
    /// The body finished first: its own handler owns the finish row.
    BodyFinished,
    /// The watchdog exited WITH a diagnosis: the outer kill path (salvage ->
    /// release -> ONE finish) drives the shutdown.
    Kill,
    /// The watchdog exited WITHOUT a diagnosis (crash/premature exit):
    /// cancel the dead babysitter, re-wait the body ALONE — never cancel the
    /// body here (the 2026-10-04 six-subagent murder bug).
    RewaitBody,
}

/// Classify the race: did the body finish, or did the watchdog exit — and
/// was that exit a genuine diagnosis?
pub(crate) fn race_resolution(body_done: bool, error_preset: Option<&str>) -> RaceResolution {
    if body_done {
        return RaceResolution::BodyFinished;
    }
    if is_kill_diagnosis(error_preset) {
        RaceResolution::Kill
    } else {
        RaceResolution::RewaitBody
    }
}

/// A fault inside one poll step (the crash the guard must swallow).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WatchdogFault {
    pub cause: String,
}

/// The guarded babysitter fold (`_wd_guarded`): drives precomputed poll
/// steps; a faulting step is swallowed and traced — polling CONTINUES —
/// because a crashing watchdog is never a kill order. Only the body
/// finishing or a genuine kill decision (stall/budget) ends the guard.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum GuardExit {
    /// The body completed on its own; the child's own handler emits.
    ChildDone,
    /// The first genuine kill decision reached.
    Decision(WatchdogDecision),
    /// The fold ran out of polls without the child finishing or a genuine
    /// kill — the "exited unstalled" state the race then re-waits on the
    /// body alone.
    StoppedUnstalled,
}

pub(crate) fn guarded_watchdog(
    iterations: impl IntoIterator<Item = Result<WatchdogDecision, WatchdogFault>>,
    mut body_done: impl FnMut() -> bool,
    swallowed: &mut Vec<WatchdogFault>,
) -> GuardExit {
    for step in iterations {
        // The body finishing first ends the guard cleanly — even mid-fault
        // sequence (the race polls the body before acting on any decision).
        if body_done() {
            return GuardExit::ChildDone;
        }
        match step {
            Ok(decision) => {
                if decision.is_kill() {
                    return GuardExit::Decision(decision);
                }
            }
            Err(fault) => {
                // A crashing watchdog is NEVER a kill order: trace and keep
                // polling.
                swallowed.push(fault);
            }
        }
    }
    GuardExit::StoppedUnstalled
}

/// Outcome of the h194-m kill terminal path.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KillPathOutcome {
    /// `{handle}_report.md` — the caller prefixes the session scratch dir
    /// before writing the bytes (the fold stays path-pure).
    pub report_path: Option<String>,
    pub finish_journaled: FinishJournaled,
    /// Probe: was the lease still held WHILE the salvage step ran? (permit
    /// release must come LAST — the lease protects the salvage step).
    pub permit_held_during_salvage: bool,
    /// The rendered report body (the finish row's file content).
    pub body: String,
}

/// The watchdog-kill terminal path (oracle `run_subagent` watchdog branch),
/// folded: salvage FIRST, then release the permit, then journal the ONE
/// finish row LAST (the ledger suppresses any duplicate from the dying
/// body's own handler). Every step is injectable so the contract is testable
/// without an event loop.
// The arg count mirrors the oracle's inline closure captures; each input is a
// separate contract fact (handle/task/error/counters + the permit probes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_kill_path(
    journal: &mut Vec<Value>,
    ledger: &mut FinishLedger,
    trace: &mut Trace,
    handle: &str,
    task: &str,
    error_text: &str,
    requests: usize,
    steps_cap: usize,
    salvaged_text: &str,
    permit_leased: impl Fn() -> bool,
    permit_release: impl FnOnce(),
) -> KillPathOutcome {
    // SALVAGE FIRST — the finish row must carry the real report pointer, and
    // the permit is still held while the salvage runs (the lease protects the
    // salvage step; G5-C46).
    let permit_held_during_salvage = permit_leased();
    let body = timeout_report_body(handle, task, error_text, requests, steps_cap, salvaged_text);
    let report_path = format!("{handle}_report.md");
    trace.push(STEP_SALVAGE);
    // RELEASE the permit (the child is terminal; no budget may be consumed
    // on its behalf anymore).
    permit_release();
    trace.push(STEP_RELEASE);
    // FINISH LAST — exactly one row, through the ledger.
    let finish_journaled = ledger.emit(
        journal,
        SubagentFinishRow {
            handle: handle.to_owned(),
            result: None,
            report_path: Some(report_path.clone()),
            error: Some(error_text.to_owned()),
            requests: Some(requests as i64),
            report_ok: None,
        },
    );
    if finish_journaled == FinishJournaled::Emitted {
        trace.push(STEP_FINISH);
    }
    KillPathOutcome {
        report_path: Some(report_path),
        finish_journaled,
        permit_held_during_salvage,
        body,
    }
}

/// The `sub_..._report.md` body the kill path renders (oracle
/// `# Subagent Report ({hid}) — SALVAGED AFTER TIMEOUT`).
pub(crate) fn timeout_report_body(
    handle: &str,
    task: &str,
    error_text: &str,
    requests: usize,
    steps_cap: usize,
    salvaged_text: &str,
) -> String {
    let body_text = if salvaged_text.trim().is_empty() {
        "(no artefacts produced before the watchdog fired — the child was still in its read loop at timeout)"
    } else {
        salvaged_text.trim()
    };
    format!(
        "# Subagent Report ({handle}) — SALVAGED AFTER TIMEOUT\n\
         Task: {task}\n\
         Error: {error_text} at step {requests}/{steps_cap}\n\n\
         {body_text}"
    )
}

// ==========================================================================
// w29 — monotonic-clock hardening for the stall/budget windows
// ==========================================================================

/// A forward-only instant source guard for every stall/budget window.
///
/// All watchdog times are seconds and MUST be sampled from a monotonic
/// clock (`CLOCK_MONOTONIC` / `Instant`); a wall-clock sample can step
/// backwards (NTP correction, suspend/resume rewind) and would silently
/// reset an idle window (forged progress) or invert an `elapsed` delta.
/// [`MonotonicClock::observe`] clamps every non-monotonic sample to the
/// highest instant seen so far, so a backwards wall-clock jump can neither
/// fabricate progress nor cancel a genuine stall window. A FORWARD jump is
/// deliberately not clamped: a real stall must still be detected, so the
/// caller is still required to feed monotonic instants — this guard makes
/// the backwards case structurally harmless, it does not excuse wall clocks.
#[derive(Debug, Clone)]
pub(crate) struct MonotonicClock {
    last: f64,
    /// Number of non-monotonic (clamped) samples since construction.
    clamped: u64,
}

impl MonotonicClock {
    pub(crate) fn new(at: f64) -> Self {
        Self {
            last: at,
            clamped: 0,
        }
    }

    /// Highest instant observed so far.
    pub(crate) fn last(&self) -> f64 {
        self.last
    }

    /// Non-monotonic samples clamped since construction.
    pub(crate) fn clamped_samples(&self) -> u64 {
        self.clamped
    }

    /// Admit one sampled instant, clamping it to the monotonic front.
    /// A sample strictly below the current front is counted and discarded.
    pub(crate) fn observe(&mut self, sample: f64) -> f64 {
        if sample.is_nan() || sample < self.last {
            self.clamped += 1;
            self.last
        } else {
            self.last = sample;
            sample
        }
    }

    /// Admit a sampled instant, reporting whether it carries information.
    ///
    /// `None` means the sample is non-monotonic (rewound) or NaN: a caller
    /// MUST NOT convert such a sample into observable progress, because that
    /// would let a wall-clock rewind refresh a stall window. The front is left
    /// unchanged and the clamp is counted.
    pub(crate) fn admit(&mut self, sample: f64) -> Option<f64> {
        if sample.is_nan() || sample < self.last {
            self.clamped += 1;
            None
        } else {
            self.last = sample;
            Some(sample)
        }
    }

    /// Saturating `now - since` over mono-instants (never negative).
    pub(crate) fn elapsed(&self, since: f64) -> f64 {
        (self.last - since).max(0.0)
    }
}

/// Poll [`WatchdogState`] with every instant admitted through
/// [`MonotonicClock`].
///
/// A non-monotonic (rewound or NaN) sample NEVER reaches the window as
/// information: an idle tick is clamped up to the monotonic front, and a
/// progress sample is degraded to an idle tick at the front, so a wall-clock
/// rewind can neither forge progress nor shrink an idle window. A forward jump
/// is passed through unchanged — a genuine stall must still be detected — so
/// the caller is still required to feed monotonic instants.
///
/// This is a thin, purely additive wrapper: the original [`poll`] contract
/// (queue-refresh → deadline → tokens → progress → stall) is unchanged.
///
/// [`poll`]: WatchdogState::poll
pub(crate) fn poll_monotonic(
    state: &mut WatchdogState,
    clock: &mut MonotonicClock,
    event: ProgressEvent,
    runtime: &WatchdogRuntime,
    tokens_used: u64,
) -> WatchdogDecision {
    let admitted = match event {
        ProgressEvent::Progress { at } => match clock.admit(at) {
            Some(instant) => ProgressEvent::Progress { at: instant },
            // The sample carried no information: no progress may be recorded.
            None => ProgressEvent::IdleTick { at: clock.last() },
        },
        ProgressEvent::IdleTick { at } => ProgressEvent::IdleTick {
            at: clock.observe(at),
        },
    };
    state.poll(admitted, runtime, tokens_used)
}
