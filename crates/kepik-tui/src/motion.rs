//! Presentation-only motion governance + kernel (M3 Expressive ranks 1-3).
//!
//! Animation is CLIENT PRESENTATION STATE: it never enters the projection
//! reducer, never crosses the daemon wire, and never gates content. Model text
//! appears instantly at full contrast — motion only ever animates AROUND the
//! stream (chrome, chips, caret), never inside it. This module is the single
//! governance point every animated surface consults, so the deterministic
//! evidence mode and the reduced-motion mode can switch all motion off in one
//! place without touching the projection or the daemon.
//!
//! Rank 1 established the policy. Rank 2 adds the motion kernel: the six
//! verified M3 Expressive springs (closed-form damped oscillator, NO per-frame
//! integration drift), a retargetable spring registry that carries current
//! value + velocity through interruptions, the adaptive 16/33/50ms frame
//! clock, and the bytes-per-frame budget with full-region LUT coarsening.
//! Rank 3's DEC 2026 synchronized-output wrapping lives in the renderer and
//! consults [`MotionPolicy::synchronized_output`] plus terminal capability.

use std::time::{Duration, Instant};

/// The M3 motion scheme. `Expressive` is the default (spatial springs may
/// overshoot); reduced-motion selects `Standard` (less overshoot, calmer) — a
/// first-class designed mode, not a broken one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MotionScheme {
    Expressive,
    Standard,
}

/// A verified M3 Expressive motion spring (mass = 1): damping ratio ζ and
/// stiffness k. Values are the Compose `ExpressiveMotionTokens` verified in
/// the blueprint research — spatial springs may overshoot (ζ < 1), effects
/// springs never do (ζ = 1, critically damped). Color/opacity animation must
/// use effects springs: a critically damped blend is monotonic, so no animated
/// luminance can oscillate (WCAG 2.3 flash safety); spatial overshoot is
/// position, not a flash.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Spring {
    /// Damping ratio ζ (zeta).
    pub damping: f64,
    /// Stiffness k (mass is 1, so ω = √k).
    pub stiffness: f64,
}

impl Spring {
    pub(crate) const fn new(damping: f64, stiffness: f64) -> Self {
        Self { damping, stiffness }
    }

    /// Closed-form damped-oscillator sample of a step from `from` to `to`
    /// with initial velocity `velocity0`, at elapsed seconds `t`. Returns
    /// `(value, velocity)`. This is the analytic solution of
    /// `x'' + 2ζω x' + ω² (x - to) = 0` — evaluated directly at `t`, so there
    /// is NO per-frame integration and NO accumulated drift regardless of
    /// tick cadence or how many times a frame is sampled.
    pub(crate) fn sample(&self, from: f64, to: f64, velocity0: f64, t: f64) -> (f64, f64) {
        let t = t.max(0.0);
        if t == 0.0 {
            // Exact initial state: no floating-point roundtrip through the
            // oscillator at the interruption instant.
            return (from, velocity0);
        }
        let omega = self.stiffness.sqrt();
        let displacement = from - to;
        let zeta = self.damping;
        if zeta < 1.0 {
            // Underdamped: u(t) = e^(-ζωt) (A cos ω_d t + B sin ω_d t),
            // A = u(0), B = (u'(0) + ζω A) / ω_d. Velocity is the analytic
            // derivative, so retargeting carries an exact velocity.
            let omega_d = omega * (1.0 - zeta * zeta).sqrt();
            let a = displacement;
            let b = (velocity0 + zeta * omega * displacement) / omega_d;
            let decay = (-zeta * omega * t).exp();
            // Once the envelope underflows, avoid an overflowing phase
            // turning the settled value into 0 * NaN.
            if decay == 0.0 {
                return (to, 0.0);
            }
            let (sin, cos) = (omega_d * t).sin_cos();
            let value = to + decay * (a * cos + b * sin);
            let velocity = decay
                * (velocity0 * cos
                    - ((zeta * omega * velocity0 + omega * omega * displacement) / omega_d) * sin);
            (value, velocity)
        } else if zeta == 1.0 {
            // Critically damped: u(t) = (A + B t) e^(-ωt), A = u(0),
            // B = u'(0) + ω A. Monotonic for a step from rest — effects
            // springs never overshoot and can never flash.
            let a = displacement;
            let b = velocity0 + omega * displacement;
            let decay = (-omega * t).exp();
            // Do not multiply a potentially overflowing linear term by zero.
            if decay == 0.0 {
                return (to, 0.0);
            }
            let value = to + (a + b * t) * decay;
            let velocity = (b - omega * (a + b * t)) * decay;
            (value, velocity)
        } else {
            // Overdamped (not in the verified token set, handled for
            // robustness): two real roots, still closed-form, still no drift.
            let root = omega * (zeta * zeta - 1.0).sqrt();
            let r1 = -zeta * omega + root;
            let r2 = -zeta * omega - root;
            let a = (velocity0 - r2 * displacement) / (r1 - r2);
            let b = (r1 * displacement - velocity0) / (r1 - r2);
            let e1 = (r1 * t).exp();
            let e2 = (r2 * t).exp();
            if e1 == 0.0 && e2 == 0.0 {
                return (to, 0.0);
            }
            (to + a * e1 + b * e2, a * r1 * e1 + b * r2 * e2)
        }
    }

    /// Whether the spring has settled: both the remaining displacement and
    /// the velocity are below the presentation quantization floor. The
    /// position epsilon (1e-3) is finer than one 8-bit color step (1/255) and
    /// far finer than one terminal cell, so snapping here is invisible.
    pub(crate) fn settled(&self, from: f64, to: f64, velocity0: f64, t: f64) -> bool {
        let (value, velocity) = self.sample(from, to, velocity0, t);
        (value - to).abs() < 1e-3 && velocity.abs() < 1e-2
    }
}

impl MotionScheme {
    /// Expressive spatial fast: ζ0.6 / k800 (~420ms, overshoots ~9%).
    /// Standard spatial fast: ζ0.9 / k1400 (no visible overshoot, shorter).
    pub(crate) const fn spatial_fast(self) -> Spring {
        match self {
            Self::Expressive => Spring::new(0.6, 800.0),
            Self::Standard => Spring::new(0.9, 1400.0),
        }
    }

