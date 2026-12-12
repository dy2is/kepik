//! A-03: a continuation that repeats an effect it already performed makes no
//! progress, so the turn must end with an explicit receipt instead of burning
//! the remaining iteration budget.
//!
//! The corpus's A-03 ("unbounded loops") names the observable signature: the
//! same fingerprint (tool + canonical arguments) is requested again and again
//! across iterations. The existing guard is a fixed step cap
//! (`MAX_TOOL_ITERATIONS`), which is a bound but not a diagnosis: it ends the
//! turn with "budget exhausted" long after the model started looping, and the
//! user pays every intermediate request.
//!
//! This detector is deliberately narrow, because a false positive aborts
//! legitimate work:
//! * it considers only effect-capable tools — repeating a `read` is a normal
//!   inspection pattern, while repeating a `write`/`edit`/`exec` with the same
//!   arguments is the loop signature;
//! * it requires an identical fingerprint, so a genuinely retried command with
//!   different arguments is not a loop;
//! * it tolerates one exact repetition (a provider that re-emits a call can be
//!   a transport artifact) and trips only on the second.
//!
//! No provider call, no filesystem read, no clock: the detector decides from
//! the fingerprints the engine already has.

use std::collections::BTreeMap;

/// How many times one effect fingerprint may be requested before the turn is
/// called looping. `2` accepts the first exact repeat (a provider can re-emit
/// a call as a transport artifact); the third request is the signal.
pub(crate) const REPEAT_TOLERANCE: u32 = 2;

/// Tools whose repetition is a no-progress loop rather than normal inspection.
///
/// `read`/`search` style inspection is excluded: an agent legitimately re-reads
/// a file it edited. Effects change durable state, so repeating one with the
/// same arguments cannot make progress.
const EFFECTFUL: &[&str] = &["write", "edit", "exec", "py", "proc"];

/// Tracks effect fingerprints across the iterations of one turn.
#[derive(Default)]
pub(crate) struct NoProgress {
    seen: BTreeMap<String, u32>,
}

/// The evidence for a detected loop, journaled with the terminal receipt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Repeat {
    /// The repeated `tool + canonical arguments` fingerprint.
    pub fingerprint: String,
    /// The tool name, for the human-readable reason.
    pub tool: String,
    /// How many times this exact effect was requested, including this one.
    pub repeats: u32,
}

impl NoProgress {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Record one iteration's batch. Returns the first effect that repeated
    /// past the tolerance, if any.
    ///
    /// A batch is recorded whole before the verdict is returned, so an
    /// aborted turn still explains every call it saw.
    pub(crate) fn observe(&mut self, calls: &[(String, String)]) -> Option<Repeat> {
        let mut trip = None;
        for (tool, fingerprint) in calls {
            if !EFFECTFUL.contains(&tool.as_str()) {
                continue;
            }
            let count = self.seen.entry(fingerprint.clone()).or_insert(0);
            *count += 1;
            if *count > REPEAT_TOLERANCE && trip.is_none() {
                trip = Some(Repeat {
                    fingerprint: fingerprint.clone(),
                    tool: tool.clone(),
                    repeats: *count,
                });
            }
        }
        trip
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(tool, fingerprint)| ((*tool).to_owned(), (*fingerprint).to_owned()))
            .collect()
    }

    #[test]
    fn a_first_effect_never_trips() {
        let mut tracker = NoProgress::new();
        assert_eq!(tracker.observe(&calls(&[("edit", "fp-a")])), None);
    }

    #[test]
    fn inspection_repeats_are_not_a_loop() {
        let mut tracker = NoProgress::new();
        for _ in 0..6 {
            assert_eq!(tracker.observe(&calls(&[("read", "fp-read")])), None);
        }
    }

    #[test]
    fn one_exact_repeat_is_tolerated_and_the_second_trips() {
        let mut tracker = NoProgress::new();
        assert_eq!(tracker.observe(&calls(&[("edit", "fp-a")])), None);
        assert_eq!(
            tracker.observe(&calls(&[("edit", "fp-a")])),
            None,
            "one exact repeat can be a transport artifact"
        );
        let repeat = tracker
            .observe(&calls(&[("edit", "fp-a")]))
            .expect("the second exact repeat is a loop");
        assert_eq!(repeat.fingerprint, "fp-a");
        assert_eq!(repeat.tool, "edit");
        assert_eq!(repeat.repeats, 3);
    }

    #[test]
    fn a_retry_with_different_arguments_is_progress() {
        let mut tracker = NoProgress::new();
        for fingerprint in ["fp-a", "fp-b", "fp-c", "fp-d"] {
            assert_eq!(tracker.observe(&calls(&[("exec", fingerprint)])), None);
        }
    }

    #[test]
    fn each_effect_family_can_trip() {
        for tool in ["write", "edit", "exec", "py", "proc"] {
            let mut tracker = NoProgress::new();
            tracker.observe(&calls(&[(tool, "fp")]));
            tracker.observe(&calls(&[(tool, "fp")]));
            assert!(
                tracker.observe(&calls(&[(tool, "fp")])).is_some(),
                "{tool} repetition must trip"
            );
        }
    }

    #[test]
    fn a_batch_reports_the_first_repeated_effect() {
        let mut tracker = NoProgress::new();
        tracker.observe(&calls(&[("edit", "fp-a"), ("exec", "fp-b")]));
        tracker.observe(&calls(&[("edit", "fp-a"), ("exec", "fp-b")]));
        let repeat = tracker
            .observe(&calls(&[("edit", "fp-a"), ("exec", "fp-b")]))
            .expect("trips");
        assert_eq!(
            repeat.fingerprint, "fp-a",
            "the first repeated effect in the batch is reported"
        );
    }
}
