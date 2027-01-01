//! Typed engine errors (H2 stage/progression slice).
//!
//! Every engine `Result` surfaces one [`EngineError`] with a stable, closed
//! `stage` and a closed `classification` so the error terminal row and any
//! downstream consumer speak a frozen vocabulary instead of `Box<dyn Error>`.
//!
//! Vocabulary decisions (H2 contract):
//! - `stage` closed set: `journal | setup | stream | completion | tool |
//!   budget | steering | terminal | context_spine`. The `provider_error` rows
//!   keep their already-pinned stage values (`setup`/`stream`/`completion`/
//!   `provider`); only the `error` terminal row gains the truthful typed
//!   stage. `context_spine` (F6a3) is RUST-ONLY: the Python engine has no
//!   context-spine assembly stage, so the value has no oracle counterpart
//!   (recorded in `docs/evidence/known-differences.json`).
//! - `classification` closed set = the frozen Python vendor set
//!   (`kern/resilience.py` `classify_error`:
//!   `rate_limit | server | transport | content | unknown`) plus the Rust-only
//!   `engine | tool | budget | cancelled | journal | stall`. The design's `http` and
//!   `timeout` tokens are NOT used: they are dropped in favor of the oracle's
//!   set (gate-record vocabulary decision).
//! - The tool-host seam no longer propagates `Err` (`ToolHost::
//!   execute_cancellable` returns `ToolResult`), so [`EngineError::Tool`] has
//!   no live construction site in this tree: it stays in the vocabulary,
//!   annotated reserved/receipt-derived, and no mapping is invented for it.
//! - Cancel paths keep `Ok(())` semantics (flag 0.2.3 guardrail):
//!   [`EngineError::TurnCancelled`] is the internal typed cancellation marker
//!   that entry APIs never return.
//!
//! The typed classification mapping over [`crate::provider::ProviderError`]
//! is [`classify_provider_error`]; the Python-oracle binding is exercised by
//! the checked-in error-classification corpus
//! (`crates/kepik-core/tests/fixtures/engine/error_classification_cases.json`).

use crate::provider::ProviderError;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Closed stage set: `journal | setup | stream | completion | tool | budget |
/// steering | terminal | context_spine` (serde snake_case). `context_spine` is
/// a RUST-ONLY 9th value (F6a3): the Python engine has no context-spine
/// assembly stage (recorded in `docs/evidence/known-differences.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorStage {
    /// Journal emit/refresh/read failures (and io errors entering through the
    /// journal boundary).
    Journal,
    /// Provider request setup (connect/resolve/validate) failures.
    Setup,
    /// Failures observed while reading the provider stream.
    Stream,
    /// Completion verification failures (the stream ended abnormally).
    Completion,
    /// Tool-batch validation / tool-seam faults.
    Tool,
    /// Budget-shaped stops (spelled: budget/iteration budgets).
    Budget,
    /// Steering claim journal failures at a seam.
    Steering,
    /// The turn terminal (fail_turn) row itself.
    Terminal,
    /// F6a3 context-spine assembly faults (RUST-ONLY: no Python counterpart).
    /// The projection/assembly seam failed before any provider request; the
    /// engine fails the turn with this stage and never falls back or retries.
    ContextSpine,
}

impl ErrorStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Journal => "journal",
            Self::Setup => "setup",
            Self::Stream => "stream",
            Self::Completion => "completion",
            Self::Tool => "tool",
            Self::Budget => "budget",
            Self::Steering => "steering",
            Self::Terminal => "terminal",
            Self::ContextSpine => "context_spine",
        }
    }
}

/// Closed classification set: the frozen Python vendor set (`kern/resilience.py`
/// `classify_error`: `rate_limit | server | transport | content | unknown`)
/// plus the Rust-only `engine | tool | budget | cancelled | journal | stall` (serde
/// snake_case). No `http`/`timeout` tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClassification {
    Transport,
    Stall,
    RateLimit,
    Server,
    Content,
    Unknown,
    Engine,
    Tool,
    Budget,
    Cancelled,
    Journal,
}

impl ErrorClassification {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::Stall => "stall",
            Self::RateLimit => "rate_limit",
            Self::Server => "server",
            Self::Content => "content",
            Self::Unknown => "unknown",
            Self::Engine => "engine",
            Self::Tool => "tool",
            Self::Budget => "budget",
            Self::Cancelled => "cancelled",
            Self::Journal => "journal",
        }
    }
}