    /// Calm spatial arrival: critically damped ζ1.0 / k1400.
    ///
    /// Decision surfaces use this fixed Standard token in every visual scheme:
    /// they still arrive clearly, but never bounce or overshoot. Keeping this
    /// distinct from `spatial_fast` prevents expressive motion elsewhere from
    /// leaking celebration into a human approval gate.
    pub(crate) const fn spatial_calm() -> Spring {
        Spring::new(1.0, 1400.0)
    }

    /// Expressive spatial default: ζ0.8 / k380 (~475ms).
    /// Standard spatial default: ζ0.9 / k700.
    pub(crate) const fn spatial_default(self) -> Spring {
        match self {
            Self::Expressive => Spring::new(0.8, 380.0),
            Self::Standard => Spring::new(0.9, 700.0),
        }
    }

    /// Expressive spatial slow: ζ0.8 / k200 (~655ms).
    /// Standard spatial slow: ζ0.9 / k300.
    pub(crate) const fn spatial_slow(self) -> Spring {
        match self {
            Self::Expressive => Spring::new(0.8, 200.0),
            Self::Standard => Spring::new(0.9, 300.0),
        }
    }

    /// Effects fast: ζ1.0 / k3800 (~150ms). Identical in both schemes —
    /// effects never overshoot, so reduced-motion keeps the same effects.
    pub(crate) const fn effects_fast(self) -> Spring {
        Spring::new(1.0, 3800.0)
    }

    /// Effects default: ζ1.0 / k1600 (~230ms). Identical in both schemes.
    pub(crate) const fn effects_default(self) -> Spring {
        Spring::new(1.0, 1600.0)
    }

    /// Effects slow: ζ1.0 / k800 (~330ms). Identical in both schemes.
    pub(crate) const fn effects_slow(self) -> Spring {
        Spring::new(1.0, 800.0)
    }
}

/// Presentation-only motion policy, resolved once at startup from EXPLICIT
/// environment. It is deliberately NOT inferred from `NO_COLOR` / `TERM=dumb`
/// / non-TTY heuristics: the PTY evidence suite runs the real binary in a real
/// truecolor PTY, so those heuristics cannot detect it and would silently let
/// animation break byte-determinism.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MotionPolicy {
    /// Master switch (a future `prefs.motion off` wires here). When false, no
    /// motion of any kind runs.
    motion_enabled: bool,
    /// Persisted preference; the environment can also force reduced motion.
    reduced_motion: bool,
    /// Whether `KEPIK_TUI_REDUCED_MOTION=1` forced reduced motion for this
    /// launch. An explicit environment request outranks a preference file, so
    /// `/motion off` cannot quietly override the operator's choice.
    reduced_motion_env: bool,
    /// `KEPIK_TUI_DETERMINISTIC=1`: the byte-deterministic evidence mode. Gates
    /// springs, ambient loops, spinner cadence AND (future) DEC 2026
    /// synchronized-output bytes so captured frames stay reproducible.
    deterministic: bool,
}

impl MotionPolicy {
    /// The spinner cadence: 500ms = 2Hz, safely below the WCAG 2.3.3 3Hz
    /// general-flash threshold. The only ambient loop that exists today.
    const SPINNER_CADENCE: Duration = Duration::from_millis(500);

    /// Build a policy with no launch override.
    pub(crate) fn new(motion_enabled: bool, reduced_motion: bool, deterministic: bool) -> Self {
        Self {
            motion_enabled,
            reduced_motion,
            reduced_motion_env: false,
            deterministic,
        }
    }

    /// Resolve from a persisted reduced-motion preference layered under the
    /// explicit environment. Exact-`"1"` matching follows the `KEPIK_ANSI`
    /// convention; any other value (or unset) leaves the preference in charge,
    /// so a stray `KEPIK_TUI_DETERMINISTIC=0` does not freeze a real user's
    /// terminal. `KEPIK_TUI_REDUCED_MOTION=1` always wins over the preference.
    pub(crate) fn resolve(reduced_motion_preference: bool) -> Self {
        let deterministic = std::env::var("KEPIK_TUI_DETERMINISTIC").ok().as_deref() == Some("1");
        let reduced_motion_env =
            std::env::var("KEPIK_TUI_REDUCED_MOTION").ok().as_deref() == Some("1");
        Self {
            reduced_motion_env,
            ..Self::new(true, reduced_motion_preference, deterministic)
        }
    }

    /// Apply a changed preference at runtime. The environment override still
    /// wins while it is set; the deterministic gate is never touched.
    pub(crate) fn with_reduced_motion_preference(self, preference: bool) -> Self {
        Self {
            reduced_motion: preference,
            ..self
        }
    }

    /// Whether reduced motion is active for this policy (preference or env).
    pub(crate) fn reduced_motion(&self) -> bool {
        self.reduced_motion || self.reduced_motion_env
    }

    /// Whether ambient loops (spinner cadence, breathing caret, ambient pulses)
    /// may run. Deterministic mode and reduced-motion both freeze them; the
    /// underlying state is still conveyed by glyph+word, never by motion alone.
    pub(crate) fn ambient_motion(&self) -> bool {
        self.motion_enabled && !self.reduced_motion() && !self.deterministic
    }

    /// The spinner cadence, or `None` when ambient motion is gated off. The app
    /// loop advances the spinner only while this returns `Some`.
    pub(crate) fn spinner_cadence(&self) -> Option<Duration> {
        self.ambient_motion().then_some(Self::SPINNER_CADENCE)
    }

    /// Whether springs may animate at all. Reduced-motion keeps spatial
    /// transitions (on the Standard scheme); deterministic mode snaps
    /// everything to its final value. Groundwork for the rank-2 motion kernel.
    pub(crate) fn springs_enabled(&self) -> bool {
        self.motion_enabled && !self.deterministic
    }

