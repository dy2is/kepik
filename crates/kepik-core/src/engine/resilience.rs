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
    /// The connection never opened, so the service saw no request.
    Connect,
    SetupTimeout,
    Stream,
    Provider,
}

impl RetryStage {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Setup | Self::Connect | Self::SetupTimeout => "setup",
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

    /// Retrying a dropped or stalled stream before executing any tool call from
    /// the failed attempt cannot duplicate earlier tool side effects once all
    /// previously accepted tool calls have settled (`calls == settled`). Only an
    /// unsettled prior call (`calls != settled`) carries effect risk.
    pub(crate) fn effect_risk(&self, calls: usize, settled: usize) -> bool {
        calls != settled
    }

    /// The error code inside a plain HTTP error body, as most services send it.
    /// Only exact fields count, never the message.
    pub(crate) fn http_body_code(&self) -> Option<String> {
        let Self::Http { body, .. } = self else {
            return None;
        };
        let body: serde_json::Value = serde_json::from_str(body).ok()?;
        ["code", "type"]
            .into_iter()
            .find_map(|key| body["error"][key].as_str())
            .map(str::to_owned)
    }

    /// A bare 429 can mean a daily limit. Give a fresh request one chance
    /// to recover from a burst. Do not retry it after earlier work or spend
    /// the whole turn budget trying to interpret free-form error text. A body
    /// that names a rate limit in its code field is not bare.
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
            && self
                .http_body_code()
                .and_then(|code| RetryClass::for_responses_code(&code))
                != Some(RetryClass::RateLimit)
        {
            return None;
        }
        let stage = if timeout {
            RetryStage::SetupTimeout
        } else if self.setup_retry_billing_risk() == RetryBillingRisk::RequestNotSent {
            RetryStage::Connect
        } else {
            RetryStage::Setup
        };
        Some((class, stage))
    }

    /// The same admission test as [`Self::setup_retry_class`], with the
    /// objective ceiling applied first. A per-turn claim in `claim_for` can
    /// only refuse work the caller was already allowed to attempt; a storm that
    /// dies here must also be attributed to the ceiling so the turn reports it.
    pub(crate) fn setup_retry_class_for_objective(
        &self,
        calls: usize,
        retries: u32,
        may_have_output: bool,
        ceiling_reached: bool,
    ) -> Option<(RetryClass, RetryStage)> {
        if ceiling_reached {
            return None;
        }
        self.setup_retry_class(calls, retries, may_have_output)
    }

    pub(crate) fn retry_delay(&self, class: RetryClass, retry_number: u8) -> Duration {
        // A lost connection takes seconds to come back, like a busy gateway.
        let unreachable = matches!(self, Self::Transport(error) if error.is_connect());
        let local = if unreachable || matches!(self.http_status(), Some(502 | 503 | 504 | 524)) {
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
    /// Other setup-stage server and connection failures have a finite extension.
    setup_server_extra_used: u8,
    /// Safe HTTP 524 retries are counted independently of the finite budgets.
    setup_timeouts: u32,
    /// Backoff belongs to the current logical request, unlike turn accounting.
    setup_timeout_step: u32,
    /// Retries of the current logical request, the number a person sees.
    request_retries: u32,
    /// Retries already spent on this objective before the turn started.
    /// Seeded from the journal so a resume cannot reset the storm.
    prior_retries: u32,
    /// Retries already retired after subsequent healthy requests within the
    /// same turn, still counted toward the monotonic objective ceiling.
    retired_retries: u32,
    /// Set when `claim_for` refused because the objective ceiling was hit.
    ceiling_hit: bool,
}

impl RetryBudget {
    pub const DEFAULT_MAX_RETRIES: u8 = 3;
    pub const SETUP_SERVER_EXTRA_MAX: u8 = 2;
    /// A turn may survive this many safe HTTP 524 stream starts, all requests together.
    /// Past this point the turn surfaces the gateway error instead of
    /// replaying the same payload again.
    pub const SETUP_TIMEOUT_MAX: u32 = 8;
    /// Retries allowed for one objective, counted across resumes. The journal
    /// is the source of truth, so this ceiling is monotonic for the objective
    /// and cannot be re-armed by `Continue` or by a recovery resume.
    pub const OBJECTIVE_MAX_RETRIES: u32 = 120;

    pub fn new(max_retries: u8) -> Self {
        Self {
            max_retries,
            retries_used: 0,
            setup_server_extra_used: 0,
            setup_timeouts: 0,
            setup_timeout_step: 0,
            request_retries: 0,
            prior_retries: 0,
            retired_retries: 0,
            ceiling_hit: false,
        }
    }

    pub fn for_turn() -> Self {
        Self::new(Self::DEFAULT_MAX_RETRIES)
    }

    /// A resumed turn keeps the objective's retry history. `prior` is the
    /// number of `retry` rows journaled since the last user instruction.
    pub fn for_turn_with_prior(prior: u32) -> Self {
        let mut budget = Self::for_turn();
        budget.prior_retries = prior;
        budget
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
        let claimed = self.claim_stage(stage, class, effect_intent);
        self.request_retries += u32::from(claimed);
        claimed
    }

    fn claim_stage(&mut self, stage: RetryStage, class: RetryClass, effect_intent: bool) -> bool {
        if effect_intent {
            return false;
        }
        if self.objective_ceiling_reached() {
            self.ceiling_hit = true;
            return false;
        }
        if stage == RetryStage::SetupTimeout && class == RetryClass::Server {
            if self.setup_timeouts >= Self::SETUP_TIMEOUT_MAX {
                return false;
            }
            self.setup_timeouts = self.setup_timeouts.saturating_add(1);
            self.setup_timeout_step = self.next_setup_timeout();
            return true;
        }
        self.claim().is_some()
            || ((stage == RetryStage::Connect
                || (stage == RetryStage::Setup && class == RetryClass::Server))
                && self.claim_setup_server_extra().is_some())
    }

    /// True once the objective's retry history plus this turn's claims reach
    /// the ceiling. Monotonic: only a new user instruction starts a new
    /// objective and therefore a new budget.
    pub(crate) fn objective_ceiling_reached(self) -> bool {
        self.prior_retries.saturating_add(self.total_retries()) >= Self::OBJECTIVE_MAX_RETRIES
    }

    /// True when the last refused claim was caused by the objective ceiling
    /// rather than by the per-request budgets.
    pub(crate) fn ceiling_hit(self) -> bool {
        self.ceiling_hit
    }

    pub(crate) fn total_retries(self) -> u32 {
        self.retired_retries
            .saturating_add(self.setup_timeouts)
            .saturating_add(u32::from(self.retries_used) + u32::from(self.setup_server_extra_used))
    }

    /// Earlier requests that recovered do not count: their waits are over.
    pub(crate) fn request_retries(self) -> u32 {
        self.request_retries
    }

    /// Record a healthy request completion so isolated transient hiccups across
    /// a 200-300 step autonomous turn do not exhaust the per-burst allowance,
    /// while still preserving those retries against `OBJECTIVE_MAX_RETRIES`.
    pub fn note_healthy_request(&mut self) {
        let burst = u32::from(self.retries_used) + u32::from(self.setup_server_extra_used);
        if burst > 0 {
            self.retired_retries = self.retired_retries.saturating_add(burst);
            self.retries_used = 0;
            self.setup_server_extra_used = 0;
        }
    }

    pub(crate) fn begin_request(&mut self) {
        // A new logical request starts a fresh backoff ramp for ITS 524s, but
        // the ramp never restarts below the delay already paid for this
        // objective. Without the floor, a long turn that 524s once per request
        // sits at the 1 s step forever and never backs off.
        self.setup_timeout_step = self.setup_timeouts;
        self.request_retries = 0;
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
        for expected in 0..RetryBudget::DEFAULT_MAX_RETRIES {
            assert_eq!(budget.claim(), Some(expected));
        }
        assert!(!budget.can_retry(false));
        assert_eq!(
            budget.claim_setup_server_extra(),
            Some(RetryBudget::DEFAULT_MAX_RETRIES)
        );
        assert_eq!(
            budget.claim_setup_server_extra(),
            Some(RetryBudget::DEFAULT_MAX_RETRIES + 1)
        );
        assert_eq!(budget.claim_setup_server_extra(), None);
    }

    #[test]
    fn safe_setup_524_is_bounded_per_request_and_per_objective() {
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
        for n in 0..RetryBudget::SETUP_TIMEOUT_MAX {
            assert_eq!(budget.next_setup_timeout(), n + 1);
            let delay = timeout.retry_delay(class, budget.delay_step(stage));
            assert_eq!(delay, Duration::from_secs(1 << n.min(4)));
            assert!(budget.claim_for(stage, class, false));
            assert_eq!(budget.total_retries(), n + 1);
        }
        // A turn cannot replay 524s forever.
        assert!(!budget.claim_for(stage, class, false));
        assert_eq!(budget.total_retries(), RetryBudget::SETUP_TIMEOUT_MAX);
        assert_eq!(budget.remaining(), RetryBudget::DEFAULT_MAX_RETRIES);
        assert!(http(429)
            .setup_retry_class(0, budget.total_retries(), false)
            .is_none());
    }

    #[test]
    fn a_resumed_turn_cannot_reset_the_objective_retry_ceiling() {
        let mut budget = RetryBudget::for_turn_with_prior(RetryBudget::OBJECTIVE_MAX_RETRIES - 1);
        assert!(!budget.objective_ceiling_reached());
        assert!(budget.claim_for(RetryStage::Setup, RetryClass::Server, false));
        assert!(budget.objective_ceiling_reached());
        assert!(!budget.claim_for(RetryStage::Setup, RetryClass::Server, false));
        assert!(budget.ceiling_hit());
    }

    #[test]
    fn an_exhausted_objective_refuses_a_rate_limit_storm_at_admission() {
        // A bare 429 with no Retry-After is refused by `setup_retry_class`
        // itself once anything was attempted, so `claim_for` never runs. The
        // objective ceiling must therefore also gate admission, or a resumed
        // storm keeps dying with an unattributed provider error.
        let storm = ProviderError::Http {
            retry_after: None,
            status: 429,
            body: "free_tier_exhausted".into(),
        };
        assert!(storm.setup_retry_class(0, 0, false).is_some());
        assert!(storm.setup_retry_class(0, 1, false).is_none());
        assert!(storm
            .setup_retry_class_for_objective(0, 0, false, false)
            .is_some());
        assert!(storm
            .setup_retry_class_for_objective(0, 0, false, true)
            .is_none());
    }

    #[test]
    fn a_named_rate_limit_waits_again_but_an_unclear_one_does_not() {
        let http = |body: &str| ProviderError::Http {
            retry_after: None,
            status: 429,
            body: body.into(),
        };
        let setup = Some((RetryClass::RateLimit, RetryStage::Setup));
        for body in [
            r#"{"error":{"message":"slow","code":"rate_limit_exceeded"}}"#,
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow"}}"#,
        ] {
            // Also after a tool ran: the refused request did nothing.
            assert_eq!(http(body).setup_retry_class(4, 2, false), setup);
        }
        for body in [
            r#"{"error":{"message":"rate_limit_exceeded","code":"insufficient_quota"}}"#,
            r#"{"error":{"message":"rate_limit_exceeded"}}"#,
            "rate_limit_exceeded",
            "",
        ] {
            assert_eq!(http(body).setup_retry_class(0, 0, false), setup);
            assert_eq!(http(body).setup_retry_class(0, 1, false), None, "{body}");
            assert_eq!(http(body).setup_retry_class(1, 0, false), None, "{body}");
        }
    }

    #[test]
    fn the_shown_attempt_ignores_earlier_requests_that_recovered() {
        let mut budget = RetryBudget::for_turn();
        for _ in 0..3 {
            budget.begin_request();
            assert!(budget.claim_for(RetryStage::Stream, RetryClass::Transport, false));
            budget.note_healthy_request();
        }
        budget.begin_request();
        assert!(budget.claim_for(RetryStage::Setup, RetryClass::Server, false));
        assert_eq!((budget.request_retries(), budget.total_retries()), (1, 4));
        assert!(!budget.claim_for(RetryStage::Setup, RetryClass::Server, true));
        assert_eq!(budget.request_retries(), 1);
    }

    #[tokio::test]
    async fn a_lost_connection_gets_seconds_to_come_back() {
        // A port that was just closed refuses at once.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let error = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://127.0.0.1:{port}/"))
            .send()
            .await
            .unwrap_err();
        let error = ProviderError::Transport(error);
        let mut budget = RetryBudget::for_turn();
        let mut waits = Vec::new();
        loop {
            let (class, stage) = error
                .setup_retry_class(2, budget.total_retries(), false)
                .unwrap();
            assert_eq!((class, stage.as_str()), (RetryClass::Transport, "setup"));
            let delay = error.retry_delay(class, budget.delay_step(stage));
            if !budget.claim_for(stage, class, false) {
                break;
            }
            waits.push(delay.as_secs());
        }
        assert_eq!(waits, [1, 2, 4, 8, 8]);
        // A stream that broke after the headers keeps its short budget.
        let mut budget = RetryBudget::for_turn();
        let claims = (0..9)
            .filter(|_| budget.claim_for(RetryStage::Stream, RetryClass::Transport, false))
            .count();
        assert_eq!(claims, usize::from(RetryBudget::DEFAULT_MAX_RETRIES));
    }

    #[test]
    fn an_exhausted_objective_refuses_every_stage() {
        let budget = RetryBudget::for_turn_with_prior(RetryBudget::OBJECTIVE_MAX_RETRIES);
        assert!(budget.objective_ceiling_reached());
        for (stage, class) in [
            (RetryStage::Setup, RetryClass::Server),
            (RetryStage::SetupTimeout, RetryClass::Server),
            (RetryStage::Stream, RetryClass::Server),
            (RetryStage::Provider, RetryClass::Server),
        ] {
            let mut budget = budget;
            assert!(!budget.claim_for(stage, class, false));
            assert!(budget.ceiling_hit());
        }
    }

    #[test]
    fn new_request_keeps_the_524_backoff_floor_for_the_objective() {
        let mut budget = RetryBudget::for_turn();
        let timeout = RetryStage::SetupTimeout;
        let server = RetryClass::Server;
        for _ in 0..RetryBudget::DEFAULT_MAX_RETRIES {
            assert!(budget.claim_for(RetryStage::Setup, server, false));
            assert!(budget.claim_for(timeout, server, false));
        }
        let setup_claims = u32::from(RetryBudget::DEFAULT_MAX_RETRIES);
        assert_eq!(budget.delay_step(timeout), RetryBudget::DEFAULT_MAX_RETRIES);
        budget.begin_request();
        // The per-request count restarts, but the ramp cannot fall back below
        // what this objective already paid: otherwise every request 524s at 1s.
        assert_eq!(budget.next_setup_timeout(), setup_claims + 1);
        assert_eq!(budget.delay_step(timeout), RetryBudget::DEFAULT_MAX_RETRIES);
        assert!(budget.has_setup_timeouts());
        assert_eq!(budget.total_retries(), setup_claims * 2);
        assert_eq!(
            budget.delay_step(RetryStage::Setup),
            RetryBudget::DEFAULT_MAX_RETRIES
        );
        for _ in 0..RetryBudget::SETUP_SERVER_EXTRA_MAX {
            assert!(budget.claim_for(RetryStage::Setup, server, false));
        }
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

    #[test]
    fn effect_risk_allows_retries_when_all_prior_calls_are_settled() {
        let stall = ProviderError::Stall {
            phase: "next content",
            seconds: 90,
        };
        let http_502 = ProviderError::Http {
            retry_after: None,
            status: 502,
            body: "bad gateway".into(),
        };
        let incomplete = ProviderError::Incomplete("dropped".into());

        // Settled prior tool calls (`calls == settled`) carry zero effect risk
        // across all providers (non-Responses and Responses alike) when the
        // stream fails before executing any new tool call.
        for error in [&stall, &http_502, &incomplete] {
            assert!(!error.effect_risk(0, 0));
            assert!(!error.effect_risk(5, 5));
            assert!(error.effect_risk(5, 4));
            assert!(error.effect_risk(1, 0));
        }
    }

    #[test]
    fn healthy_requests_refresh_burst_budget_while_preserving_objective_ceiling() {
        let mut budget = RetryBudget::for_turn();
        for _ in 0..20 {
            assert!(budget.claim_for(RetryStage::Stream, RetryClass::Stall, false));
            assert!(budget.claim_for(RetryStage::Stream, RetryClass::Server, false));
            budget.note_healthy_request();
            assert_eq!(budget.retries_used(), 0);
            assert_eq!(budget.remaining(), RetryBudget::DEFAULT_MAX_RETRIES);
        }
        assert_eq!(budget.total_retries(), 40);
        assert!(!budget.objective_ceiling_reached());

        // Fast fail on non-retryable 4xx statuses stays intact.
        for status in [400_u16, 401, 402, 403] {
            let err = ProviderError::Http {
                retry_after: None,
                status,
                body: "client error".into(),
            };
            assert_eq!(err.retry_class(), None);
        }
    }
}
