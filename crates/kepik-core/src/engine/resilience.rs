//! Deterministic provider retry classification and per-turn retry budget.

use crate::provider::{ProviderError, RetryAfter};
use std::time::Duration;

/// Evidence about whether a failed request could have reached the provider.
/// This is not a statement about the provider's invoice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryBillingRisk {
    RequestNotSent,
    Unknown,
}

impl RetryBillingRisk {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RequestNotSent => "request_not_sent",
            Self::Unknown => "unknown",
        }
    }

    /// Preserve the retry journal's `billed` field as conservative accounting:
    /// unknown remote outcomes count, without claiming they were invoiced.
    pub fn counts_as_billed(self) -> bool {
        self == Self::Unknown
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryClass {
    Transport,
    RateLimit,
    Server,
    Stall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetryStage {
    Setup,
    SetupTimeout,
    Stream,
    Provider,
}

impl RetryStage {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Setup | Self::SetupTimeout => "setup",
            Self::Stream => "stream",
            Self::Provider => "provider",
        }
    }
}

impl RetryClass {
    /// Identify a transient cause independently of whether it is safe to
    /// replay this attempt. Only the provider's checked codes are eligible.
    pub(super) fn for_responses_code(code: &str) -> Option<Self> {
        match code {
            "rate_limit_exceeded" | "rate_limit_error" | "slow_down" => Some(Self::RateLimit),
            "server_error"
            | "internal_error"
            | "server_is_overloaded"
            | "service_unavailable_error"
            | "subscription_sharing_usage_unavailable"
            | "subscription_sharing_user_unavailable" => Some(Self::Server),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::RateLimit => "rate_limit",
            Self::Server => "server",
            Self::Stall => "stall",
        }
    }

    pub fn delay(self, retry_number: u8) -> std::time::Duration {
        let base_ms = match self {
            Self::Transport => 50,
            Self::RateLimit => return Duration::from_secs(1 << retry_number.min(3)),
            Self::Server => 100,
            Self::Stall => 100,
        };
        let multiplier = 1_u64 << retry_number.min(5);
        std::time::Duration::from_millis((base_ms * multiplier).min(1_000))
    }
}

impl ProviderError {
    /// Classify only failures while starting a provider stream. A typed connect
    /// failure proves this setup attempt did not send its provider request;
    /// HTTP responses and all other failures leave remote billing unknown.
    pub fn setup_retry_billing_risk(&self) -> RetryBillingRisk {
        match self {
            Self::Transport(error) if error.is_connect() => RetryBillingRisk::RequestNotSent,
            Self::Configuration(_) => RetryBillingRisk::RequestNotSent,
            _ => RetryBillingRisk::Unknown,
        }
    }

    /// Billing evidence for a failure observed AFTER response headers. The
    /// provider accepted the request, so the remote outcome is unknown even
    /// for a connect-shaped transport error: never claim the request was not
    /// sent. Python's `decide_retry` uses the same conservative accounting.
    pub fn stream_retry_billing_risk(&self) -> RetryBillingRisk {
        RetryBillingRisk::Unknown
    }

    pub fn retry_class(&self) -> Option<RetryClass> {
        self.retry_cause()
            .filter(|_| self.allows_retry_delay(false))
    }

    fn allows_retry_delay(&self, persistent: bool) -> bool {
        match self.retry_after() {
            Some(RetryAfter::Invalid) => false,
            Some(RetryAfter::Wait(delay)) if delay > Duration::from_secs(15) => {
                persistent
                    && std::time::Instant::now().checked_add(delay).is_some()
                    && u64::try_from(delay.as_millis()).is_ok()
            }
            _ => true,
        }
    }