    /// The active motion scheme (reduced-motion -> Standard). Groundwork for
    /// the rank-2 motion kernel's spring selection.
    pub(crate) fn scheme(&self) -> MotionScheme {
        if self.reduced_motion() {
            MotionScheme::Standard
        } else {
            MotionScheme::Expressive
        }
    }

    /// Whether DEC 2026 synchronized-output wrapping may be emitted. The
    /// BSU/ESU bytes change every captured frame, so deterministic mode gates
    /// them off. Rank 3 consults this (AND terminal capability) before
    /// wrapping flushes.
    pub(crate) fn synchronized_output(&self) -> bool {
        self.motion_enabled && !self.deterministic
    }

    /// Whether the byte-deterministic evidence mode is active. The adaptive
    /// frame clock reads this to keep the legacy 50ms cadence, so PTY capture
    /// timing is unchanged by the motion kernel.
    pub(crate) fn deterministic(&self) -> bool {
        self.deterministic
    }
}

/// One registered spring animation. `from`/`velocity0` are the carried state
/// at `start`; retargeting resamples the closed form at the interruption
/// instant and continues from the CURRENT value + velocity, so daemon frames
/// and keypresses can interrupt a transition without a jump or a velocity
/// discontinuity.
#[derive(Debug, Clone)]
struct SpringEntry {
    spring: Spring,
    start: Instant,
    from: f64,
    to: f64,
    velocity0: f64,
    settled: bool,
}

impl SpringEntry {
    fn elapsed(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.start).as_secs_f64()
    }

    fn sample(&self, now: Instant) -> (f64, f64) {
        if self.settled {
            (self.to, 0.0)
        } else {
            self.spring
                .sample(self.from, self.to, self.velocity0, self.elapsed(now))
        }
    }
}

/// Presentation-only spring registry. Every animated surface owns one id;
/// the registry is the single place the deterministic / motion-off policy
/// snaps transitions to their final value. It never touches the projection
/// reducer or daemon state.
#[derive(Debug)]
pub(crate) struct SpringRegistry {
    policy: MotionPolicy,
    entries: Vec<(&'static str, SpringEntry)>,
}

impl SpringRegistry {
    pub(crate) fn new(policy: MotionPolicy) -> Self {
        Self {
            policy,
            entries: Vec::new(),
        }
    }

    fn find(&mut self, id: &'static str) -> Option<&mut SpringEntry> {
        self.entries
            .iter_mut()
            .find(|(entry_id, _)| *entry_id == id)
            .map(|(_, entry)| entry)
    }

    /// Apply a changed policy (`/motion`) to subsequent spring starts and
    /// retargets. Existing in-flight entries finish under their current
    /// presentation contract; the next state change uses the new one.
    pub(crate) fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
    }

    /// Start a fresh transition (surface appearance). Under deterministic /
    /// motion-off policy the entry is created already settled at `to`.
    pub(crate) fn start(
        &mut self,
        id: &'static str,
        spring: Spring,
        from: f64,
        to: f64,
        now: Instant,
    ) {
        self.start_with_velocity(id, spring, from, to, 0.0, now);
    }

    /// Start a transition carrying an explicit initial velocity (rank 5/6:
    /// a fade-out inherits the interrupted fade-in's value AND velocity so
    /// the blend never stalls at the handoff). Deterministic / motion-off
    /// policy snaps to `to` exactly like [`Self::start`].
    pub(crate) fn start_with_velocity(
        &mut self,
        id: &'static str,
        spring: Spring,
        from: f64,
        to: f64,
        velocity0: f64,
        now: Instant,
    ) {
        let settled = !self.policy.springs_enabled();
        let entry = SpringEntry {
            spring,
            start: now,
            from: if settled { to } else { from },
            to,
            velocity0: if settled { 0.0 } else { velocity0 },
            settled,
        };
        match self.find(id) {
            Some(existing) => *existing = entry,
            None => self.entries.push((id, entry)),
        }
    }

    /// Retarget an in-flight transition, carrying the CURRENT value and
    /// velocity at `now`. Idempotent when the target and spring are unchanged
    /// (a per-frame caller must not restart the animation). A missing id
    /// creates an entry settled at `to` — use [`Self::start`] for an explicit
    /// appearance transition.
    pub(crate) fn retarget(&mut self, id: &'static str, spring: Spring, to: f64, now: Instant) {
        let springs_enabled = self.policy.springs_enabled();
        let Some(entry) = self.find(id) else {
            self.start(id, spring, to, to, now);
            return;
        };
        if entry.to == to && entry.spring == spring {
            return;
        }
        // Carry the CURRENT value AND velocity at the interruption instant:
        // daemon frames and keypresses retarget constantly, and dropping the
        // velocity would visibly stall every interrupted transition.
        let (value, velocity) = entry.sample(now);
        if springs_enabled {
            entry.spring = spring;
            entry.from = value;
            entry.to = to;
            entry.velocity0 = velocity;
            entry.start = now;
            entry.settled = false;
        } else {
            entry.spring = spring;
            entry.from = to;
            entry.to = to;
            entry.velocity0 = 0.0;
            entry.start = now;
            entry.settled = true;
        }
    }

    /// Current value of a registered spring, or `None` when the id is unknown.
    pub(crate) fn value(&self, id: &'static str, now: Instant) -> Option<f64> {
        self.entries
            .iter()
            .find(|(entry_id, _)| *entry_id == id)
            .map(|(_, entry)| entry.sample(now).0)
    }

    /// Current velocity of a registered spring, or `None` when unknown.
    pub(crate) fn velocity(&self, id: &'static str, now: Instant) -> Option<f64> {
        self.entries
            .iter()
            .find(|(entry_id, _)| *entry_id == id)
            .map(|(_, entry)| entry.sample(now).1)
    }

    /// Whether the id exists and has not settled.
    pub(crate) fn is_active(&self, id: &'static str, now: Instant) -> bool {
        self.entries
            .iter()
            .find(|(entry_id, _)| *entry_id == id)
            .is_some_and(|(_, entry)| {
                !entry.settled
                    && !entry.spring.settled(
                        entry.from,
                        entry.to,
                        entry.velocity0,
                        entry.elapsed(now),
                    )
            })
    }