/// What failed inside a steering claim at a seam. [`Self::ClaimFailure`] is
/// reserved (a durable claim port failure would land here); currently only the
/// journal append failure has a live construction site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteeringDetail {
    /// The model-visible steering `user` row (or its audit row) could not be
    /// appended; the claim was returned/acknowledged per the port contract.
    JournalFailure,
    /// The claim port itself failed after granting. Reserved: no live site.
    ClaimFailure,
}

/// Test/table identity view over [`EngineError`]: one case per variant, so a
/// site-to-variant mapping table can assert the exact variant a site produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCase {
    Journal,
    ProviderSetup,
    ProviderStream,
    ProviderMessage,
    ProviderIncomplete,
    ProviderAbnormalFinish,
    ProviderToolContinuation,
    ToolCallIdentity,
    Tool,
    ContinuationExhausted,
    Steering,
    TurnFailed,
    TurnCancelled,
    ContextSpine,
}

/// The engine's single typed error (H2).
///
/// `stage()` / `classification()` are the closed vocabularies; `terminal_text()`
/// is the byte-stable terminal message (the pre-H2 `error` row `text` bytes
/// are unchanged). Serialization is internally tagged (`"variant"`), all names
/// snake_case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "variant", rename_all = "snake_case")]
pub enum EngineError {
    /// A journal persistence failure (emit/refresh) or an io error entering
    /// through the journal boundary (`From<io::Error>`). `n` is the dense
    /// durable row count at failure time when known, `None` when the generic
    /// conversion produced the error. `kind` preserves the original
    /// [`std::io::ErrorKind`] (typed, serde-skipped) so consumers that gate on
    /// it — the native-seam "pending restore intent refuses the turn" pin,
    /// and H3's resume policy later — never lose it behind the `source` text.
    Journal {
        n: Option<u64>,
        #[serde(skip)]
        kind: Option<std::io::ErrorKind>,
        source: String,
    },
    /// Provider request setup failed on attempt `attempt` (0-based within the
    /// turn, counting retries) for `request_id`; `source` is the provider
    /// error display and `classification` its typed class; `message` is the
    /// byte-stable terminal text.
    ProviderSetup {
        attempt: u32,
        request_id: String,
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        http_status: Option<u16>,
        classification: ErrorClassification,
        message: String,
    },
    /// The provider stream yielded an error mid-read.
    ProviderStream {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        http_status: Option<u16>,
        classification: ErrorClassification,
    },
    /// The provider reported an error event inside the stream (Python
    /// classifies `stage=provider` as a server-class fault and retries it
    /// through the bounded path; the terminal classification mirrors that).
    ProviderMessage { message: String },
    /// The stream ended without a finish event.
    ProviderIncomplete { message: String },
    /// The stream ended with a finish reason that is not an accepted terminal
    /// (P10: explicit truncation `length` and every other provider-specific
    /// reason are failures).
    ProviderAbnormalFinish {
        finish_reason: String,
        message: String,
    },
    /// The provider requested tool continuation without any completed calls.
    ProviderToolContinuation { message: String },
    /// A tool call carried an empty or repeated id; the batch was not executed.
    ToolCallIdentity { message: String },
    /// Reserved/receipt-derived: the tool-host seam returns `ToolResult`
    /// without propagating `Err`, so this variant has no live construction
    /// site (critic note; no invented mapping).
    Tool { message: String },
    /// The tool continuation iteration budget was exhausted with no committed
    /// assistant success.
    ContinuationExhausted { message: String },
    /// A steering claim could not complete its journal work at a seam.
    /// `source` carries the journal failure text verbatim so the error's
    /// `Display` stays byte-identical to the pre-H2 io error surface (the
    /// `journal_failure_mid_claim_restores_unjournaled_steering` regression
    /// pins the "restore intent" text).
    Steering {
        qid: String,
        detail: SteeringDetail,
        source: String,
    },
    /// The turn failed (error terminal); still returned as `Err` (C1 — no
    /// synthetic success).
    TurnFailed { reason: String },
    /// F6a3: the context-spine seam failed (assembly/projection error, or an
    /// invalid `KEPIK_CONTEXT_SPINE` value at construction). The turn fails
    /// with ONE error terminal row at stage `context_spine`; the engine never
    /// falls back to the legacy route, never retries, and never issues a
    /// provider request for the failed iteration. RUST-ONLY (no Python
    /// counterpart). `message` is the byte-stable terminal text.
    ContextSpine { message: String },
    /// Internal cancellation marker (flag 0.2.3 guardrail): entry APIs NEVER
    /// return this variant; cancel paths keep returning `Ok(())`.
    TurnCancelled,
}