    fn retry_cause(&self) -> Option<RetryClass> {
        if matches!(self, Self::UsageLimit { .. }) {
            return None;
        }
        if let Self::Responses(failure) = self {
            if failure.output_visible {
                return None;
            }
            // A 429 may mean the account cannot make another request at
            // all. Never retry a known permanent error or override a 4xx
            // rejection with a contradictory transient code.
            if matches!(self.http_status(), Some(s) if s != 429 && !(500..600).contains(&s)) {
                return None;
            }
            if let Some(code) = failure.code() {
                return RetryClass::for_responses_code(code);
            }
        }
        match self.http_status() {
            Some(429) => return Some(RetryClass::RateLimit),
            Some(500..=599) => return Some(RetryClass::Server),
            _ => {}
        }
        match self {
            // A reqwest builder error is a local configuration fault
            // (malformed endpoint URL, invalid header value, bad proxy).
            // Retrying the identical request can never succeed, so do not
            // spend the retry budget or hide the cause behind "after N
            // retries" — fail fast and surface the configuration error.
            Self::Transport(error) if error.is_builder() => None,
            // A validated endpoint rejection (unset/malformed URL, embedded
            // credentials, control bytes in the key) is the same story with
            // a better message: deterministic, operator-fixable, never
            // retried.
            Self::Configuration(_) => None,
            Self::Transport(_) => Some(RetryClass::Transport),
            Self::Stall { .. } => Some(RetryClass::Stall),
            Self::Protocol(_)
            | Self::Incomplete(_)
            | Self::Http { .. }
            | Self::Responses(_)
            | Self::UsageLimit { .. } => None,
        }
    }

    /// Only typed Responses failures can retry a follow-up. The decoder
    /// never releases calls from a failed response. Earlier calls must all
    /// have settled. Other adapters keep the original turn-wide barrier.
    pub(crate) fn effect_risk(&self, calls: usize, settled: usize) -> bool {
        calls != 0 && (!matches!(self, Self::Responses(_)) || calls != settled)
    }

    /// A bare 429 can mean a daily limit. Give a fresh request one chance
    /// to recover from a burst. Do not retry it after earlier work or spend
    /// the whole turn budget trying to interpret free-form error text.
    pub(crate) fn setup_retry_class(
        &self,
        calls: usize,
        retries: u32,
        may_have_output: bool,
    ) -> Option<(RetryClass, RetryStage)> {
        let class = self.retry_cause()?;
        // A gateway can keep timing out while starting the same request.
        // Never extend a replay across possible output or a rate limit.
        let timeout =
            class == RetryClass::Server && self.http_status() == Some(524) && !may_have_output;
        if !self.allows_retry_delay(timeout) {
            return None;
        }
        if class == RetryClass::RateLimit
            && self.retry_after().is_none()
            && self.responses_code().is_none()
            && (calls > 0 || retries > 0)
        {
            return None;
        }
        Some((
            class,
            if timeout {
                RetryStage::SetupTimeout
            } else {
                RetryStage::Setup
            },
        ))
    }