    /// Advance the registry: snap settled entries to their exact target and
    /// report whether ANY spring is still in flight (the frame clock reads
    /// this to pick the 16ms tier). Settled entries stay queryable at their
    /// final value until retargeted or removed.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        let mut any_active = false;
        for (_, entry) in &mut self.entries {
            if entry.settled {
                continue;
            }
            if entry
                .spring
                .settled(entry.from, entry.to, entry.velocity0, entry.elapsed(now))
            {
                entry.from = entry.to;
                entry.velocity0 = 0.0;
                entry.settled = true;
            } else {
                any_active = true;
            }
        }
        any_active
    }

    /// Drop a surface's spring when the surface goes away.
    pub(crate) fn remove(&mut self, id: &'static str) {
        self.entries.retain(|(entry_id, _)| *entry_id != id);
    }
}

/// Adaptive presentation frame clock (rank 2). Ticks: 16ms while a spring is
/// in flight or content is streaming (60fps — this REDUCES streaming display
/// latency from the legacy 50ms poll, never increases it), 33ms for ambient
/// loops only (30fps), 50ms idle (the legacy cadence). SSH sessions and
/// over-budget paints cap the fast tier at 33ms. Deterministic mode pins the
/// legacy 50ms cadence so PTY capture timing is byte-for-byte unchanged.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameClock {
    policy: MotionPolicy,
    ssh: bool,
}

impl FrameClock {
    const FAST: Duration = Duration::from_millis(16);
    const AMBIENT: Duration = Duration::from_millis(33);
    const IDLE: Duration = Duration::from_millis(50);

    pub(crate) fn new(policy: MotionPolicy, ssh: bool) -> Self {
        Self { policy, ssh }
    }

    /// Resolve the SSH cap from the explicit environment (SSH_TTY /
    /// SSH_CONNECTION), the same signals ssh itself exports.
    pub(crate) fn from_env(policy: MotionPolicy) -> Self {
        let ssh =
            std::env::var_os("SSH_TTY").is_some() || std::env::var_os("SSH_CONNECTION").is_some();
        Self::new(policy, ssh)
    }

    /// Apply a changed policy (`/motion`) without re-detecting the SSH cap.
    pub(crate) fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
    }

    /// The next event-poll timeout. Never longer than the legacy 50ms, so no
    /// frame — streamed content included — can be displayed later than before
    /// the motion kernel existed.
    pub(crate) fn next_tick(
        &self,
        springs_active: bool,
        stream_live: bool,
        ambient_active: bool,
        paint_over_budget: bool,
    ) -> Duration {
        // Deterministic evidence mode pins the legacy cadence: PTY capture
        // timing must be byte-for-byte unchanged by the motion kernel.
        if self.policy.deterministic() {
            return Self::IDLE;
        }
        // SSH links and over-budget paints never run the 60fps tier.
        let fast = if self.ssh || paint_over_budget {
            Self::AMBIENT
        } else {
            Self::FAST
        };
        if springs_active || stream_live {
            fast
        } else if ambient_active && self.policy.ambient_motion() {
            Self::AMBIENT
        } else {
            Self::IDLE
        }
    }
}

/// Per-frame presentation budget (rank 2, critique refinement): an 8ms paint
/// budget AND a bytes-per-frame budget. SSH links get a tighter byte budget.
/// When a frame exceeds the byte budget, full-region color animation coarsens
/// its LUT to at most 6 discrete steps (endpoints exact) instead of shipping
/// per-frame truecolor deltas.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameBudget {
    paint: Duration,
    bytes: u64,
}

impl FrameBudget {
    /// At most 6 discrete levels for a coarsened full-region blend.
    const COARSE_LEVELS: f64 = 6.0;

    pub(crate) fn new(ssh: bool) -> Self {
        Self {
            paint: Duration::from_millis(8),
            bytes: if ssh { 16_384 } else { 65_536 },
        }
    }

    pub(crate) fn from_env() -> Self {
        let ssh =
            std::env::var_os("SSH_TTY").is_some() || std::env::var_os("SSH_CONNECTION").is_some();
        Self::new(ssh)
    }