impl EngineError {
    pub fn as_case(&self) -> ErrorCase {
        match self {
            Self::Journal { .. } => ErrorCase::Journal,
            Self::ProviderSetup { .. } => ErrorCase::ProviderSetup,
            Self::ProviderStream { .. } => ErrorCase::ProviderStream,
            Self::ProviderMessage { .. } => ErrorCase::ProviderMessage,
            Self::ProviderIncomplete { .. } => ErrorCase::ProviderIncomplete,
            Self::ProviderAbnormalFinish { .. } => ErrorCase::ProviderAbnormalFinish,
            Self::ProviderToolContinuation { .. } => ErrorCase::ProviderToolContinuation,
            Self::ToolCallIdentity { .. } => ErrorCase::ToolCallIdentity,
            Self::Tool { .. } => ErrorCase::Tool,
            Self::ContinuationExhausted { .. } => ErrorCase::ContinuationExhausted,
            Self::Steering { .. } => ErrorCase::Steering,
            Self::TurnFailed { .. } => ErrorCase::TurnFailed,
            Self::ContextSpine { .. } => ErrorCase::ContextSpine,
            Self::TurnCancelled => ErrorCase::TurnCancelled,
        }
    }

    pub fn stage(&self) -> ErrorStage {
        match self {
            Self::Journal { .. } => ErrorStage::Journal,
            Self::ProviderSetup { .. } => ErrorStage::Setup,
            Self::ProviderStream { .. } => ErrorStage::Stream,
            Self::ProviderMessage { .. } => ErrorStage::Stream,
            Self::ProviderIncomplete { .. } => ErrorStage::Completion,
            Self::ProviderAbnormalFinish { .. } => ErrorStage::Completion,
            Self::ProviderToolContinuation { .. } => ErrorStage::Completion,
            Self::ToolCallIdentity { .. } => ErrorStage::Completion,
            Self::Tool { .. } => ErrorStage::Tool,
            Self::ContinuationExhausted { .. } => ErrorStage::Completion,
            Self::Steering { .. } => ErrorStage::Steering,
            Self::TurnFailed { .. } => ErrorStage::Terminal,
            Self::ContextSpine { .. } => ErrorStage::ContextSpine,
            Self::TurnCancelled => ErrorStage::Terminal,
        }
    }

    pub fn classification(&self) -> ErrorClassification {
        match self {
            Self::Journal { .. } => ErrorClassification::Journal,
            Self::ProviderSetup { classification, .. }
            | Self::ProviderStream { classification, .. } => *classification,
            // Python classifies stage=provider (a provider-side fault such as
            // a leaked-only generation) as a server class.
            Self::ProviderMessage { .. } => ErrorClassification::Server,
            Self::ProviderIncomplete { .. } => ErrorClassification::Unknown,
            Self::ProviderAbnormalFinish { .. } => ErrorClassification::Unknown,
            Self::ProviderToolContinuation { .. } => ErrorClassification::Unknown,
            Self::ToolCallIdentity { .. } => ErrorClassification::Tool,
            Self::Tool { .. } => ErrorClassification::Tool,
            Self::ContinuationExhausted { .. } => ErrorClassification::Budget,
            Self::Steering { .. } => ErrorClassification::Journal,
            Self::TurnFailed { .. } => ErrorClassification::Engine,
            Self::ContextSpine { .. } => ErrorClassification::Engine,
            Self::TurnCancelled => ErrorClassification::Cancelled,
        }
    }

    /// The byte-stable terminal message: the text the `error` terminal row
    /// carries (unchanged pre-H2 text bytes) and the `Display` output.
    pub fn terminal_text(&self) -> &str {
        match self {
            Self::Journal { source, .. } => source,
            Self::ProviderSetup { message, .. } => message,
            Self::ProviderStream { message, .. } => message,
            Self::ProviderMessage { message, .. } => message,
            Self::ProviderIncomplete { message, .. } => message,
            Self::ProviderAbnormalFinish { message, .. } => message,
            Self::ProviderToolContinuation { message, .. } => message,
            Self::ToolCallIdentity { message, .. } => message,
            Self::Tool { message, .. } => message,
            Self::ContinuationExhausted { message, .. } => message,
            Self::Steering { source, .. } => source,
            Self::TurnFailed { reason } => reason,
            Self::ContextSpine { message } => message,
            Self::TurnCancelled => "turn cancelled",
        }
    }

