use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnBudget {
    pub max_steps: Option<u32>,
    pub max_requests: Option<u32>,
    pub max_seconds: Option<u64>,
}

impl TurnBudget {
    /// Missing, zero, and invalid values leave the axis unset. The engine
    /// applies only explicit turn limits and child step contracts.
    /// Parse each limit at the width used by its counter or duration.
    pub fn from_env() -> Self {
        Self {
            max_steps: env_limit("KEPIK_MAX_STEPS"),
            max_requests: env_limit("KEPIK_MAX_TURN_REQUESTS"),
            max_seconds: env_limit("KEPIK_MAX_TURN_SECONDS"),
        }
    }

    pub fn check(&self, steps: u32, requests: u32, started: Instant) -> Option<&'static str> {
        if self.max_steps.is_some_and(|limit| steps >= limit) {
            return Some("steps");
        }
        if self.max_requests.is_some_and(|limit| requests >= limit) {
            return Some("requests");
        }
        if self
            .max_seconds
            .is_some_and(|limit| started.elapsed() >= Duration::from_secs(limit))
        {
            return Some("wall_time");
        }
        None
    }

    /// Keep a request for the root to read the reports and answer.
    pub(super) fn child_capacity(self, spent: u32) -> Option<u32> {
        self.max_requests
            .map(|limit| limit.saturating_sub(spent).saturating_sub(1))
    }
}

/// One capped batch shares its remaining requests across all descendants.
/// The count is independent of provider usage and never held across an await.
#[derive(Clone, Debug)]
pub(super) struct ChildRequests(Arc<AtomicU32>);

impl ChildRequests {
    pub(super) fn new(available: u32) -> Self {
        Self(Arc::new(AtomicU32::new(available)))
    }

    pub(super) fn remaining(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }

    /// Account for root-only work such as reviews without ever restoring a slot.
    pub(super) fn restrict(&self, available: u32) {
        self.0.fetch_min(available, Ordering::Relaxed);
    }

    pub(super) fn claim(&self) -> bool {
        let mut left = self.remaining();
        while left > 0 {
            match self
                .0
                .compare_exchange_weak(left, left - 1, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
        false
    }
}

fn env_limit<T: std::str::FromStr + Default + PartialEq>(name: &str) -> Option<T> {
    std::env::var(name)
        .ok()
        .and_then(|value| parse_positive_limit(&value))
}

fn parse_positive_limit<T: std::str::FromStr + Default + PartialEq>(value: &str) -> Option<T> {
    value
        .parse::<T>()
        .ok()
        .filter(|limit| *limit != T::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_limits_preserve_the_wall_time_type_width() {
        // Use the same parser as from_env without mutating process state.
        assert_eq!(parse_positive_limit::<u64>("4294967296"), Some(1 << 32));
        assert_eq!(
            parse_positive_limit::<u64>("18446744073709551615"),
            Some(u64::MAX)
        );
        assert_eq!(parse_positive_limit::<u32>("4294967295"), Some(u32::MAX));
        assert_eq!(parse_positive_limit::<u32>("4294967296"), None);
        for invalid in ["0", "-1", "", "abc", "18446744073709551616"] {
            assert_eq!(parse_positive_limit::<u64>(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn limits_are_off_by_default_and_check_before_billing() {
        let budget = TurnBudget {
            max_steps: Some(2),
            max_requests: Some(3),
            max_seconds: None,
        };
        let now = Instant::now();
        assert_eq!(budget.check(0, 0, now), None);
        assert_eq!(budget.check(2, 0, now), Some("steps"));
        assert_eq!(budget.check(0, 3, now), Some("requests"));
    }
}