    pub(crate) fn paint(&self) -> Duration {
        self.paint
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(crate) fn over_bytes(&self, emitted: u64) -> bool {
        emitted > self.bytes
    }

    /// Full-region color LUT coarsening policy. Within budget the value pass
    /// through untouched; over budget it quantizes to `COARSE_LEVELS` discrete
    /// levels with both endpoints preserved exactly (so a settled animation
    /// is byte-identical to the uncoarsened final frame).
    pub(crate) fn coarsen(&self, value: f64, lo: f64, hi: f64, over_budget: bool) -> f64 {
        if !over_budget || !lo.is_finite() || !hi.is_finite() || hi <= lo {
            return value;
        }
        let value = value.clamp(lo, hi);
        let span = hi - lo;
        let t = if span.is_finite() {
            (value - lo) / span
        } else {
            // Opposite-sign finite bounds can overflow their difference.
            // Halve before subtracting to normalize in a representable span.
            (value * 0.5 - lo * 0.5) / (hi * 0.5 - lo * 0.5)
        };
        let steps = Self::COARSE_LEVELS - 1.0;
        let level = (t * steps).round() / steps;
        if level == 0.0 {
            lo
        } else if level == 1.0 {
            hi
        } else if span.is_finite() {
            lo + level * span
        } else {
            lo * (1.0 - level) + hi * level
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_runs_ambient_motion_at_a_safe_cadence() {
        let policy = MotionPolicy::new(true, false, false);
        assert!(policy.ambient_motion());
        assert!(policy.springs_enabled());
        assert!(policy.synchronized_output());
        assert_eq!(policy.scheme(), MotionScheme::Expressive);
        let cadence = policy.spinner_cadence().expect("ambient spinner runs");
        assert_eq!(cadence, Duration::from_millis(500));
        // WCAG 2.3.3: the cadence stays below the 3Hz general-flash threshold.
        assert!(
            cadence.as_millis() >= 334,
            "spinner cadence must stay <= 3Hz"
        );
    }

    #[test]
    fn deterministic_mode_gates_every_motion_source() {
        let policy = MotionPolicy::new(true, false, true);
        assert!(!policy.ambient_motion());
        assert_eq!(policy.spinner_cadence(), None);
        assert!(!policy.springs_enabled());
        // DEC 2026 bytes would change every captured frame — gated off.
        assert!(!policy.synchronized_output());
        // Deterministic mode is not reduced-motion; the scheme is unchanged.
        assert_eq!(policy.scheme(), MotionScheme::Expressive);
    }

    #[test]
    fn reduced_motion_is_a_designed_standard_scheme_not_broken() {
        let policy = MotionPolicy::new(true, true, false);
        // Ambient loops freeze, but spatial transitions remain on the calmer
        // Standard scheme — reduced-motion is designed, not disabled.
        assert!(!policy.ambient_motion());
        assert_eq!(policy.spinner_cadence(), None);
        assert!(policy.springs_enabled());
        assert_eq!(policy.scheme(), MotionScheme::Standard);
        assert!(policy.synchronized_output());
    }

    #[test]
    fn runtime_preference_update_changes_policy_without_touching_determinism() {
        let policy = MotionPolicy::new(true, false, true);
        let reduced = policy.with_reduced_motion_preference(true);
        assert!(reduced.reduced_motion());
        assert_eq!(reduced.scheme(), MotionScheme::Standard);
        assert!(!reduced.springs_enabled());
        assert!(!reduced.synchronized_output());
        assert!(reduced.deterministic());

        let restored = reduced.with_reduced_motion_preference(false);
        assert!(!restored.reduced_motion());
        assert_eq!(restored.scheme(), MotionScheme::Expressive);
        assert!(restored.deterministic());
    }

    #[test]
    fn preference_layer_is_accepted_by_resolved_policy() {
        let policy = MotionPolicy::resolve(true);
        assert!(policy.reduced_motion());
        assert_eq!(policy.scheme(), MotionScheme::Standard);
    }

    #[test]
    fn launch_override_keeps_reduced_motion_after_preference_is_disabled() {
        let policy = MotionPolicy {
            reduced_motion_env: true,
            ..MotionPolicy::new(true, true, false)
        };
        let policy = policy.with_reduced_motion_preference(false);
        assert!(policy.reduced_motion());
        assert_eq!(policy.scheme(), MotionScheme::Standard);
        assert_eq!(policy.spinner_cadence(), None);
    }

    #[test]
    fn motion_off_master_switch_disables_everything() {
        let policy = MotionPolicy::new(false, false, false);
        assert!(!policy.ambient_motion());
        assert_eq!(policy.spinner_cadence(), None);
        assert!(!policy.springs_enabled());
        assert!(!policy.synchronized_output());
    }

    #[test]
    fn deterministic_and_reduced_motion_compose() {
        let policy = MotionPolicy::new(true, true, true);
        assert!(!policy.ambient_motion());
        assert!(!policy.springs_enabled());
        assert!(!policy.synchronized_output());
        assert_eq!(policy.scheme(), MotionScheme::Standard);
    }

    // ---- rank 2: the six verified springs -------------------------------

    /// The spring table is the verified Compose ExpressiveMotionTokens set
    /// from the blueprint research — mass 1, spatial overshoots, effects
    /// never do. Pin every value so a token drift is a test failure.
    #[test]
    fn scheme_springs_match_the_verified_expressive_tokens() {
        let e = MotionScheme::Expressive;
        let s = MotionScheme::Standard;
        assert_eq!(e.spatial_fast(), Spring::new(0.6, 800.0));
        assert_eq!(e.spatial_default(), Spring::new(0.8, 380.0));
        assert_eq!(e.spatial_slow(), Spring::new(0.8, 200.0));
        assert_eq!(s.spatial_fast(), Spring::new(0.9, 1400.0));
        assert_eq!(s.spatial_default(), Spring::new(0.9, 700.0));
        assert_eq!(s.spatial_slow(), Spring::new(0.9, 300.0));
        for scheme in [e, s] {
            assert_eq!(scheme.effects_fast(), Spring::new(1.0, 3800.0));
            assert_eq!(scheme.effects_default(), Spring::new(1.0, 1600.0));
            assert_eq!(scheme.effects_slow(), Spring::new(1.0, 800.0));
        }
    }

    #[test]
    fn zero_and_negative_elapsed_sample_the_initial_state() {
        let spring = MotionScheme::Expressive.spatial_default();
        for elapsed in [0.0, -0.001, f64::NEG_INFINITY] {
            let (value, velocity) = spring.sample(0.25, 0.9, 1.5, elapsed);
            assert_eq!(value, 0.25, "value changed at elapsed={elapsed}");
            assert_eq!(velocity, 1.5, "velocity changed at elapsed={elapsed}");
        }
    }

    #[test]
    fn registry_clamps_timestamps_before_the_animation_start() {
        let policy = MotionPolicy::new(true, false, false);
        let mut registry = SpringRegistry::new(policy);
        let spring = MotionScheme::Expressive.spatial_default();
        let before = Instant::now();
        let start = before + Duration::from_secs(1);
        registry.start("clock-skew", spring, 0.25, 0.9, start);

        assert_eq!(registry.value("clock-skew", before), Some(0.25));
        assert_eq!(registry.velocity("clock-skew", before), Some(0.0));
        assert!(registry.is_active("clock-skew", before));
    }

    #[test]
    fn huge_elapsed_samples_are_finite_and_settled() {
        for spring in [
            MotionScheme::Expressive.spatial_fast(),
            MotionScheme::Expressive.effects_default(),
            Spring::new(1.2, 300.0),
        ] {
            for elapsed in [Duration::MAX.as_secs_f64(), f64::MAX, f64::INFINITY] {
                let (value, velocity) = spring.sample(0.0, 1.0, 2.0, elapsed);
                assert_eq!(value, 1.0, "spring={spring:?}, elapsed={elapsed}");
                assert_eq!(velocity, 0.0, "spring={spring:?}, elapsed={elapsed}");
                assert!(spring.settled(0.0, 1.0, 2.0, elapsed));
            }
        }
    }

    /// Closed-form underdamped values at known t, precomputed from the
    /// analytic solution (independently cross-checked against RK4 to 1e-14).
    /// A per-frame integrator cannot hit these at arbitrary t.
    #[test]
    fn closed_form_underdamped_matches_known_values() {
        let spring = Spring::new(0.6, 800.0);
        let (value, velocity) = spring.sample(0.0, 1.0, 0.0, 0.05);
        assert!(
            (value - 0.527_367_499_516_459_7).abs() < 1e-9,
            "value {value}"
        );
        assert!(
            (velocity - 13.695_903_482_084_693).abs() < 1e-7,
            "velocity {velocity}"
        );
        let spring = Spring::new(0.8, 380.0);
        let (value, _) = spring.sample(0.0, 1.0, 0.0, 0.1);
        assert!(
            (value - 0.659_831_057_664_489).abs() < 1e-9,
            "value {value}"
        );
        // t=0 is the exact initial state, for any from/to/velocity.
        let (value, velocity) = spring.sample(0.3, 0.9, 2.5, 0.0);
        assert_eq!(value, 0.3);
        assert_eq!(velocity, 2.5);
    }

    /// Critically damped (ζ=1) closed form: x(t) = 1 - e^(-ωt)(1 + ωt).
    /// At ω=40, t=1/40 the value is exactly 1 - 2/e.
    #[test]
    fn closed_form_critical_matches_known_values() {
        let spring = Spring::new(1.0, 1600.0);
        let (value, velocity) = spring.sample(0.0, 1.0, 0.0, 0.025);
        assert!(
            (value - (1.0 - 2.0 / std::f64::consts::E)).abs() < 1e-12,
            "value {value}"
        );
        assert!(
            (velocity - 40.0 / std::f64::consts::E).abs() < 1e-9,
            "velocity {velocity}"
        );
        let spring = Spring::new(0.9, 1400.0);
        let (value, _) = spring.sample(0.0, 1.0, 0.0, 0.03);
        assert!(
            (value - 0.325_237_413_149_075).abs() < 1e-9,
            "value {value}"
        );
    }

    /// The expressive spatial fast spring overshoots ~9.5% at t = π/ω_d,
    /// then settles. Standard spatial (ζ0.9) barely overshoots (<0.2%).
    #[test]
    fn spatial_springs_overshoot_then_settle() {
        let spring = MotionScheme::Expressive.spatial_fast();
        let omega_d = 800.0_f64.sqrt() * 0.8;
        let t_peak = std::f64::consts::PI / omega_d;
        let (peak, _) = spring.sample(0.0, 1.0, 0.0, t_peak);
        assert!((peak - 1.094_780_224_842_154_8).abs() < 1e-9, "peak {peak}");
        assert!(!spring.settled(0.0, 1.0, 0.0, 0.1));
        assert!(spring.settled(0.0, 1.0, 0.0, 0.6));
        let standard = MotionScheme::Standard.spatial_fast();
        let mut max = 0.0_f64;
        for step in 0..=600 {
            let (value, _) = standard.sample(0.0, 1.0, 0.0, step as f64 * 0.001);
            max = max.max(value);
        }
        assert!(max < 1.002, "standard spatial overshoot {max}");
    }

    /// Effects springs are critically damped in BOTH schemes: a 0→1 blend is
    /// monotonic and never exceeds the target, and 1→0 never dips below it.
    /// This is the WCAG 2.3 guarantee — animated luminance cannot oscillate,
    /// so no effects animation can flash at any frequency.
    #[test]
    fn effects_springs_never_overshoot_and_are_monotonic() {
        for scheme in [MotionScheme::Expressive, MotionScheme::Standard] {
            for spring in [
                scheme.effects_fast(),
                scheme.effects_default(),
                scheme.effects_slow(),
            ] {
                assert_eq!(spring.damping, 1.0);
                let mut previous = 0.0;
                for step in 0..=2000 {
                    let t = step as f64 * 0.0005;
                    let (up, _) = spring.sample(0.0, 1.0, 0.0, t);
                    assert!(up >= previous - 1e-12, "non-monotonic at {t}");
                    assert!(up <= 1.0 + 1e-12, "overshoot at {t}: {up}");
                    previous = up;
                    let (down, _) = spring.sample(1.0, 0.0, 0.0, t);
                    assert!(down >= -1e-12, "undershoot at {t}: {down}");
                }
            }
        }
    }

    /// NO integration drift: sampling directly at t=0.2 equals the analytic
    /// constant, and a chain of same-target retargets (the per-frame caller
    /// pattern) lands on the identical value. A per-frame Euler integrator
    /// drifts ~0.05 by this point and fails both assertions.
    #[test]
    fn closed_form_has_no_integration_drift() {
        let spring = Spring::new(0.6, 800.0);
        let (value, velocity) = spring.sample(0.0, 1.0, 0.0, 0.2);
        assert!(
            (value - 1.030_977_267_074_375).abs() < 1e-9,
            "direct sample drifted: {value}"
        );
        assert!((velocity - (-1.166_219_549_313_489)).abs() < 1e-7);
        // Same-target retarget every 16ms must be a no-op, not a restart.
        let policy = MotionPolicy::new(true, false, false);
        let mut registry = SpringRegistry::new(policy);
        let start = Instant::now();
        registry.start("drift", spring, 0.0, 1.0, start);
        for step in 1..=12 {
            let now = start + Duration::from_secs_f64(step as f64 * 0.016);
            registry.retarget("drift", spring, 1.0, now);
        }
        let now = start + Duration::from_secs_f64(0.2);
        let chained = registry.value("drift", now).expect("registered");
        assert!(
            (chained - value).abs() < 1e-9,
            "retarget chain drifted: {chained} vs {value}"
        );
        // Long after settling the value is EXACTLY the target (snapped).
        let late = start + Duration::from_secs(10);
        registry.tick(late);
        assert_eq!(registry.value("drift", late), Some(1.0));
    }

    /// Retargeting mid-flight carries the CURRENT value AND velocity: the
    /// value is continuous and the velocity does not reset to zero. Daemon
    /// frames and keypresses interrupt constantly; a velocity drop would
    /// visibly stall every interrupted transition.
    #[test]
    fn retarget_carries_value_and_velocity() {
        let policy = MotionPolicy::new(true, false, false);
        let mut registry = SpringRegistry::new(policy);
        let spring = MotionScheme::Expressive.spatial_fast();
        let start = Instant::now();
        registry.start("carry", spring, 0.0, 1.0, start);
        let interrupt = start + Duration::from_secs_f64(0.05);
        let value_before = registry.value("carry", interrupt).expect("registered");
        let velocity_before = registry.velocity("carry", interrupt).expect("registered");
        assert!(velocity_before > 1.0, "spring should be moving fast");
        registry.retarget("carry", spring, 0.0, interrupt);
        let value_after = registry.value("carry", interrupt).expect("registered");
        let velocity_after = registry.velocity("carry", interrupt).expect("registered");
        assert!(
            (value_after - value_before).abs() < 1e-9,
            "value jumped: {value_before} -> {value_after}"
        );
        assert!(
            (velocity_after - velocity_before).abs() < 1e-6,
            "velocity dropped: {velocity_before} -> {velocity_after}"
        );
        // And the carried velocity actually shapes the new trajectory: with
        // positive velocity toward a target BELOW the current value, the
        // spring keeps rising briefly before turning around.
        let later = interrupt + Duration::from_secs_f64(0.01);
        let rising = registry.value("carry", later).expect("registered");
        assert!(rising > value_after, "carried velocity was ignored");
    }

    #[test]
    fn retarget_is_idempotent_and_missing_ids_start_settled() {
        let policy = MotionPolicy::new(true, false, false);
        let mut registry = SpringRegistry::new(policy);
        let spring = MotionScheme::Expressive.spatial_default();
        let start = Instant::now();
        registry.start("idem", spring, 0.0, 1.0, start);
        let mid = start + Duration::from_millis(100);
        let before = registry.value("idem", mid);
        registry.retarget("idem", spring, 1.0, mid);
        assert_eq!(registry.value("idem", mid), before);
        // A retarget of an unknown id creates a settled entry (no phantom
        // motion from zero); appearance transitions use start().
        registry.retarget("unknown", spring, 0.7, mid);
        assert_eq!(registry.value("unknown", mid), Some(0.7));
        assert!(!registry.is_active("unknown", mid));
        registry.remove("unknown");
        assert_eq!(registry.value("unknown", mid), None);
    }

    /// Deterministic mode snaps EVERY spring to its final value at once —
    /// start and retarget alike — and the registry never reports activity.
    /// This is the single gating point that keeps PTY captures byte-stable.
    #[test]
    fn deterministic_policy_snaps_every_spring() {
        let policy = MotionPolicy::new(true, false, true);
        assert!(policy.deterministic());
        let mut registry = SpringRegistry::new(policy);
        let spring = MotionScheme::Expressive.spatial_fast();
        let start = Instant::now();
        registry.start("snap", spring, 0.0, 1.0, start);
        assert_eq!(registry.value("snap", start), Some(1.0));
        assert!(!registry.is_active("snap", start));
        assert!(!registry.tick(start));
        registry.retarget("snap", spring, 0.2, start);
        assert_eq!(registry.value("snap", start), Some(0.2));
        assert!(!registry.tick(start));
        // Motion-off master switch snaps identically.
        let mut off = SpringRegistry::new(MotionPolicy::new(false, false, false));
        off.start("snap", spring, 0.0, 1.0, start);
        assert_eq!(off.value("snap", start), Some(1.0));
        assert!(!off.tick(start));
    }

    /// Rank 5/6: a fade-out started with the interrupted fade-in's value and
    /// velocity is continuous at the handoff and keeps moving (the carried
    /// velocity shapes the new trajectory); deterministic policy snaps it.
    #[test]
    fn start_with_velocity_carries_the_interrupted_blend() {
        let policy = MotionPolicy::new(true, false, false);
        let mut registry = SpringRegistry::new(policy);
        let spring = MotionScheme::Expressive.effects_default();
        let start = Instant::now();
        registry.start("fade.in", spring, 0.0, 1.0, start);
        let interrupt = start + Duration::from_millis(60);
        let value = registry.value("fade.in", interrupt).expect("registered");
        let velocity = registry.velocity("fade.in", interrupt).expect("registered");
        assert!(value > 0.0 && value < 1.0);
        assert!(velocity > 0.0);
        registry.start_with_velocity("fade.out", spring, value, 0.0, velocity, interrupt);
        assert_eq!(registry.value("fade.out", interrupt), Some(value));
        assert_eq!(registry.velocity("fade.out", interrupt), Some(velocity));
        // The carried (positive) velocity keeps the fade-out rising briefly
        // before it turns toward zero — no velocity discontinuity.
        let later = interrupt + Duration::from_millis(5);
        assert!(registry.value("fade.out", later).expect("registered") > value);
        // Deterministic policy snaps the carried start to the target.
        let mut det = SpringRegistry::new(MotionPolicy::new(true, false, true));
        det.start_with_velocity("fade.out", spring, 0.4, 0.0, 3.0, start);
        assert_eq!(det.value("fade.out", start), Some(0.0));
        assert!(!det.is_active("fade.out", start));
    }

    /// Reduced-motion keeps spatial transitions on the Standard scheme and
    /// the identical effects springs; the registry still animates.
    #[test]
    fn reduced_motion_registry_animates_on_the_standard_scheme() {
        let policy = MotionPolicy::new(true, true, false);
        let mut registry = SpringRegistry::new(policy);
        let start = Instant::now();
        registry.start("rm", policy.scheme().spatial_default(), 0.0, 1.0, start);
        let mid = start + Duration::from_millis(100);
        let value = registry.value("rm", mid).expect("registered");
        assert!(value > 0.0 && value < 1.0, "reduced motion still eases");
        assert!(registry.tick(mid));
        assert_eq!(policy.scheme().spatial_default(), Spring::new(0.9, 700.0));
    }

    #[test]
    fn runtime_reduced_motion_freezes_ambient_cadence_without_slowing_streams() {
        let expressive = MotionPolicy::new(true, false, false);
        let reduced = expressive.with_reduced_motion_preference(true);
        let mut clock = FrameClock::new(expressive, false);
        assert_eq!(
            clock.next_tick(false, false, true, false),
            Duration::from_millis(33)
        );

        clock.set_policy(reduced);
        assert_eq!(reduced.spinner_cadence(), None);
        assert_eq!(reduced.scheme(), MotionScheme::Standard);
        // A stale ambient-active hint must not override the new preference.
        assert_eq!(
            clock.next_tick(false, false, true, false),
            Duration::from_millis(50)
        );
        assert_eq!(
            clock.next_tick(false, true, true, false),
            Duration::from_millis(16)
        );
        assert_eq!(
            clock.next_tick(true, false, true, false),
            Duration::from_millis(16)
        );
    }

    // ---- rank 2: adaptive frame clock ------------------------------------

    #[test]
    fn frame_clock_picks_16_33_50_tiers() {
        let policy = MotionPolicy::new(true, false, false);
        let clock = FrameClock::new(policy, false);
        let ms = |d: Duration| d.as_millis();
        // Springs in flight or content streaming: 16ms (60fps). Streaming
        // gets the fast tier even with motion off — content latency is not
        // a motion preference.
        assert_eq!(ms(clock.next_tick(true, false, false, false)), 16);
        assert_eq!(ms(clock.next_tick(false, true, false, false)), 16);
        // Ambient loops only: 33ms (30fps).
        assert_eq!(ms(clock.next_tick(false, false, true, false)), 33);
        // Idle: the legacy 50ms cadence.
        assert_eq!(ms(clock.next_tick(false, false, false, false)), 50);
        // The clock NEVER exceeds the legacy 50ms poll: no frame can be
        // displayed later than before the motion kernel existed.
        for springs in [false, true] {
            for stream in [false, true] {
                for ambient in [false, true] {
                    for over in [false, true] {
                        assert!(
                            clock.next_tick(springs, stream, ambient, over)
                                <= Duration::from_millis(50)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn frame_clock_ssh_and_paint_budget_cap_the_fast_tier() {
        let policy = MotionPolicy::new(true, false, false);
        let ssh = FrameClock::new(policy, true);
        assert_eq!(ssh.next_tick(true, false, false, false).as_millis(), 33);
        assert_eq!(ssh.next_tick(false, true, false, false).as_millis(), 33);
        let local = FrameClock::new(policy, false);
        assert_eq!(
            local.next_tick(true, false, false, true).as_millis(),
            33,
            "an over-budget paint must drop to 30fps"
        );
        assert_eq!(local.next_tick(false, false, false, true).as_millis(), 50);
    }

    #[test]
    fn frame_clock_deterministic_pins_the_legacy_cadence() {
        let policy = MotionPolicy::new(true, false, true);
        let clock = FrameClock::new(policy, false);
        for springs in [false, true] {
            for stream in [false, true] {
                for ambient in [false, true] {
                    assert_eq!(
                        clock.next_tick(springs, stream, ambient, false),
                        Duration::from_millis(50),
                        "deterministic mode must keep the legacy 50ms cadence"
                    );
                }
            }
        }
    }

    // ---- rank 2: bytes-per-frame budget + LUT coarsening ------------------

    #[test]
    fn frame_budget_coarsens_full_region_blends_only_over_budget() {
        let budget = FrameBudget::new(false);
        assert_eq!(budget.paint(), Duration::from_millis(8));
        assert!(!budget.over_bytes(budget.bytes()));
        assert!(budget.over_bytes(budget.bytes() + 1));
        assert!(FrameBudget::new(true).bytes() < budget.bytes());
        // Within budget: identity.
        for step in 0..=35 {
            let value = step as f64;
            assert_eq!(budget.coarsen(value, 0.0, 35.0, false), value);
        }
        // Over budget: at most 6 discrete levels, endpoints exact.
        let mut levels = std::collections::BTreeSet::new();
        for step in 0..=350 {
            let value = step as f64 / 10.0;
            let coarse = budget.coarsen(value, 0.0, 35.0, true);
            assert!((coarse - value).abs() <= 35.0 / 5.0 + 1e-9);
            levels.insert(coarse.to_bits());
        }
        assert!(levels.len() <= 6, "coarsened to {} levels", levels.len());
        assert_eq!(budget.coarsen(0.0, 0.0, 35.0, true), 0.0);
        assert_eq!(budget.coarsen(35.0, 0.0, 35.0, true), 35.0);
    }

    #[test]
    fn frame_budget_coarsens_huge_spans_with_monotonic_progress() {
        let budget = FrameBudget::new(false);
        let lo = -f64::MAX;
        let hi = f64::MAX;
        let mut previous = lo;
        let mut levels = std::collections::BTreeSet::new();
        for step in -100..=100 {
            let value = (f64::from(step) / 100.0) * hi;
            let coarse = budget.coarsen(value, lo, hi, true);
            assert!(coarse.is_finite() && coarse >= previous, "step={step}");
            if step == 0 {
                assert!(coarse > lo && coarse < hi, "lost midpoint: {coarse}");
            }
            levels.insert(coarse.to_bits());
            previous = coarse;
        }
        assert_eq!(levels.len(), 6);
        assert_eq!(budget.coarsen(lo, lo, hi, true), lo);
        assert_eq!(budget.coarsen(hi, lo, hi, true), hi);
    }

    #[test]
    fn frame_budget_preserves_an_endpoint_lost_to_cancellation() {
        let budget = FrameBudget::new(false);
        assert_eq!(budget.coarsen(1.0, -1e16, 1.0, true), 1.0);
    }
}