    /// Kind of the durable terminal row this error produces (the `error` row
    /// for failures; the guardrail value is never terminal-emitted).
    pub fn is_cancel(&self) -> bool {
        matches!(self, Self::TurnCancelled)
    }
}

impl ProviderError {
    /// Display only. The retry policy uses the original typed error.
    pub(crate) fn diagnostic_code(&self) -> Option<String> {
        let Self::Http { status, body, .. } = self else {
            return self.responses_code().map(str::to_owned);
        };
        let body = serde_json::from_str::<serde_json::Value>(body).unwrap_or_default();
        // Google answers a rejected key with a 400. Only the exact reason
        // counts, never the message.
        let google_key = *status == 400
            && body["error"]["details"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["reason"] == "API_KEY_INVALID"));
        let known = crate::provider::responses_error_code(&body)
            .or(google_key.then_some("invalid_api_key"))
            // Only a typed usage refusal can pause queued work. A conflicting
            // body on a normal HTTP refusal cannot create an account limit.
            .filter(|code| !kepik_types::is_provider_usage_limit(code));
        known
            .or(match status {
                401 | 403 => Some("invalid_api_key"),
                404 => Some("model_not_found"),
                429 => Some("rate_limit_exceeded"),
                500..=599 => Some("server_error"),
                _ => None,
            })
            .map(str::to_owned)
    }

    /// The legacy classifier has no distinct signal for a silent stream.
    pub(crate) fn terminal_classification(&self) -> ErrorClassification {
        match self {
            Self::Stall { .. } => ErrorClassification::Stall,
            _ => classify_provider_error(self),
        }
    }
}

/// Typed classification over the provider-error surface (Python-oracle parity
/// binding, see the module doc). The closed vocabulary replaces the design's
/// `http`/`timeout` tokens: explicit 4xx is `content` exactly as the oracle
/// classifies it; stall/protocol/incomplete are `unknown` unless a typed rule
/// says otherwise (our `Stall` lines never carry a timeout keyword, so they
/// are never `transport`).
pub fn classify_provider_error(error: &ProviderError) -> ErrorClassification {
    // A hard quota and a transient 429 share a diagnostic category. Only the
    // latter can retry. Partial output can rule out replay without changing
    // the cause, and a conflicting code must not override a 4xx rejection.
    if matches!(error.http_status(), None | Some(429 | 500..=599)) {
        let code = error.responses_code();
        if code.is_some_and(kepik_types::is_provider_usage_limit) {
            return ErrorClassification::RateLimit;
        }
        match code.and_then(crate::RetryClass::for_responses_code) {
            Some(crate::RetryClass::Server) => return ErrorClassification::Server,
            Some(crate::RetryClass::RateLimit) => return ErrorClassification::RateLimit,
            _ => {}
        }
    }
    match error.http_status() {
        Some(429) => return ErrorClassification::RateLimit,
        Some(400..=499) => return ErrorClassification::Content,
        // This includes an HTML error page under a success status.
        Some(_) => return ErrorClassification::Server,
        None => {}
    }
    match error {
        // A reqwest builder error is a local configuration fault; Python sees
        // the opaque "builder error" text with no classifying keyword.
        ProviderError::Transport(error) if error.is_builder() => ErrorClassification::Unknown,
        ProviderError::Transport(_) => ErrorClassification::Transport,
        // Deterministic local misconfiguration (endpoint unset, credentials
        // embedded): the oracle's text carries no classifying keyword.
        ProviderError::Configuration(_) => ErrorClassification::Unknown,
        // "stream ended without finish or [DONE]"-style protocol faults.
        ProviderError::Stall { .. }
        | ProviderError::Protocol(_)
        | ProviderError::Incomplete(_)
        | ProviderError::UsageLimit { .. }
        | ProviderError::Responses(_)
        | ProviderError::Http { .. } => ErrorClassification::Unknown,
    }
}

/// Every io error inside the engine enters the journal-classification bucket:
/// the error terminal stage/classification vocabulary has no io/generic slot,
/// and the journal boundary is the io surface (persistence, locks, tool
/// receipt ledgers routed through `io::Result`).
impl From<std::io::Error> for EngineError {
    fn from(source: std::io::Error) -> Self {
        Self::Journal {
            n: None,
            kind: Some(source.kind()),
            source: source.to_string(),
        }
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.terminal_text())
    }
}

impl std::error::Error for EngineError {}