    pub(crate) fn retry_delay(&self, class: RetryClass, retry_number: u8) -> Duration {
        let local = if let Some(502 | 503 | 504 | 524) = self.http_status() {
            Duration::from_secs(1 << retry_number.min(4))
        } else if matches!(self, Self::Responses(_)) && class != RetryClass::RateLimit {
            Duration::from_millis(500 << retry_number.min(3))
        } else {
            class.delay(retry_number)
        };
        match self.retry_after() {
            Some(RetryAfter::Wait(delay)) => local.max(delay),
            _ => local,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryBudget {
    max_retries: u8,
    retries_used: u8,
    /// Other setup-stage server failures have a finite extension.
    setup_server_extra_used: u8,
    /// Safe HTTP 524 retries are counted independently of the finite budgets.
    setup_timeouts: u32,
    /// Backoff belongs to the current logical request, unlike turn accounting.
    setup_timeout_step: u32,
}

impl RetryBudget {
    pub const DEFAULT_MAX_RETRIES: u8 = 3;
    pub const SETUP_SERVER_EXTRA_MAX: u8 = 2;

    pub fn new(max_retries: u8) -> Self {
        Self {
            max_retries,
            retries_used: 0,
            setup_server_extra_used: 0,
            setup_timeouts: 0,
            setup_timeout_step: 0,
        }
    }

    pub fn for_turn() -> Self {
        Self::new(Self::DEFAULT_MAX_RETRIES)
    }

    pub fn can_retry(self, effect_intent: bool) -> bool {
        !effect_intent && self.retries_used < self.max_retries
    }

    pub fn claim(&mut self) -> Option<u8> {
        if self.retries_used >= self.max_retries {
            return None;
        }
        let retry_number = self.retries_used;
        self.retries_used += 1;
        Some(retry_number)
    }

    /// Claim one setup-only server extra retry. Returns the virtual
    /// retry number continuing the shared sequence (max, max+1, …) so
    /// journal rows stay monotonic.
    pub fn claim_setup_server_extra(&mut self) -> Option<u8> {
        if self.setup_server_extra_used >= Self::SETUP_SERVER_EXTRA_MAX {
            return None;
        }
        let extra = self.setup_server_extra_used;
        self.setup_server_extra_used += 1;
        Some(self.max_retries.saturating_add(extra))
    }

    pub(crate) fn claim_for(
        &mut self,
        stage: RetryStage,
        class: RetryClass,
        effect_intent: bool,
    ) -> bool {
        if effect_intent {
            return false;
        }
        if stage == RetryStage::SetupTimeout && class == RetryClass::Server {
            self.setup_timeouts = self.setup_timeouts.saturating_add(1);
            self.setup_timeout_step = self.setup_timeout_step.saturating_add(1);
            return true;
        }
        self.claim().is_some()
            || (stage == RetryStage::Setup
                && class == RetryClass::Server
                && self.claim_setup_server_extra().is_some())
    }

    pub(crate) fn total_retries(self) -> u32 {
        self.setup_timeouts
            .saturating_add(u32::from(self.retries_used) + u32::from(self.setup_server_extra_used))
    }

    pub(crate) fn begin_request(&mut self) {
        self.setup_timeout_step = 0;
    }

    pub(crate) fn has_setup_timeouts(self) -> bool {
        self.setup_timeouts != 0
    }

    pub(crate) fn next_setup_timeout(self) -> u32 {
        self.setup_timeout_step.saturating_add(1)
    }

    pub(crate) fn delay_step(self, stage: RetryStage) -> u8 {
        if stage == RetryStage::SetupTimeout {
            u8::try_from(self.setup_timeout_step).unwrap_or(u8::MAX)
        } else {
            self.retries_used
        }
    }

    pub fn retries_used(self) -> u8 {
        self.retries_used
    }

    /// Attempts still available on this budget. Named `remaining`, NOT
    /// `remaining_billed`: a used retry may have been unbilled (the effect
    /// guard in `can_retry` refuses effect-intent retries entirely), so the
    /// remaining count is never a billing claim. H3 RED test 4 changed the
    /// brief's `remaining_billed()` assertion to this accessor (recorded name
    /// deviation in the H3 ledger + table.json).
    pub fn remaining(self) -> u8 {
        self.max_retries.saturating_sub(self.retries_used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_billing_risk_is_unknown_for_every_http_response() {
        for status in [400, 429, 500, 502, 503, 504, 599] {
            let risk = ProviderError::Http {
                retry_after: None,
                status,
                body: "not billed; free retry".into(),
            }
            .setup_retry_billing_risk();
            assert_eq!(risk, RetryBillingRisk::Unknown);
            assert!(risk.counts_as_billed());
        }
        assert_eq!(
            ProviderError::Stall {
                phase: "first content",
                seconds: 60,
            }
            .setup_retry_billing_risk(),
            RetryBillingRisk::Unknown
        );
        assert!(!RetryBillingRisk::RequestNotSent.counts_as_billed());
    }

    #[test]
    fn http500_overloaded_body_is_billed_unknown_server_retry() {
        // CAP-03 mutation pin (http500_overloaded_treated_free): the exact
        // incident shape — HTTP 500 with an 'overloaded' body — must stay
        // billed/unknown and typed Server. The Python oracle's _GATEWAY_RE
        // makes any matching 5xx free (kern/resilience.py:37-38,159-161);
        // Rust classification must never consult body text.
        let error = ProviderError::Http {
            retry_after: None,
            status: 500,
            body: "stage=api http status=500: server overloaded".into(),
        };
        assert_eq!(error.setup_retry_billing_risk(), RetryBillingRisk::Unknown);
        assert!(error.setup_retry_billing_risk().counts_as_billed());
        assert_eq!(error.retry_class(), Some(RetryClass::Server));
    }

    #[test]
    fn rejection_body_substrings_never_become_transport_or_free() {
        // CAP-03 mutation pin (conn_substring_transport_misclass): the oracle's
        // bare 'conn' keyword matches 'disconnected' and misclassifies an API
        // rejection as free transport (kern/resilience.py:71-75,161). Rust
        // classification is typed: body text can never produce Transport or
        // RequestNotSent; only the numeric status selects a retry class.
        for (status, body) in [
            (400_u16, "provider rejected request: upstream disconnected"),
            (400, "connection reset by peer"),
            (500, "conn closed mid-request"),
            (502, "disconnected"),
            (429, "conn busy"),
        ] {
            let error = ProviderError::Http {
                retry_after: None,
                status,
                body: body.into(),
            };
            assert_eq!(error.setup_retry_billing_risk(), RetryBillingRisk::Unknown);
            assert!(error.setup_retry_billing_risk().counts_as_billed());
            let expected = match status {
                429 => Some(RetryClass::RateLimit),
                500..=599 => Some(RetryClass::Server),
                _ => None,
            };
            assert_eq!(error.retry_class(), expected);
            assert_ne!(error.retry_class(), Some(RetryClass::Transport));
        }
    }

    #[test]
    fn setup_server_extra_budget_extends_shared_budget_by_two() {
        let mut budget = RetryBudget::for_turn();
        assert_eq!(budget.claim(), Some(0));
        assert_eq!(budget.claim(), Some(1));
        assert_eq!(budget.claim(), Some(2));
        assert!(!budget.can_retry(false));
        assert_eq!(budget.claim_setup_server_extra(), Some(3));
        assert_eq!(budget.claim_setup_server_extra(), Some(4));
        assert_eq!(budget.claim_setup_server_extra(), None);
    }

    #[test]
    fn only_a_safe_setup_524_outlives_the_bounded_budgets() {
        let http = |status| ProviderError::Http {
            retry_after: None,
            status,
            body: "provider HTTP 524".into(),
        };
        let timeout = http(524);
        let mut budget = RetryBudget::for_turn();
        let (class, stage) = timeout.setup_retry_class(1, 0, false).unwrap();
        assert_eq!(stage, RetryStage::SetupTimeout);
        assert!(!budget.claim_for(stage, class, true));
        for n in 0..512 {
            assert_eq!(budget.next_setup_timeout(), n + 1);
            let delay = timeout.retry_delay(class, budget.delay_step(stage));
            assert_eq!(delay, Duration::from_secs(1 << n.min(4)));
            assert!(budget.claim_for(stage, class, false));
            assert_eq!(budget.total_retries(), n + 1);
        }
        assert_eq!(budget.remaining(), RetryBudget::DEFAULT_MAX_RETRIES);
        assert!(http(429)
            .setup_retry_class(0, budget.total_retries(), false)
            .is_none());
        for n in 0..5 {
            assert!(budget.claim_for(RetryStage::Setup, class, false));
            assert_eq!(budget.total_retries(), 513 + n);
        }
        assert!(!budget.claim_for(RetryStage::Provider, class, false));
        assert!(!budget.claim_for(RetryStage::Stream, class, false));
        for (error, output) in [(http(524), true), (http(504), false), (http(500), false)] {
            let (class, stage) = error.setup_retry_class(0, 517, output).unwrap();
            assert!(!budget.claim_for(stage, class, false));
        }
        assert!(budget.claim_for(stage, class, false));
        assert_eq!(budget.total_retries(), 518);
    }

    #[test]
    fn new_request_resets_only_the_524_backoff() {
        let mut budget = RetryBudget::for_turn();
        let timeout = RetryStage::SetupTimeout;
        let server = RetryClass::Server;
        for _ in 0..5 {
            assert!(budget.claim_for(RetryStage::Setup, server, false));
            assert!(budget.claim_for(timeout, server, false));
        }
        assert_eq!(budget.delay_step(timeout), 5);
        budget.begin_request();
        assert_eq!(budget.next_setup_timeout(), 1);
        assert_eq!(budget.delay_step(timeout), 0);
        assert!(budget.has_setup_timeouts());
        assert_eq!(budget.total_retries(), 10);
        assert_eq!(budget.delay_step(RetryStage::Setup), 3);
        assert!(!budget.claim_for(RetryStage::Setup, server, false));
        assert!(!budget.claim_for(timeout, server, true));
        let error = ProviderError::Http {
            status: 524,
            retry_after: Some(RetryAfter::Wait(Duration::from_secs(30))),
            body: String::new(),
        };
        assert_eq!(
            error.retry_delay(server, budget.delay_step(timeout)),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn gateway_timeout_statuses_back_off_on_seconds_scale() {
        for status in [502_u16, 503, 504, 524] {
            let error = ProviderError::Http {
                retry_after: None,
                status,
                body: "gateway timeout".into(),
            };
            assert_eq!(error.retry_class(), Some(RetryClass::Server));
            assert_eq!(
                error.retry_delay(RetryClass::Server, 0),
                Duration::from_millis(1_000),
                "status {status}"
            );
            assert_eq!(
                error.retry_delay(RetryClass::Server, 3),
                Duration::from_millis(8_000),
                "status {status}"
            );
            assert_eq!(
                error.retry_delay(RetryClass::Server, 9),
                Duration::from_millis(16_000),
                "status {status}"
            );
        }
        // Non-gateway server errors keep the fast class delay.
        let plain500 = ProviderError::Http {
            retry_after: None,
            status: 500,
            body: "boom".into(),
        };
        assert_eq!(
            plain500.retry_delay(RetryClass::Server, 0),
            Duration::from_millis(100)
        );
    }

    #[test]
    fn mid_stream_failures_never_claim_the_request_was_not_sent() {
        // Headers already arrived, so even a connect-shaped transport error
        // cannot prove the provider saw no request. D2 retries these through
        // the bounded path; the journal must stay conservative about billing.
        let error = ProviderError::Stall {
            phase: "next content",
            seconds: 45,
        };
        assert_eq!(error.stream_retry_billing_risk(), RetryBillingRisk::Unknown);
        assert!(error.stream_retry_billing_risk().counts_as_billed());
        assert_eq!(error.retry_class(), Some(RetryClass::Stall));
    }

    #[test]
    fn retry_classification_is_fail_closed_and_budget_is_bounded() {
        assert_eq!(
            ProviderError::Http {
                retry_after: None,
                status: 429,
                body: "busy".into()
            }
            .retry_class(),
            Some(RetryClass::RateLimit)
        );
        assert_eq!(
            ProviderError::Http {
                retry_after: None,
                status: 400,
                body: "bad".into()
            }
            .retry_class(),
            None
        );
        let mut budget = RetryBudget::new(2);
        assert!(budget.can_retry(false));
        assert_eq!(budget.claim(), Some(0));
        assert_eq!(budget.claim(), Some(1));
        assert_eq!(budget.claim(), None);
        assert!(!budget.can_retry(true));
    }
}
