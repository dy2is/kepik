use crate::tools::redact::redact_text;
use async_stream::try_stream;
use futures_util::{Stream, StreamExt};
use kepik_types::{ContextUsage, NormalizedUsage};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::iter::Peekable;
use std::pin::Pin;
use std::str::CharIndices;
use std::time::Duration;
use tokio::time::{timeout, Instant};
use turn_reasoning::{BlockCollector, Habit, Kept, ReasoningCollector, TurnReasoning};

mod accounts;
pub mod chat_reasoning;
pub use accounts::{AccountChoice, AccountLimit, AccountSelector};
mod discovery;
pub use discovery::{CatalogSource, DiscoveredModels};
pub mod gemini;
mod media;
pub(crate) use media::MediaNotice;
pub use media::{InputPolicy, MediaKind};
mod native_catalog;
mod plan;
mod retry_after;
mod sse;
mod stateless;
mod turn_reasoning;
mod validation;
pub use retry_after::RetryAfter;
pub use stateless::ResponseHistory;
pub use turn_reasoning::LearnedReasoning;

#[cfg(test)]
mod w134_chatgpt_preview_request_tests;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Declared function name for a `role: "tool"` result. The Gemini
    /// `functionResponse` part requires the function's declared name, not the
    /// internal call id; the engine carries it here so adapters never have to
    /// guess. Absent for journals written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatToolCall>>,
    /// Optional multimodal attachments (validated before transport for `role == "user"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<MediaPart>>,
    /// Staged reasoning input, always refused. The reasoning of the current
    /// turn is returned from the client's own record of the reply instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Staged opaque signature. This type has no issuing-route or block binding;
    /// requests carrying it fail before transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_signature: Option<String>,
}

/// One media attachment in the provider-neutral message IR.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct MediaPart {
    /// IANA media type, e.g. `image/png`.
    pub media_type: String,
    /// Base64 payload exactly as journaled (`media` user-event field).
    pub data: String,
}

/// Tool definition sent to a provider. `input_schema` is the JSON Schema for
/// the tool's arguments (plan §2.3: schemas ship only when the registry
/// exposes native tools).
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Discrete reasoning-effort levels. The wire spelling is identical on every
/// route that accepts an effort level (OpenAI Responses `reasoning.effort`,
/// Anthropic `output_config.effort`). Higher model-specific levels are a
/// follow-up once model-capability binding exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ReasoningEffort {
    /// Verified wire spelling shared by the effort-accepting routes.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// Opt-in reasoning request configuration for a single turn. Each variant
/// maps to a verified provider wire field; a route that cannot express the
/// variant refuses it before transport rather than silently dropping it.
/// This requests reasoning for the CURRENT turn only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningConfig {
    /// Discrete effort level: OpenAI Responses `reasoning.effort`; Anthropic
    /// adaptive thinking with `output_config.effort` (current models).
    Effort(ReasoningEffort),
    /// Thinking-token budget: Anthropic `thinking.budget_tokens` (legacy
    /// enabled-thinking models); Gemini `thinkingConfig.thinkingBudget`.
    BudgetTokens(u64),
    /// Level listed for this exact model on Chat Completions or Gemini (see
    /// [`chat_reasoning::ReasoningControl`]).
    ChatLevel(chat_reasoning::ReasoningLevel),
}

/// Shared by the request serializers, validation and the turn budget.
pub(crate) const NATIVE_DEFAULT_OUTPUT_TOKENS: u64 = 8192;

/// Per-request options that vary by turn: native tool schemas, the output
/// token budget, and opt-in reasoning configuration. Defaults preserve the
/// pre-parity request shape. An option a protocol cannot express safely is
/// refused before transport rather than silently downgraded or dropped.
#[derive(Debug, Clone, Default)]
pub struct RequestOptions {
    pub tools: Vec<ToolSchema>,
    /// Output-token cap. `None` leaves the provider default. Zero and
    /// protocol/model combinations without a verified wire field are refused.
    pub max_output_tokens: Option<u64>,
    /// Opt-in reasoning effort/budget for this turn. `None` leaves the
    /// provider's own reasoning default and the request shape unchanged.
    /// Variants a route cannot express with a verified wire field are
    /// refused before transport.
    pub reasoning: Option<ReasoningConfig>,
}

/// Verified model-capability binding for peak reasoning (CAP-10 engine
/// adoption). Returns the peak reasoning configuration ONLY for exact model
/// ids whose reasoning surface is verified against authoritative documentation
/// on the resolved route; every other model/route combination returns `None`
/// so the request shape stays unchanged. This is a conservative allowlist, not
/// a prefix guess: the provider catalog carries no capability metadata, and an
/// unverified id must never receive a configuration its route could refuse.
///
/// Verified sources (see the CAP-10 engine-adoption design note for the full
/// matrix and the pending list):
/// - Anthropic adaptive-effort ids: bundled claude-api reference (cached
///   2026-10-06), Thinking & Effort per-model table + exact-id model table.
///   All listed ids accept `thinking: {"type":"adaptive"}` with
///   `output_config.effort` (`Effort` wire shape); `budget_tokens` is rejected
///   or deprecated on them.
/// - OpenAI Responses ids: developers.openai.com model pages (fetched
///   2026-11-12) — `gpt-6-astra` and `gpt-6.1-sol` both document
///   `reasoning.effort` support for low/medium/high.
///
/// Deliberately unset (pending): legacy Claude budget models (peak budget
/// needs output-budget planning), `claude-opus-4-5` (pre-4.6 thinking shape),
/// the OpenAI Chat route, and all other unverified ids. Gemini levels have their
/// own table in [`gemini::documented_levels`] and keep the model's default until
/// the person picks one.
pub fn verified_peak_reasoning(protocol: ProviderProtocol, model: &str) -> Option<ReasoningConfig> {
    match protocol {
        ProviderProtocol::Anthropic => match model {
            "claude-fable-5-1" | "claude-mythos-5-1" | "claude-fable-5" | "claude-mythos-5"
            | "claude-opus-5-5" | "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7"
            | "claude-opus-4-6" | "claude-sonnet-5-5" | "claude-sonnet-5" | "claude-sonnet-4-6"
            | "claude-haiku-5-5" => Some(ReasoningConfig::Effort(ReasoningEffort::High)),
            _ => None,
        },
        ProviderProtocol::OpenAiResponses => match model {
            "gpt-6-astra" | "gpt-6.1-sol" => Some(ReasoningConfig::Effort(ReasoningEffort::High)),
            _ => None,
        },
        // Both send a level only when the person picked it from the model's
        // own list. Nothing is raised to a peak for them.
        ProviderProtocol::OpenAi | ProviderProtocol::Gemini => None,
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct ChatToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// F6a2: the provider-neutral projected request handed to
/// [`ProviderClient::stream_chat_projected`].
///
/// The context projection keeps `system` roles for prefix/tail stability (h130
/// economics, pinned by `fixtures/context-memory/role_mapping_v1/`). The role
/// remap happens ONCE at the boundary — `context_pipeline::map_projection` —
/// producing the Python-IR roles the legacy adapters already understand. The
/// genuine system prompt is HOISTED out of `messages` into [`Self::system`];
/// each route then lays the two out per its own verified shape (Anthropic
/// top-level `system` ARRAY with `cache_control`, Gemini `systemInstruction`,
/// Responses `system` input item, OpenAI Chat leading `system` message).
/// `provider` never imports `memory`: this type is declared here, and the
/// mapper that PRODUCES it lives in `context_pipeline` (memory may import
/// provider for [`ChatToolCall`] — the recorded edge).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProjectedRequest {
    /// The GENUINE system prompt (projection seat `system`). Empty => omitted
    /// from the wire entirely (no system array, no leading system message, no
    /// `systemInstruction`); the empty-system seat is never fabricated.
    pub system: String,
    /// Python-IR messages in view order (`system` | `user` | `assistant` |
    /// `tool`). The genuine system seat is NOT here (it was hoisted).
    pub messages: Vec<ChatMessage>,
    /// Stable prefix and history boundaries in `messages`. Anthropic maps
    /// them to cache_control blocks. Supported stateless Responses routes
    /// use the history endpoint to exclude the changing working state.
    pub cache_breakpoints: Vec<usize>,
}

impl ProjectedRequest {
    /// Content-free UTF-8 sizes before adapter conversion. Message content
    /// includes tool results, excluding the hoisted system, arguments and schemas.
    pub(crate) fn projection_metrics(&self) -> Value {
        let mut content_bytes = 0usize;
        let mut tool_calls = 0usize;
        let mut tool_results = 0usize;
        let mut tool_result_bytes = 0usize;
        for message in &self.messages {
            content_bytes += message.content.len();
            tool_calls += message.tool_calls.as_ref().map_or(0, Vec::len);
            if message.role == "tool" {
                tool_results += 1;
                tool_result_bytes += message.content.len();
            }
        }
        serde_json::json!({
            "system_bytes": self.system.len(),
            "messages": self.messages.len(),
            "message_content_bytes": content_bytes,
            "tool_calls": tool_calls,
            "tool_results": tool_results,
            "tool_result_bytes": tool_result_bytes,
        })
    }
}

/// Which wire layout a request used. A caller/test LABEL, never a wire field.
/// `Legacy` is today's byte-exact path
/// ([`ProviderClient::stream_chat_with_protocol_options`], the OFF/rollback
/// shield); `Projected` is the F6 context-spine path
/// ([`ProviderClient::stream_chat_projected`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireLayout {
    Legacy,
    Projected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    pub provider_index: usize,
    pub args_repaired: bool,
    pub error: Option<String>,
    /// The provider's own identifier for this call, retained after the engine
    /// replaces the internal ID. The plan requires the provider ID to survive
    /// the internal-ID rewrite; the provider-facing wire keeps only `id`.
    pub provider_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub raw: Value,
}

/// One input dimension's latest explicit report in this attempt. Null and
/// omitted fields leave the state alone; an invalid report replaces it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum InputCounter {
    #[default]
    Unreported,
    Valid(u64),
    Invalid,
}

impl InputCounter {
    fn absorb(&mut self, field: Option<&Value>) {
        if let Some(value) = field.filter(|value| !value.is_null()) {
            *self = value.as_u64().map_or(Self::Invalid, Self::Valid);
        }
    }

    fn optional_count(self) -> Result<Option<u64>, ()> {
        match self {
            Self::Unreported => Ok(None),
            Self::Valid(value) => Ok(Some(value)),
            Self::Invalid => Err(()),
        }
    }
}

/// F6a4 — the provider-reported context of ONE provider attempt.
///
/// Legacy [`Usage`] samples can be partial (Anthropic typically reports input
/// at `message_start` and only output at `message_delta`). For each input
/// dimension the latest non-null raw field wins. A malformed field suppresses
/// the observation until that same field reports a valid count, including zero.
/// Legacy samples and their raw values are not modified.
///
/// The two Anthropic cache counters are disjoint from its uncached
/// `input_tokens` and are therefore additive; the inclusive routes (OpenAI
/// Chat, OpenAI Responses, Gemini) already count cached input inside their
/// prompt count, so their cache breakdown is never added a second time.
///
/// One accumulator belongs to one attempt: retries, tool continuations, and a
/// later turn each start from [`RequestContextUsage::default`], so no
/// observation is ever inherited across an attempt boundary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestContextUsage {
    input_tokens: InputCounter,
    cache_read_input_tokens: InputCounter,
    cache_creation_input_tokens: InputCounter,
    /// Inclusive-route cache breakdowns (OpenAI Chat/Responses details,
    /// Gemini cachedContentTokenCount): subsets of the reported input
    /// count, recorded for observability only — never added to the input
    /// total, unlike the additive Anthropic counters above.
    inclusive_cache_read_tokens: InputCounter,
    inclusive_cache_write_tokens: InputCounter,
    output_tokens: Option<u64>,
}

impl RequestContextUsage {
    /// Fold one provider sample of the current attempt into this observation.
    pub fn absorb(&mut self, protocol: ProviderProtocol, sample: &Usage) {
        let input_key = match protocol {
            ProviderProtocol::OpenAi => "prompt_tokens",
            ProviderProtocol::OpenAiResponses | ProviderProtocol::Anthropic => "input_tokens",
            ProviderProtocol::Gemini => "promptTokenCount",
        };
        // The legacy normalized count alone cannot distinguish an absent
        // field from an invalid one. Only the raw field can replace it here.
        self.input_tokens.absorb(sample.raw.get(input_key));

        let output_tokens = if protocol == ProviderProtocol::Anthropic {
            self.cache_read_input_tokens
                .absorb(sample.raw.get("cache_read_input_tokens"));
            self.cache_creation_input_tokens
                .absorb(sample.raw.get("cache_creation_input_tokens"));
            sample
                .raw
                .get("output_tokens")
                .and_then(Value::as_u64)
                .or(sample.completion_tokens)
        } else {
            // Inclusive cache breakdowns are subsets of the reported
            // input count: absorbed for the normalized observation only.
            match protocol {
                ProviderProtocol::OpenAiResponses => {
                    self.inclusive_cache_read_tokens
                        .absorb(sample.raw.pointer("/input_tokens_details/cached_tokens"));
                    self.inclusive_cache_write_tokens.absorb(
                        sample
                            .raw
                            .pointer("/input_tokens_details/cache_write_tokens"),
                    );
                }
                ProviderProtocol::OpenAi => {
                    self.inclusive_cache_read_tokens
                        .absorb(sample.raw.pointer("/prompt_tokens_details/cached_tokens"));
                }
                ProviderProtocol::Gemini => {
                    self.inclusive_cache_read_tokens
                        .absorb(sample.raw.get("cachedContentTokenCount"));
                }
                ProviderProtocol::Anthropic => {}
            }
            sample.completion_tokens
        };
        self.output_tokens = output_tokens.or(self.output_tokens);
    }

    /// The completed attempt's observation requires reported input and no
    /// invalid additive cache counts. Unreported cache counts stay optional;
    /// invalid ones must not be zero-filled into an apparently exact total.
    pub fn observation(&self) -> Option<ContextUsage> {
        let InputCounter::Valid(input_tokens) = self.input_tokens else {
            return None;
        };
        Some(ContextUsage {
            input_tokens,
            cache_read_input_tokens: self.cache_read_input_tokens.optional_count().ok()?,
            cache_creation_input_tokens: self.cache_creation_input_tokens.optional_count().ok()?,
            output_tokens: self.output_tokens,
        })
    }

    /// Normalized per-attempt observation for journaling: every protocol's
    /// cache counters ride here with their own semantics — additive for
    /// Anthropic (mirroring [`Self::observation`]), inclusive subsets for
    /// OpenAI Chat/Responses and Gemini. An invalid counter, or an
    /// inclusive read count exceeding the reported input, suppresses the
    /// whole observation instead of fabricating a dimension. Unreported
    /// dimensions stay `None` (absent is never rewritten as zero; an
    /// explicit provider zero is `Some(0)`).
    pub fn observation_normalized(&self) -> Option<NormalizedUsage> {
        let InputCounter::Valid(input_tokens) = self.input_tokens else {
            return None;
        };
        let cache_read_tokens = self.cache_read_input_tokens.optional_count().ok()?;
        let cache_creation_tokens = self.cache_creation_input_tokens.optional_count().ok()?;
        let inclusive_read = self.inclusive_cache_read_tokens.optional_count().ok()?;
        let inclusive_write = self.inclusive_cache_write_tokens.optional_count().ok()?;
        let inclusive_total = match (inclusive_read, inclusive_write) {
            (Some(read), Some(write)) => Some(read.checked_add(write)?),
            (Some(read), None) => Some(read),
            (None, Some(write)) => Some(write),
            (None, None) => None,
        };
        if inclusive_total.is_some_and(|total| total > input_tokens) {
            return None;
        }
        Some(NormalizedUsage {
            input_tokens: Some(input_tokens),
            output_tokens: self.output_tokens,
            reasoning_tokens: None,
            thought_tokens: None,
            cache_read_tokens: cache_read_tokens.or(inclusive_read),
            cache_write_tokens: inclusive_write,
            cache_creation_tokens,
            total_tokens: None,
            extra: Default::default(),
        })
    }

    /// True when the attempt reported input but the normalized
    /// observation was actively suppressed (an invalid cache counter or
    /// an incoherent inclusive breakdown) — distinct from a route that
    /// simply never reports cache dimensions. Journaled so downstream
    /// tallies can mark coverage partial instead of silently dropping it.
    pub fn normalized_suppressed(&self) -> bool {
        matches!(self.input_tokens, InputCounter::Valid(_))
            && self.observation_normalized().is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProviderEvent {
    Text(String),
    Thinking {
        text: String,
        signature: Option<String>,
        // A protocol-level summary marker, never inferred from a model name
        // or from an untyped `reasoning_content` field on a proxy route.
        summary: bool,
    },
    Artifact(Value),
    ToolCall(ToolCall),
    Usage(Usage),
    Finish(FinishReason),
    FinishMetadata(Value),
    Error(String),
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderProtocol {
    OpenAi,
    OpenAiResponses,
    Anthropic,
    Gemini,
}

impl ProviderProtocol {
    /// Stable journal/wire name (matches the `KEPIK_PROTOCOL` spellings).
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderProtocol::OpenAi => "openai",
            ProviderProtocol::OpenAiResponses => "openai_responses",
            ProviderProtocol::Anthropic => "anthropic",
            ProviderProtocol::Gemini => "gemini",
        }
    }
}

#[derive(Debug)]
pub enum ProviderError {
    Transport(reqwest::Error),
    /// Deterministic local misconfiguration (endpoint unset, not absolute
    /// http(s), credentials embedded in the URL, control bytes in the API
    /// key). Never retried: the same inputs can only produce the same fault.
    /// The message names the setting to fix and never echoes the value.
    Configuration(String),
    Http {
        status: u16,
        body: String,
        retry_after: Option<RetryAfter>,
    },
    UsageLimit {
        status: Option<u16>,
        code: &'static str,
        limit: Option<AccountLimit>,
    },
    Responses(ResponsesFailure),
    Protocol(String),
    Incomplete(String),
    Stall {
        phase: &'static str,
        seconds: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsesFailureKind {
    Http(u16),
    Failed,
    Incomplete,
    ErrorEvent,
    InvalidCompletion,
}

/// Observed Responses failure facts, not a retry or billing decision.
pub struct ResponsesFailure {
    kind: ResponsesFailureKind,
    code: Option<&'static str>,
    request_id: Option<String>,
    retry_after: Option<RetryAfter>,
    pub(crate) output_visible: bool,
    // A provider can report billed tokens or a provisional item without
    // yielding a public event. That distinction survives a same-login retry.
    account_output: bool,
    switch_limit: Option<AccountLimit>,
}

impl ResponsesFailure {
    pub fn kind(&self) -> ResponsesFailureKind {
        self.kind
    }

    /// An allowlisted provider error code or incomplete reason, when present.
    pub fn code(&self) -> Option<&'static str> {
        self.code
    }

    /// The checked `x-request-id` from the response headers, not the response
    /// object's ID or the engine's local request ID. Not printed by default.
    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }
}

impl fmt::Debug for ResponsesFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponsesFailure")
            .field("kind", &self.kind)
            .field("code", &self.code)
            .field("has_request_id", &self.request_id.is_some())
            .finish()
    }
}

impl ProviderError {
    pub(crate) fn may_have_output_on_retry(&self) -> bool {
        match self {
            Self::Responses(failure) => failure.account_output,
            // A broken stream can end with an uncommitted frame in the
            // decoder. Retry normally but keep this request on its account.
            Self::Transport(error) => !error.is_connect(),
            Self::Stall { .. } => true,
            _ => false,
        }
    }

    pub(crate) fn account_limit(&self) -> Option<AccountLimit> {
        match self {
            Self::Responses(failure) if !failure.output_visible => failure.switch_limit,
            Self::UsageLimit { limit, .. } => *limit,
            _ => None,
        }
    }

    pub(crate) fn responses_code(&self) -> Option<&'static str> {
        match self {
            Self::UsageLimit { code, .. } => Some(*code),
            Self::Responses(failure) => failure.code(),
            _ => None,
        }
    }

    pub(crate) fn retry_after(&self) -> Option<RetryAfter> {
        match self {
            Self::Responses(failure) => failure.retry_after,
            Self::Http { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::UsageLimit { status, .. } => *status,
            Self::Http { status, .. }
            | Self::Responses(ResponsesFailure {
                kind: ResponsesFailureKind::Http(status),
                ..
            }) => Some(*status),
            _ => None,
        }
    }

    /// Canonical transport-error constructor. Every `reqwest::Error` that
    /// becomes a [`ProviderError::Transport`] must pass through here so its
    /// URL is stripped first: a base URL carrying credentials in userinfo or
    /// a query string must not be able to reach the journal or the terminal
    /// through a transport error's Display.
    pub(crate) fn transport(error: reqwest::Error) -> Self {
        Self::Transport(error.without_url())
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => {
                // A reqwest "builder error" is a local configuration fault
                // (empty/malformed endpoint URL, invalid header value, bad
                // proxy). It is deterministic and cannot be fixed by
                // retrying. Its one-line Display is only the opaque text
                // "builder error"; the real cause lives in the error's source
                // chain, so surface that instead of hiding it. The URL has
                // already been stripped by [`ProviderError::transport`] at
                // the call sites, and the cause is redacted + bounded, so no
                // credentials can reach the journal or the terminal.
                if error.is_builder() {
                    write!(f, "provider request configuration error: {error}")?;
                    if let Some(cause) = error.source() {
                        let cause = redact_text(&cause.to_string());
                        let bounded: String = cause.chars().take(200).collect();
                        if !bounded.trim().is_empty() {
                            write!(f, ": {bounded}")?;
                        }
                    }
                    Ok(())
                } else {
                    write!(f, "provider transport error: {error}")
                }
            }
            Self::Configuration(reason) => write!(f, "provider configuration error: {reason}"),
            Self::Http {
                status,
                body,
                retry_after,
            } => {
                write!(f, "provider HTTP {status}")?;
                if let Some(hint) = retry_after {
                    write!(f, " ({hint})")?;
                }
                write!(f, ": {body}")
            }
            Self::UsageLimit {
                status: Some(status),
                code,
                ..
            } => write!(f, "provider HTTP {status} ({code})"),
            Self::UsageLimit {
                status: None, code, ..
            } => write!(f, "provider stream usage limit ({code})"),
            Self::Responses(failure) => {
                match failure.kind {
                    ResponsesFailureKind::Http(status) => write!(f, "Responses HTTP {status}")?,
                    ResponsesFailureKind::Failed => f.write_str("Responses response failed")?,
                    ResponsesFailureKind::Incomplete => {
                        f.write_str("Responses response incomplete")?
                    }
                    ResponsesFailureKind::ErrorEvent => {
                        f.write_str("Responses stream reported an error")?
                    }
                    ResponsesFailureKind::InvalidCompletion => {
                        f.write_str("Responses completion did not report completed status")?
                    }
                }
                if let Some(code) = failure.code {
                    write!(f, " ({code})")?;
                }
                if let Some(hint) = failure.retry_after {
                    write!(f, " ({hint})")?;
                }
                Ok(())
            }
            Self::Protocol(error) => write!(f, "provider protocol error: {error}"),
            Self::Incomplete(error) => write!(f, "incomplete provider stream: {error}"),
            Self::Stall { phase, seconds } => {
                write!(f, "provider stream stalled during {phase} after {seconds}s")
            }
        }
    }
}

impl Error for ProviderError {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestPurpose {
    Task,
    ContextReview,
}

#[derive(Debug, Serialize)]
struct ReviewLimits {
    reasoning_effort: &'static str,
    max_tokens: u32,
}

impl RequestPurpose {
    /// Only this exact route has been verified for both wire options.
    /// A model name alone cannot qualify an arbitrary OpenAI-compatible host.
    fn review_limits(
        self,
        url: &str,
        model: &str,
        options: &RequestOptions,
    ) -> Option<ReviewLimits> {
        (self == Self::ContextReview
            && options.tools.is_empty()
            && url == "https://api.experientiallabs.ai/v1/chat/completions"
            && model == "deepseek-v4.1-flash-1214-uncensored")
            .then_some(ReviewLimits {
                reasoning_effort: "none",
                max_tokens: 1200,
            })
    }
}

#[derive(Debug, Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<Value>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Value>,
    /// MiniMax/MiMo upstreams need `reasoning_split` to emit structured
    /// `delta.tool_calls`; without it the model leaks raw native tool-call
    /// tokens into `delta.content` (Python `_stream_openai` sets the same
    /// field for minimax/mimo ids). `None` keeps the request shape unchanged
    /// for every other model.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_split: Option<bool>,
    #[serde(flatten)]
    review: Option<ReviewLimits>,
    /// The chosen reasoning level under the field this service reads.
    #[serde(flatten)]
    reasoning: Map<String, Value>,
}

/// OpenAI Chat Completions tool declaration (plan §2.3: schemas only when the
/// registry exposes native tools).
fn openai_tool_schemas(tools: &[ToolSchema]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                },
            })
        })
        .collect()
}

// ChatMessage is the provider-neutral history, not the Chat Completions
// wire schema. In particular, function arguments must be JSON-encoded text.
// `kept` finds what the service itself left on a reply of this turn.
fn chat_messages(
    messages: &[ChatMessage],
    kept: impl Fn(&[ChatToolCall]) -> Option<std::sync::Arc<Kept>>,
) -> Vec<Value> {
    messages
        .iter()
        .map(|message| {
            let content = match &message.media {
                Some(media) if message.role == "user" && !media.is_empty() => {
                    let mut parts = Vec::with_capacity(media.len() + 1);
                    if !message.content.is_empty() {
                        parts.push(serde_json::json!({
                            "type": "text",
                            "text": message.content,
                        }));
                    }
                    parts.extend(media.iter().map(MediaPart::chat_part));
                    Value::Array(parts)
                }
                _ => Value::String(message.content.clone()),
            };
            let mut value = serde_json::json!({
                "role": message.role,
                "content": content,
            });
            if let Some(calls) = &message.tool_calls {
                value["tool_calls"] = Value::Array(
                    calls
                        .iter()
                        .map(|call| {
                            serde_json::json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.arguments.to_string(),
                                },
                            })
                        })
                        .collect(),
                );
                if let Some(kept) = kept(calls) {
                    kept.attach(&mut value);
                }
            }
            if let Some(call_id) = &message.tool_call_id {
                value["tool_call_id"] = Value::String(call_id.clone());
            }
            value
        })
        .collect()
}

#[derive(Debug, Serialize)]
struct StreamOptions {
    include_usage: bool,
}

pub type ProviderStream = Pin<Box<dyn Stream<Item = Result<ProviderEvent, ProviderError>> + Send>>;

/// Total deadline for one read-only `/v1/models` catalog request (Python
/// `Client.list_models` uses the same 15s budget).
pub const MODEL_CATALOG_TIMEOUT: Duration = Duration::from_secs(15);
/// Deadline for a streaming request to reach response headers. Python bounds
/// the same phase with `httpx` `timeout=600`; without it a provider that
/// accepts the connection and never answers parks the turn "running" forever
/// (the stall watchdog only starts after headers arrive). The streaming body
/// stays unbounded after headers, exactly as the oracle's per-content stall
/// clock governs it.
pub const STREAM_HEADERS_TIMEOUT: Duration = Duration::from_secs(600);
/// Inactivity deadline before the first content/event frame arrives.
/// Deep reasoning models can pause silently for >60s before emitting output.
const FIRST_CONTENT_STALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Inactivity deadline between chunks once streaming has begun.
const NEXT_CONTENT_STALL_TIMEOUT: Duration = Duration::from_secs(90);
/// Deadline for consuming a non-success response body. Retryable 429/5xx
/// responses must reach the engine's bounded retry loop even when a proxy sends
/// headers and then stalls its diagnostic body.
const HTTP_ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// Error bodies are diagnostic only; bound them before redaction/journaling.
const MAX_HTTP_ERROR_BODY_BYTES: usize = 64 * 1024;
/// Maximum number of catalog entries returned by [`ProviderClient::list_models`].
pub const MAX_MODEL_CATALOG_ENTRIES: usize = 500;
/// Maximum length, in characters, of an accepted catalog model id.
pub const MAX_MODEL_ID_CHARS: usize = 200;
/// Upper bound on the catalog response body; a larger body is a protocol error.
const MAX_MODEL_CATALOG_BYTES: usize = 8 * 1024 * 1024;

/// A shared context window and separate input/output ceilings have different
/// meanings. An input ceiling alone says nothing about the output allowance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelLimits {
    pub context_length: Option<u64>,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    /// Estimate when there is no verified window. An estimate is neither
    /// a hard output cap nor proof that input has its own token budget.
    pub fallback_window: Option<u64>,
}

impl ModelLimits {
    /// Upper bound on input before any shared-window output reservation.
    pub fn window(self) -> Option<u64> {
        [self.context_length, self.max_input_tokens]
            .into_iter()
            .flatten()
            .filter(|n| *n > 0)
            .min()
            .or_else(|| self.fallback_window.filter(|n| *n > 0))
    }
}

/// One provider catalog entry. Limits are present only when the provider
/// reported a positive integer for them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelEntry {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
}

impl ModelEntry {
    pub fn limits(&self) -> ModelLimits {
        ModelLimits {
            context_length: self.context_length.filter(|n| *n > 0),
            max_input_tokens: self.max_input_tokens.filter(|n| *n > 0),
            max_output_tokens: self.max_output_tokens.filter(|n| *n > 0),
            ..Default::default()
        }
    }
}

/// A model id is an RPC target, not a display label: refuse empty, padded,
/// overlong, or control-character ids instead of sanitizing them.
pub fn is_valid_catalog_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.trim() == id
        && id.chars().count() <= MAX_MODEL_ID_CHARS
        && !id.chars().any(char::is_control)
}

/// Shorter keys are local placeholders, not secrets.
const SHORT_KEY_BYTES: usize = 6;

/// Short local placeholders often occur inside ordinary model names.
fn echoes_credential(value: &str, key: &str) -> bool {
    !key.is_empty() && (value == key || (key.len() >= SHORT_KEY_BYTES && value.contains(key)))
}

fn check_catalog_strings<'a>(
    fields: impl IntoIterator<Item = &'a String>,
    api_key: &str,
) -> Result<(), ProviderError> {
    if fields.into_iter().any(|s| echoes_credential(s, api_key)) {
        return Err(ProviderError::Protocol(
            "The model catalog repeated a credential. Its contents were withheld.".into(),
        ));
    }
    Ok(())
}

fn positive_limit(value: Option<&Value>) -> Option<u64> {
    // `as_u64` refuses booleans, floats, strings, and negative numbers,
    // matching Python's `isinstance(value, int) and value > 0` filter.
    value.and_then(Value::as_u64).filter(|value| *value > 0)
}

/// Service facts from the same bounded response as the launcher's model list.
/// Only normalized fields may leave discovery. No raw metadata is retained.
pub struct ListedModels {
    pub entries: Vec<ModelEntry>,
    pub facts: BTreeMap<String, Value>,
}

fn parse_model_catalog(json: &Value) -> Result<ListedModels, ProviderError> {
    let data = json
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| json.get("models").and_then(Value::as_array))
        .or_else(|| json.as_array())
        .ok_or_else(|| {
            ProviderError::Protocol("model catalog response has no data array".into())
        })?;
    let mut entries: Vec<ModelEntry> = Vec::new();
    let mut facts = BTreeMap::new();
    for item in data {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_catalog_model_id(id) || entries.iter().any(|entry| entry.id == id) {
            continue;
        }
        let limits = discovery::extract_limits(item, false);
        let mut row = discovery::describe(id, item, "", CatalogSource::Standard);
        if let Some(fields) = row.as_object_mut() {
            fields.retain(|name, _| {
                matches!(
                    name.as_str(),
                    "vision"
                        | "audio"
                        | "video"
                        | "file"
                        | "tools"
                        | "reasoning"
                        | "reasoning_levels"
                        | "reasoning_default"
                        | "reasoning_field"
                        | "reasoning_origin"
                )
            });
            if !fields.is_empty() {
                facts.insert(id.to_owned(), row);
            }
        }
        entries.push(ModelEntry {
            id: id.to_owned(),
            context_length: limits.context_length,
            max_input_tokens: limits.max_input_tokens,
            max_output_tokens: limits.max_output_tokens,
        });
        if entries.len() == MAX_MODEL_CATALOG_ENTRIES {
            break;
        }
    }
    Ok(ListedModels { entries, facts })
}

fn provider_http_client() -> Client {
    // Provider requests carry prompts, tool arguments, and credentials. Never
    // follow redirects: a cross-origin 307/308 can replay the body at another
    // endpoint, and header stripping alone is insufficient (multi-hop and
    // same-host scheme-downgrade cases exist). Treat 3xx as an ordinary HTTP
    // response so the caller reports it without sending a second request.
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("redirect-free provider HTTP client builds")
}

/// Cloneable so a child engine (B4(b2)) can reuse the parent's endpoint,
/// credentials and protocol without re-reading any configuration. `Client` is
/// an `Arc` handle, so the clone shares the connection pool.
#[derive(Clone)]
pub struct ProviderClient {
    client: Client,
    account: Option<accounts::Binding>,
    base_url: String,
    /// Custom chat endpoints already include their exact protocol prefix.
    exact_chat_base: bool,
    api_key: String,
    protocol: Option<ProviderProtocol>,
    input_policy: InputPolicy,
    responses_storage_disabled: bool,
    explicit_prompt_cache_disabled: bool,
    responses_history: Option<ResponseHistory>,
    text_history: Option<stateless::TextHistory>,
    tools_disabled: bool,
    chat_reasoning: Option<(String, Option<chat_reasoning::ReasoningControl>)>,
    turn_reasoning: TurnReasoning,
    learned_reasoning: LearnedReasoning,
    /// Header deadline for streaming requests (D1). Production always uses
    /// [`STREAM_HEADERS_TIMEOUT`]; tests shorten it to prove the bound fires.
    headers_timeout: Duration,
}

impl ProviderClient {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            client: provider_http_client(),
            account: None,
            base_url: normalize_base_url(&base_url.into()),
            exact_chat_base: false,
            api_key: api_key.into(),
            protocol: None,
            input_policy: InputPolicy::default(),
            responses_storage_disabled: false,
            explicit_prompt_cache_disabled: false,
            responses_history: None,
            text_history: None,
            tools_disabled: false,
            chat_reasoning: None,
            turn_reasoning: TurnReasoning::default(),
            learned_reasoning: LearnedReasoning::default(),
            headers_timeout: STREAM_HEADERS_TIMEOUT,
        }
    }

    pub fn with_protocol(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        protocol: ProviderProtocol,
    ) -> Self {
        Self {
            client: provider_http_client(),
            account: None,
            base_url: normalize_base_url(&base_url.into()),
            exact_chat_base: false,
            api_key: api_key.into(),
            protocol: Some(protocol),
            input_policy: InputPolicy::default(),
            responses_storage_disabled: false,
            explicit_prompt_cache_disabled: false,
            responses_history: None,
            text_history: None,
            tools_disabled: false,
            chat_reasoning: None,
            turn_reasoning: TurnReasoning::default(),
            learned_reasoning: LearnedReasoning::default(),
            headers_timeout: STREAM_HEADERS_TIMEOUT,
        }
    }

    /// Construct a client for an explicitly selected protocol without proxies or redirects.
    ///
    /// Credentials still go in the protocol's request headers, not client
    /// defaults. First-party endpoint and account policy belong to the caller.
    pub fn with_direct_protocol(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        protocol: ProviderProtocol,
    ) -> Result<Self, ProviderError> {
        let base_url = normalize_base_url(&base_url.into());
        let api_key = api_key.into();
        validate_endpoint(&base_url, &api_key)?;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(ProviderError::transport)?;
        Ok(Self {
            client,
            account: None,
            base_url,
            exact_chat_base: false,
            api_key,
            protocol: Some(protocol),
            input_policy: InputPolicy::default(),
            responses_storage_disabled: false,
            explicit_prompt_cache_disabled: false,
            responses_history: None,
            text_history: None,
            tools_disabled: false,
            chat_reasoning: None,
            turn_reasoning: TurnReasoning::default(),
            learned_reasoning: LearnedReasoning::default(),
            headers_timeout: STREAM_HEADERS_TIMEOUT,
        })
    }

    pub(crate) fn uses_stateless_responses(&self) -> bool {
        self.responses_history.is_some()
    }

    /// Send `store: false` on OpenAI Responses requests. By default the field is omitted.
    pub fn with_responses_storage_disabled(mut self) -> Self {
        self.responses_storage_disabled = true;
        self
    }

    /// Share what services taught about their reasoning fields across turns.
    pub fn with_learned_reasoning(mut self, known: LearnedReasoning) -> Self {
        self.learned_reasoning = known;
        self
    }

    #[cfg(test)]
    fn with_headers_timeout(mut self, headers_timeout: Duration) -> Self {
        self.headers_timeout = headers_timeout;
        self
    }

    /// Bound the request build+send phase before headers. The streaming body
    /// is deliberately not bounded here: a long generation is healthy, and
    /// the per-content stall clock owns silence after headers.
    async fn send_streaming(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ProviderError> {
        timeout(self.headers_timeout, request.send())
            .await
            .map_err(|_| ProviderError::Stall {
                phase: "request headers",
                seconds: self.headers_timeout.as_secs().max(1),
            })?
            .map_err(ProviderError::transport)
    }

    /// Compatibility helper. Production engine code should consume
    /// [`stream_chat`] and preserve typed partial events/errors.
    pub async fn send_chat(
        &self,
        model: &str,
        messages: Vec<ChatMessage>,
    ) -> Result<String, Box<dyn Error>> {
        let messages = self
            .prepare_media(ProviderProtocol::OpenAi, &messages)?
            .unwrap_or(messages);
        let url = self.chat_endpoint("chat/completions");
        let body = ChatRequest {
            model,
            messages: chat_messages(&messages, |_| None),
            stream: false,
            stream_options: None,
            tools: Vec::new(),
            reasoning_split: None,
            review: None,
            reasoning: Map::new(),
        };
        let mut request = self.client.post(url).json(&body);
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "API error status {}: {}",
                status,
                diagnostic_body(response, &self.api_key).await
            )
            .into());
        }
        let json: Value = response.json().await?;
        json["choices"][0]["message"]["content"]
            .as_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| "provider response has no text content".into())
    }

    fn chat_endpoint(&self, path: &str) -> String {
        if self.exact_chat_base
            || matches!(
                self.base_url.as_str(),
                "https://api.z.ai/api/coding/paas/v4" | "https://api.z.ai/api/paas/v4"
            )
        {
            format!("{}/{path}", self.base_url)
        } else {
            format!("{}/v1/{path}", self.base_url)
        }
    }

    /// Read-only provider model catalog: `GET {base}/v1/models`.
    ///
    /// Entries with unsafe ids are skipped and the list is bounded to
    /// [`MAX_MODEL_CATALOG_ENTRIES`]. Transport errors have their URL removed
    /// so a base URL carrying credentials cannot leak through `Display`; the
    /// API key is only ever sent as a bearer header.
    pub async fn list_models(&self) -> Result<Vec<ModelEntry>, ProviderError> {
        Ok(self.list_models_with_facts().await?.entries)
    }

    /// Keep model capabilities without another HTTP request.
    pub async fn list_models_with_facts(&self) -> Result<ListedModels, ProviderError> {
        // Catalog probes must reject the same deterministic endpoint faults as
        // chat before constructing or dialing a request. The daemon catalog
        // also validates for its RPC-level `network_probed` classification,
        // but this protects every direct caller of the provider API.
        validate_endpoint(&self.base_url, &self.api_key)?;
        let url = self.chat_endpoint("models");
        let mut request = self.client.get(url).timeout(MODEL_CATALOG_TIMEOUT);
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }
        let response = request.send().await.map_err(ProviderError::transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(ProviderError::Http {
                retry_after: None,
                status: status.as_u16(),
                body: diagnostic_body(response, &self.api_key).await,
            });
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_MODEL_CATALOG_BYTES as u64)
        {
            return Err(ProviderError::Protocol(
                "model catalog response exceeded size limit".into(),
            ));
        }
        let mut body = Vec::new();
        let mut chunks = response.bytes_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(ProviderError::transport)?;
            if body.len() + chunk.len() > MAX_MODEL_CATALOG_BYTES {
                return Err(ProviderError::Protocol(
                    "model catalog response exceeded size limit".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        let json = serde_json::from_slice::<Value>(&body)
            .map_err(|_| ProviderError::Protocol("model catalog response is not JSON".into()))?;
        let models = parse_model_catalog(&json)?;
        check_catalog_strings(models.entries.iter().map(|m| &m.id), &self.api_key)?;
        Ok(models)
    }

    pub async fn stream_chat(
        &self,
        model: String,
        messages: Vec<ChatMessage>,
    ) -> Result<ProviderStream, ProviderError> {
        self.stream_chat_with_options(model, messages, RequestOptions::default())
            .await
    }

    /// Streaming call with per-turn options: native tool schemas, the
    /// output-token budget (plan §2.3), and opt-in reasoning configuration
    /// (CAP-10 Phase A). The engine is the only caller that supplies options;
    /// protocol defaults preserve the plain text request shape.
    pub async fn stream_chat_with_options(
        &self,
        model: String,
        messages: Vec<ChatMessage>,
        options: RequestOptions,
    ) -> Result<ProviderStream, ProviderError> {
        let protocol = self.resolve_protocol(&model)?;
        self.stream_chat_with_protocol_options(protocol, model, messages, &options)
            .await
    }

    fn resolve_protocol(&self, model: &str) -> Result<ProviderProtocol, ProviderError> {
        if let Some(protocol) = self.protocol {
            return Ok(protocol);
        }
        Self::default_protocol(model)
    }

    /// Resolve the unpinned route before the daemon selects a tool host.
    pub fn default_protocol(model: &str) -> Result<ProviderProtocol, ProviderError> {
        let from_env = std::env::var("KEPIK_PROTOCOL").ok().map(|value| {
            match value.trim().to_ascii_lowercase().as_str() {
                "anthropic" => Ok(ProviderProtocol::Anthropic),
                "gemini" => Ok(ProviderProtocol::Gemini),
                "openai" => Ok(ProviderProtocol::OpenAi),
                "responses" | "openai_responses" => Ok(ProviderProtocol::OpenAiResponses),
                other => Err(ProviderError::Protocol(format!(
                    "unsupported KEPIK_PROTOCOL={other}"
                ))),
            }
        });
        match from_env {
            Some(result) => result,
            None => {
                if model.starts_with("claude-") {
                    Ok(ProviderProtocol::Anthropic)
                } else {
                    Ok(ProviderProtocol::OpenAi)
                }
            }
        }
    }

    /// Keep the route's URL private when applying the local context target.
    pub fn is_loopback_endpoint(&self) -> bool {
        crate::engine::is_loopback_base_url(&self.base_url)
    }

    /// The protocol a request for `model` will actually use (explicit override,
    /// `KEPIK_PROTOCOL`, or model-prefix default). The engine reads this to label
    /// provider-artifact identity with the resolved provider/route rather than a
    /// hardcoded guess. Additive read-only accessor over `resolve_protocol`.
    /// Opaque stable identity of the effective cache route: normalized
    /// endpoint origin (scheme/host/port only — never credentials or
    /// path) + resolved protocol + model, SHA-256 truncated. Journaled
    /// on provider_done so cache-reuse observations only ever segment
    /// against the route that produced them.
    pub fn route_fingerprint(&self, model: &str) -> String {
        use sha2::Digest as _;
        let origin = reqwest::Url::parse(&self.base_url)
            .map(|url| {
                format!(
                    "{}://{}:{}{}",
                    url.scheme(),
                    url.host_str().unwrap_or(""),
                    url.port_or_known_default().unwrap_or(0),
                    url.path()
                )
            })
            .unwrap_or_default();
        let protocol = self
            .resolved_protocol(model)
            .map(|protocol| protocol.as_str())
            .unwrap_or("");
        let digest = sha2::Sha256::digest(format!("{origin}|{protocol}|{model}").as_bytes());
        digest[..6]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn resolved_protocol(&self, model: &str) -> Result<ProviderProtocol, ProviderError> {
        self.resolve_protocol(model)
    }

    pub async fn stream_chat_with_protocol(
        &self,
        protocol: ProviderProtocol,
        model: String,
        messages: Vec<ChatMessage>,
    ) -> Result<ProviderStream, ProviderError> {
        self.stream_chat_with_protocol_options(
            protocol,
            model,
            messages,
            &RequestOptions::default(),
        )
        .await
    }

    pub async fn stream_chat_with_protocol_options(
        &self,
        protocol: ProviderProtocol,
        model: String,
        messages: Vec<ChatMessage>,
        options: &RequestOptions,
    ) -> Result<ProviderStream, ProviderError> {
        self.stream_for_purpose(protocol, model, messages, options, RequestPurpose::Task)
            .await
    }

    pub(crate) async fn stream_for_purpose(
        &self,
        protocol: ProviderProtocol,
        model: String,
        messages: Vec<ChatMessage>,
        options: &RequestOptions,
        purpose: RequestPurpose,
    ) -> Result<ProviderStream, ProviderError> {
        let messages = self.prepare_media(protocol, &messages)?.unwrap_or(messages);
        self.check_options(protocol, options)?;
        validate_endpoint(&self.base_url, &self.api_key)?;
        match protocol {
            ProviderProtocol::OpenAi => {
                self.stream_openai(model, messages, options, purpose, None)
                    .await
            }
            ProviderProtocol::OpenAiResponses => {
                validate_responses_tool_correlation(&messages)?;
                self.stream_openai_responses(model, messages, options, None, None)
                    .await
            }
            ProviderProtocol::Anthropic => self.stream_anthropic(model, messages, options).await,
            ProviderProtocol::Gemini => self.stream_gemini(model, messages, options).await,
        }
    }

    /// F6a2 projected entrypoint: the ON path for the context spine. Takes an
    /// already-mapped [`ProjectedRequest`] (genuine system hoisted out of
    /// `messages`; Python-IR roles in position) and lays it out per route. It
    /// reuses the EXACT same validators as the legacy entrypoint BEFORE any
    /// transport is built — the projected route can never bypass a gate the
    /// OFF path enforces.
    ///
    /// [`Self::stream_chat_with_protocol_options`] stays untouched: the OFF/
    /// rollback layout is today's bytes for every protocol.
    pub async fn stream_chat_projected(
        &self,
        protocol: ProviderProtocol,
        model: String,
        projected: &ProjectedRequest,
        options: &RequestOptions,
    ) -> Result<ProviderStream, ProviderError> {
        self.stream_chat_projected_with_notice(protocol, model, projected, options, None)
            .await
    }

    pub(crate) async fn stream_chat_projected_with_notice(
        &self,
        protocol: ProviderProtocol,
        model: String,
        projected: &ProjectedRequest,
        options: &RequestOptions,
        notice: Option<&MediaNotice>,
    ) -> Result<ProviderStream, ProviderError> {
        let filtered;
        let projected = if let Some(messages) = self.prepare_media(protocol, &projected.messages)? {
            filtered = ProjectedRequest {
                messages,
                system: projected.system.clone(),
                cache_breakpoints: projected.cache_breakpoints.clone(),
            };
            &filtered
        } else {
            projected
        };
        let media = notice.and_then(|n| n.watch(&projected.messages));
        self.check_options(protocol, options)?;
        validate_endpoint(&self.base_url, &self.api_key)?;
        match protocol {
            // OpenAI Chat and Responses are role-passthrough routes: the mapper
            // output already carries the IR roles, and the genuine system is
            // re-placed as a LEADING `system` message / input item (the D19
            // resolution — no `instructions` field exists). The legacy
            // serializers then short-circuit identically at the same visible
            // roles.
            ProviderProtocol::OpenAi => {
                let messages = prefixed_with_system(projected);
                self.stream_openai(model, messages, options, RequestPurpose::Task, media)
                    .await
            }
            ProviderProtocol::OpenAiResponses => {
                validate_responses_tool_correlation(&projected.messages)?;
                let messages = prefixed_with_system(projected);
                self.stream_openai_responses(model, messages, options, Some(projected), media)
                    .await
            }
            ProviderProtocol::Anthropic => {
                self.stream_anthropic_projected(model, projected, options, media)
                    .await
            }
            ProviderProtocol::Gemini => {
                self.stream_gemini_projected(model, projected, options, media)
                    .await
            }
        }
    }

    async fn stream_openai(
        &self,
        model: String,
        messages: Vec<ChatMessage>,
        options: &RequestOptions,
        purpose: RequestPurpose,
        media: Option<media::SentMedia>,
    ) -> Result<ProviderStream, ProviderError> {
        let url = self.chat_endpoint("chat/completions");
        let review = purpose.review_limits(&url, &model, options);
        let reasoning = match options.reasoning {
            Some(ReasoningConfig::ChatLevel(level)) if review.is_none() => {
                self.chat_reasoning_body(&model, level)?
            }
            Some(other) => {
                if let Some(refusal) = reasoning_route_refusal(ProviderProtocol::OpenAi, other) {
                    return Err(refusal);
                }
                Map::new()
            }
            None => Map::new(),
        };
        let route = self.route_fingerprint(&model);
        let turn = self.turn_reasoning.clone();
        turn.clear_pending();
        let projected = turn.projected(&model, &messages);
        let mut messages = chat_messages(&messages, |calls| {
            projected
                .get(&calls.first()?.id)
                .map(|(kept, _)| kept.clone())
        });
        self.learned_reasoning.apply(&route, &mut messages);
        let mut body = ChatRequest {
            model: &model,
            messages,
            stream: true,
            stream_options: Some(StreamOptions {
                include_usage: true,
            }),
            tools: openai_tool_schemas(&options.tools),
            reasoning_split: requires_reasoning_split(&model).then_some(true),
            review,
            reasoning,
        };
        // A service can refuse a reasoning field or insist on it. Follow its
        // own words once, and remember them only if that request then works.
        let mut lesson: Option<(Habit, ProviderError)> = None;
        let response = loop {
            let mut request = self.client.post(&url).json(&body);
            if !self.api_key.is_empty() {
                request = request.bearer_auth(&self.api_key);
            }
            let response = self.send_streaming(request).await?;
            let status = response.status();
            if status.is_success() {
                if is_html_response(&response) {
                    return Err(turn.protect(html_api_error(response, &self.api_key).await, None));
                }
                if let Some((habit, _)) = lesson {
                    self.learned_reasoning.insert(&route, habit);
                }
                break response;
            }
            let head = ErrorHead::of(&response);
            let error_body = read_http_error_body(response, HTTP_ERROR_BODY_TIMEOUT).await;
            let invalid = matches!(status.as_u16(), 400 | 422) && head.retry_after.is_none();
            let habit = error_body
                .as_ref()
                .ok()
                .filter(|_| invalid)
                .and_then(|error| Habit::from_error(&body.messages, error));
            let error = turn.protect(head.into_error(error_body, &self.api_key), habit);
            match (lesson.take(), habit) {
                (Some((_, first)), _) if invalid => return Err(first),
                (None, Some(habit)) => {
                    habit.apply(&mut body.messages);
                    lesson = Some((habit, error));
                }
                _ => return Err(error),
            }
        };
        let mut body_stream = response.bytes_stream();
        let api_key = self.api_key.clone();
        let stream = try_stream! {
            let mut raw_head = Vec::new();
            let mut decoder = SseDecoder::new(requires_reasoning_split(&model));
            decoder.media = media;
            decoder.turn = Some(turn);
            decoder.api_key = api_key;
            let mut saw_content = false;
            let mut last_content = Instant::now();
            loop {
                let wait = if saw_content {
                    NEXT_CONTENT_STALL_TIMEOUT
                } else {
                    FIRST_CONTENT_STALL_TIMEOUT
                };
                let elapsed = last_content.elapsed();
                let remaining = wait.saturating_sub(elapsed);
                let next = timeout(remaining, body_stream.next()).await
                    .map_err(|_| ProviderError::Stall {
                        phase: if saw_content { "next content" } else { "first content" },
                        seconds: wait.as_secs(),
                    })?;
                let Some(chunk) = next else { break };
                let chunk = chunk.map_err(ProviderError::transport)?;
                collect_response_head(&mut raw_head, &chunk);
                let decoded = decoder.feed(&chunk).map_err(ProviderError::Protocol)?;
                // Any non-comment line sets `activity`; valid SSE comment
                // heartbeats (`: keepalive`, `: ping`) reset the inactivity
                // stall clock without prematurely ending the first-content phase.
                let has_activity = decoder.take_activity();
                let has_heartbeat = decoder.take_heartbeat();
                if has_activity {
                    saw_content = true;
                    last_content = Instant::now();
                } else if has_heartbeat {
                    last_content = Instant::now();
                }
                for event in decoded {
                    yield event;
                }
                if decoder.complete || decoder.saw_error {
                    break;
                }
            }
            for event in decoder.finish().map_err(ProviderError::Protocol)? {
                yield event;
            }
            if let Some(refusal) = decoder.refusal {
                Err(refusal)?;
            }
            if !decoder.complete {
                // Python `_stream_openai`: a 200 response carrying an HTML
                // error page under a mislabeled content-type is an API-layer
                // error, not a truncated stream.
                let raw_head = String::from_utf8_lossy(&raw_head);
                if looks_like_html(&raw_head) {
                    Err(ProviderError::Http {
                        retry_after: None,
                        status: 200,
                        body: turn_reasoning::diagnostic(decoder.turn.as_ref(), &http_diagnostic(&raw_head, &decoder.api_key)),
                    })?;
                }
                Err(ProviderError::Incomplete("stream ended without finish or [DONE]".into()))?;
            }
            yield ProviderEvent::Done;
        };
        Ok(Box::pin(stream))
    }

    fn openai_responses_body(
        model: &str,
        messages: &[ChatMessage],
        options: &RequestOptions,
        storage_disabled: bool,
    ) -> Result<Value, ProviderError> {
        // With no stored response to refer to, tool continuation needs the
        // original ordered output items. Correlating flattened ChatMessage
        // rows does not recover those items or bind an artifact to this request.
        if storage_disabled
            && messages.iter().any(|message| {
                message.role == "tool"
                    || message.tool_calls.is_some()
                    || message.tool_call_id.is_some()
                    || message.tool_name.is_some()
            })
        {
            return Err(ProviderError::Configuration(
                "OpenAI Responses with store: false cannot replay tool history without a bound native output batch"
                    .into(),
            ));
        }

        let input = messages
            .iter()
            .map(|message| {
                if message.role == "tool" {
                    return serde_json::json!({
                        "type": "function_call_output",
                        "call_id": message.tool_call_id,
                        "output": message.content,
                    });
                }
                if let Some(tool_calls) = &message.tool_calls {
                    return serde_json::json!({
                        "role": message.role,
                        "content": message.content,
                        "tool_calls": tool_calls,
                    });
                }
                let mut content = Vec::new();
                if !message.content.is_empty()
                    || message.role != "user"
                    || message.media.as_ref().is_none_or(Vec::is_empty)
                {
                    content
                        .push(serde_json::json!({"type": "input_text", "text": message.content}));
                }
                if message.role == "user" {
                    if let Some(media) = &message.media {
                        content.extend(media.iter().map(MediaPart::responses_part));
                    }
                }
                serde_json::json!({
                    "role": message.role,
                    "content": content,
                })
            })
            .collect::<Vec<_>>();
        let mut body = serde_json::json!({
            "model": model,
            "input": input,
            "stream": true,
        });
        if storage_disabled {
            body["store"] = Value::Bool(false);
        }
        if !options.tools.is_empty() {
            body["tools"] = Value::Array(
                options
                    .tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "type": "function",
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.input_schema,
                        })
                    })
                    .collect(),
            );
        }
        if let Some(limit) = options.max_output_tokens {
            body["max_output_tokens"] = Value::from(limit);
        }
        match options.reasoning {
            None => {}
            Some(ReasoningConfig::Effort(effort)) => {
                body["reasoning"] = serde_json::json!({"effort": effort.wire_name()});
            }
            Some(unsupported) => {
                return Err(reasoning_route_refusal(
                    ProviderProtocol::OpenAiResponses,
                    unsupported,
                )
                .expect("Responses refuses every non-effort reasoning variant"));
            }
        }
        Ok(body)
    }

    async fn stream_openai_responses(
        &self,
        model: String,
        messages: Vec<ChatMessage>,
        options: &RequestOptions,
        projected: Option<&ProjectedRequest>,
        media: Option<media::SentMedia>,
    ) -> Result<ProviderStream, ProviderError> {
        let replay = self.responses_history.clone();
        let mut body = if let Some(history) = &replay {
            self.stateless_body(history, &model, &messages, options, projected)?
        } else {
            let messages = self.public_history(&messages)?;
            Self::openai_responses_body(
                &model,
                &messages,
                options,
                self.responses_storage_disabled,
            )?
        };
        let url = format!("{}/v1/responses", self.base_url);
        let mut adjustments = 0u8;
        let (response, request_id, retry_after) = loop {
            let mut request = self.client.post(&url).json(&body);
            if !self.api_key.is_empty() {
                request = request.bearer_auth(&self.api_key);
            }
            let response = self.send_streaming(request).await?;
            let status = response.status();
            let request_id = responses_request_id(response.headers(), &self.api_key);
            // Never retry earlier than requested. Defer long, ambiguous or
            // unparseable delays to the user rather than holding a turn open.
            let retry_after = RetryAfter::from_headers(response.headers());
            if !status.is_success() || is_html_response(&response) {
                let envelope = if status.is_success() {
                    None
                } else {
                    read_http_error_body(response, HTTP_ERROR_BODY_TIMEOUT)
                        .await
                        .ok()
                        .filter(|body| body.len() < MAX_HTTP_ERROR_BODY_BYTES)
                        .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
                };
                let mut code = envelope.as_ref().and_then(responses_error_code);
                if status == reqwest::StatusCode::BAD_REQUEST {
                    if let Some(error) = &envelope {
                        let allows_hint_fallback = matches!(
                            code,
                            None | Some(
                                "invalid_request_error"
                                    | "subscription_sharing_unsupported_capability"
                            )
                        );
                        if adjustments < 2
                            && retry_after.is_none()
                            && replay.is_some()
                            && allows_hint_fallback
                            && validation::omit_rejected_hint(&mut body, error)
                        {
                            adjustments += 1;
                            continue;
                        }
                        if matches!(code, None | Some("invalid_request_error")) {
                            if let Some(diag) = validation::diagnostic(error) {
                                code = Some(diag);
                            }
                        }
                    }
                }
                return Err(ProviderError::Responses(ResponsesFailure {
                    kind: ResponsesFailureKind::Http(status.as_u16()),
                    code,
                    account_output: envelope.as_ref().is_some_and(|v| {
                        accounts::has_output(v) || accounts::has_output(&v["response"])
                    }),
                    switch_limit: envelope
                        .as_ref()
                        .and_then(|v| accounts::account_limit(v, Some(status.as_u16()))),
                    request_id,
                    retry_after,
                    output_visible: false,
                }));
            }
            break (response, request_id, retry_after);
        };
        let mut body_stream = response.bytes_stream();
        let stream = try_stream! {
            let mut decoder = ResponsesSseDecoder{replay, media, ..Default::default()};
            let mut saw_content = false;
            let mut last_content = Instant::now();
            loop {
                let wait = if saw_content {
                    NEXT_CONTENT_STALL_TIMEOUT
                } else {
                    FIRST_CONTENT_STALL_TIMEOUT
                };
                let remaining = wait.saturating_sub(last_content.elapsed());
                let next = timeout(remaining, body_stream.next()).await
                    .map_err(|_| ProviderError::Stall {
                        phase: if saw_content { "next content" } else { "first content" },
                        seconds: wait.as_secs(),
                    })?;
                let Some(chunk) = next else { break };
                let chunk = chunk.map_err(ProviderError::transport)?;
                let decoded = decoder.feed(&chunk).map_err(ProviderError::Protocol)?;
                let has_activity = decoder.take_activity();
                let has_heartbeat = decoder.take_heartbeat();
                if has_activity {
                    saw_content = true;
                    last_content = Instant::now();
                } else if has_heartbeat {
                    last_content = Instant::now();
                }
                for event in decoded { yield event; }
                if decoder.complete || decoder.failure.is_some() { break; }
            }
            for event in decoder.finish().map_err(ProviderError::Protocol)? { yield event; }
            if let Some(mut failure) = decoder.failure.take() {
                failure.request_id = request_id;
                failure.retry_after = retry_after;
                Err(ProviderError::Responses(failure))?;
            }
            if !decoder.complete {
                Err(ProviderError::Incomplete("Responses stream ended without response.completed".into()))?;
            }
            yield ProviderEvent::Done;
        };
        Ok(Box::pin(stream))
    }

    /// One assistant reply with its tool calls. The thinking blocks of this
    /// turn go back exactly where the service put them.
    fn anthropic_reply(kept: Option<&Kept>, text: &str, calls: &[ChatToolCall]) -> Vec<Value> {
        let mut content: Vec<_> = calls
            .iter()
            .map(|call| {
                serde_json::json!({
                    "type": "tool_use",
                    "id": call.id,
                    "name": call.name,
                    "input": call.arguments,
                })
            })
            .collect();
        if let Some(whole) = kept.and_then(|kept| kept.interleave(text, &content)) {
            return whole;
        }
        if !text.is_empty() {
            content.insert(0, serde_json::json!({"type": "text", "text": text}));
        }
        content
    }

    async fn send_anthropic(
        &self,
        url: &str,
        mut body: Value,
    ) -> Result<reqwest::Response, ProviderError> {
        self.turn_reasoning.clear_pending();
        let mut first = None;
        loop {
            let mut request = self
                .client
                .post(url)
                .header("anthropic-version", "2023-06-01")
                .json(&body);
            if !self.api_key.is_empty() {
                request = request.header("x-api-key", &self.api_key);
            }
            let response = self.send_streaming(request).await?;
            if response.status().is_success() {
                if first.is_some() {
                    // Part of a chain is refused too: end it for the turn.
                    self.turn_reasoning.stop();
                }
                return Ok(response);
            }
            let head = ErrorHead::of(&response);
            let error = read_http_error_body(response, HTTP_ERROR_BODY_TIMEOUT).await;
            let invalid = head.status == 400 && head.retry_after.is_none();
            let blamed = invalid
                && error
                    .as_ref()
                    .is_ok_and(|error| turn_reasoning::blames_thinking(error));
            let error = self
                .turn_reasoning
                .protect(head.into_error(error, &self.api_key), None);
            match first.take() {
                Some(first) if invalid => return Err(first),
                None if blamed && drop_thinking(&mut body) => first = Some(error),
                _ => return Err(error),
            }
        }
    }

    async fn stream_anthropic(
        &self,
        model: String,
        messages: Vec<ChatMessage>,
        options: &RequestOptions,
    ) -> Result<ProviderStream, ProviderError> {
        let url = format!("{}/v1/messages", self.base_url);
        let mut system = Vec::new();
        let mut converted: Vec<Value> = Vec::new();
        let replay = self.turn_reasoning.projected(&model, &messages);
        for message in &messages {
            if message.role == "system" {
                system.push(message.content.clone());
            } else if message.role == "tool" {
                // Python `_ir_to_anthropic` merges every consecutive
                // tool_result into ONE user message: Anthropic rejects two
                // same-role messages in a row, which a parallel tool batch
                // would otherwise produce.
                append_anthropic_user(
                    &mut converted,
                    vec![serde_json::json!({
                        "type": "tool_result",
                        "tool_use_id": message.tool_call_id,
                        "content": message.content,
                    })],
                );
            } else if let Some(tool_calls) = &message.tool_calls {
                let kept = tool_calls.first().and_then(|c| replay.get(&c.id));
                let content = Self::anthropic_reply(
                    kept.map(|(k, _)| k.as_ref()),
                    &message.content,
                    tool_calls,
                );
                if !content.is_empty() {
                    converted.push(serde_json::json!({"role": "assistant", "content": content}));
                }
            } else if message.role == "assistant" {
                // An empty assistant turn carries nothing and strict
                // providers reject an empty text block; skip it (Python
                // `_ir_to_anthropic` does the same).
                if !message.content.is_empty() {
                    converted.push(serde_json::json!({
                        "role": "assistant",
                        "content": [{"type": "text", "text": message.content}],
                    }));
                }
            } else {
                // A plain user message merges into a trailing user message
                // (steering can directly follow a tool-result group).
                append_anthropic_user(&mut converted, anthropic_user_blocks(message));
            }
        }
        let mut body = serde_json::json!({
            "model": model,
            "max_tokens": options.max_output_tokens.unwrap_or(NATIVE_DEFAULT_OUTPUT_TOKENS),
            "stream": true,
            "messages": converted,
        });
        if !options.tools.is_empty() {
            body["tools"] = Value::Array(
                options
                    .tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "name": tool.name,
                            "description": tool.description,
                            "input_schema": tool.input_schema,
                        })
                    })
                    .collect(),
            );
        }
        if !system.is_empty() {
            body["system"] = Value::String(system.join("\n\n"));
        }
        match options.reasoning {
            None => {}
            Some(ReasoningConfig::BudgetTokens(budget)) => {
                body["thinking"] = serde_json::json!({"type": "enabled", "budget_tokens": budget});
            }
            Some(ReasoningConfig::Effort(effort)) => {
                body["thinking"] = adaptive_thinking();
                body["output_config"] = serde_json::json!({"effort": effort.wire_name()});
            }
            Some(ReasoningConfig::ChatLevel(_)) => {
                return Err(chat_level_refusal());
            }
        }

        let summarized = body["thinking"]["display"] == "summarized";
        let response = self.send_anthropic(&url, body).await?;
        if is_html_response(&response) {
            return Err(self
                .turn_reasoning
                .protect(html_api_error(response, &self.api_key).await, None));
        }

        let turn = self.turn_reasoning.clone();
        let mut body_stream = response.bytes_stream();
        let api_key = self.api_key.clone();
        let stream = try_stream! {
            let mut raw_head = Vec::new();
            let mut decoder = AnthropicSseDecoder {
                summarized,
                turn: Some(turn),
                api_key,
                ..Default::default()
            };
            let mut saw_content = false;
            let mut last_content = Instant::now();
            loop {
                let wait = if saw_content {
                    NEXT_CONTENT_STALL_TIMEOUT
                } else {
                    FIRST_CONTENT_STALL_TIMEOUT
                };
                let remaining = wait.saturating_sub(last_content.elapsed());
                let next = timeout(remaining, body_stream.next()).await
                    .map_err(|_| ProviderError::Stall {
                        phase: if saw_content { "next content" } else { "first content" },
                        seconds: wait.as_secs(),
                    })?;
                let Some(chunk) = next else { break };
                let chunk = chunk.map_err(ProviderError::transport)?;
                collect_response_head(&mut raw_head, &chunk);
                let decoded = decoder.feed(&chunk).map_err(ProviderError::Protocol)?;
                let has_activity = decoder.take_activity();
                let has_heartbeat = decoder.take_heartbeat();
                if has_activity {
                    saw_content = true;
                    last_content = Instant::now();
                } else if has_heartbeat {
                    last_content = Instant::now();
                }
                for event in decoded {
                    yield event;
                }
                if decoder.terminal.is_some() { break; }
            }
            for event in decoder.finish().map_err(ProviderError::Protocol)? {
                yield event;
            }
            let terminal = decoder.terminal_event(&String::from_utf8_lossy(&raw_head))?;
            yield terminal;
        };
        Ok(Box::pin(stream))
    }

    /// F6a2 Anthropic projected serializer. The genuine system prompt becomes a
    /// top-level `system` ARRAY (Python `_stream_anthropic` parity,
    /// `client.py:877-880`) with `cache_control` ephemeral; every mapped seat's
    /// LAST CONTRIBUTED content block gains `{"type":"ephemeral"}` and the
    /// system array carries the third breakpoint (<=3 total, below Anthropic's
    /// limit of 4). Consecutive user blocks and tool results merge exactly like
    /// Python `_ir_to_anthropic` (`client.py:_append_user`) — the merged
    /// message keeps the block-precise seat mark on the seat's OWN last block,
    /// so the cached prefix never includes volatile tail text.
    async fn stream_anthropic_projected(
        &self,
        model: String,
        projected: &ProjectedRequest,
        options: &RequestOptions,
        media: Option<media::SentMedia>,
    ) -> Result<ProviderStream, ProviderError> {
        let url = format!("{}/v1/messages", self.base_url);
        let mut converted: Vec<Value> = Vec::new();
        // Seat marks as (converted message index, content block index): the
        // LAST content block the seat's own IR message contributed.
        let mut seat_marks: Vec<(usize, usize)> = Vec::new();
        let seat_at: Vec<bool> = projected
            .messages
            .iter()
            .enumerate()
            .map(|(index, _)| projected.cache_breakpoints.contains(&index))
            .collect();

        let replay = self.turn_reasoning.projected(&model, &projected.messages);
        for (message, seat) in projected.messages.iter().zip(seat_at.iter()) {
            if message.role == "tool" {
                // append_anthropic_user pushes the tool_result block into an
                // existing trailing user message or starts a new one. An empty
                // content string is a valid tool result (empty-file tool_read);
                // append_anthropic_user only skips truly empty *vecs*
                // (provider.rs:2555-2568), not empty-string blocks, so the
                // tool_result always reaches the wire here — matching the
                // oracle (client.py:1140-1142, 1241-1256) and the legacy
                // serializer (provider.rs:1000-1007).
                append_anthropic_user(
                    &mut converted,
                    vec![serde_json::json!({
                        "type": "tool_result",
                        "tool_use_id": message.tool_call_id,
                        "content": message.content,
                    })],
                );
                if *seat {
                    if let Some(coordinate) = last_block_coordinate(&converted) {
                        seat_marks.push(coordinate);
                    }
                }
                continue;
            }
            if let Some(tool_calls) = &message.tool_calls {
                let kept = tool_calls.first().and_then(|c| replay.get(&c.id));
                let content = Self::anthropic_reply(
                    kept.map(|(k, _)| k.as_ref()),
                    &message.content,
                    tool_calls,
                );
                if !content.is_empty() {
                    if *seat {
                        seat_marks.push((converted.len(), content.len() - 1));
                    }
                    converted.push(serde_json::json!({"role": "assistant", "content": content}));
                }
                continue;
            }
            if message.role == "assistant" {
                // Empty assistant turns are skipped (Python does the same); a
                // mapped seat pointing at a dropped message is refused by the
                // mapper BEFORE the serializer (hard error).
                if !message.content.is_empty() {
                    if *seat {
                        seat_marks.push((converted.len(), 0));
                    }
                    converted.push(serde_json::json!({
                        "role": "assistant",
                        "content": [{"type": "text", "text": message.content}],
                    }));
                }
                continue;
            }
            // Plain user message (the mapper remaps harness `system` blocks to
            // Python-IR `user`/`system`; Python `_append_user` merges them at
            // position). Empty blocks are dropped and contribute no seat mark.
            let blocks = anthropic_user_blocks(message);
            if !blocks.is_empty() {
                append_anthropic_user(&mut converted, blocks);
                if *seat {
                    if let Some(coordinate) = last_block_coordinate(&converted) {
                        seat_marks.push(coordinate);
                    }
                }
            }
        }

        let mut body = serde_json::json!({
            "model": model,
            "max_tokens": options.max_output_tokens.unwrap_or(NATIVE_DEFAULT_OUTPUT_TOKENS),
            "stream": true,
            "messages": converted,
        });
        if !projected.system.is_empty() {
            body["system"] = serde_json::json!([{
                "type": "text",
                "text": projected.system,
                "cache_control": {"type": "ephemeral"},
            }]);
        }
        if !options.tools.is_empty() {
            body["tools"] = Value::Array(
                options
                    .tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "name": tool.name,
                            "description": tool.description,
                            "input_schema": tool.input_schema,
                        })
                    })
                    .collect(),
            );
        }
        // Attach `cache_control` to each mapped seat's own LAST contributed
        // block, deduped (a collapsed static/tail seat marks one block). The
        // marks were captured as (message, block) coordinates into `converted`;
        // `body["messages"]` owns a CLONE of that array (the `json!` macro
        // moved `converted`), so apply to the body value, not the local.
        let mut seen_marks: Vec<(usize, usize)> = Vec::new();
        for mark in seat_marks {
            if seen_marks.contains(&mark) {
                continue;
            }
            seen_marks.push(mark);
            let (message_index, block_index) = mark;
            if let Some(block) = body
                .get_mut("messages")
                .and_then(Value::as_array_mut)
                .and_then(|messages| messages.get_mut(message_index))
                .and_then(|message| message.get_mut("content"))
                .and_then(Value::as_array_mut)
                .and_then(|blocks| blocks.get_mut(block_index))
            {
                if !turn_reasoning::is_thinking(block) {
                    block["cache_control"] = serde_json::json!({"type": "ephemeral"});
                }
            }
        }
        match options.reasoning {
            None => {}
            Some(ReasoningConfig::BudgetTokens(budget)) => {
                body["thinking"] = serde_json::json!({"type": "enabled", "budget_tokens": budget});
            }
            Some(ReasoningConfig::Effort(effort)) => {
                body["thinking"] = adaptive_thinking();
                body["output_config"] = serde_json::json!({"effort": effort.wire_name()});
            }
            Some(ReasoningConfig::ChatLevel(_)) => {
                return Err(chat_level_refusal());
            }
        }

        let summarized = body["thinking"]["display"] == "summarized";
        let response = self.send_anthropic(&url, body).await?;
        if is_html_response(&response) {
            return Err(self
                .turn_reasoning
                .protect(html_api_error(response, &self.api_key).await, None));
        }

        let turn = self.turn_reasoning.clone();
        let mut body_stream = response.bytes_stream();
        let api_key = self.api_key.clone();
        let stream = try_stream! {
            let mut raw_head = Vec::new();
            let mut decoder = AnthropicSseDecoder {
                summarized,
                media,
                turn: Some(turn),
                api_key,
                ..Default::default()
            };
            let mut saw_content = false;
            let mut last_content = Instant::now();
            loop {
                let wait = if saw_content {
                    NEXT_CONTENT_STALL_TIMEOUT
                } else {
                    FIRST_CONTENT_STALL_TIMEOUT
                };
                let remaining = wait.saturating_sub(last_content.elapsed());
                let next = timeout(remaining, body_stream.next()).await
                    .map_err(|_| ProviderError::Stall {
                        phase: if saw_content { "next content" } else { "first content" },
                        seconds: wait.as_secs(),
                    })?;
                let Some(chunk) = next else { break };
                let chunk = chunk.map_err(ProviderError::transport)?;
                collect_response_head(&mut raw_head, &chunk);
                let decoded = decoder.feed(&chunk).map_err(ProviderError::Protocol)?;
                let has_activity = decoder.take_activity();
                let has_heartbeat = decoder.take_heartbeat();
                if has_activity {
                    saw_content = true;
                    last_content = Instant::now();
                } else if has_heartbeat {
                    last_content = Instant::now();
                }
                for event in decoded {
                    yield event;
                }
                if decoder.terminal.is_some() { break; }
            }
            for event in decoder.finish().map_err(ProviderError::Protocol)? {
                yield event;
            }
            let terminal = decoder.terminal_event(&String::from_utf8_lossy(&raw_head))?;
            yield terminal;
        };
        Ok(Box::pin(stream))
    }
}

/// Without `display`, current Claude models return empty thinking text.
/// https://platform.claude.com/docs/en/build-with-claude/thinking
fn adaptive_thinking() -> Value {
    serde_json::json!({"type": "adaptive", "display": "summarized"})
}

/// Remove returned thinking blocks. False when there were none.
fn drop_thinking(body: &mut Value) -> bool {
    let mut dropped = false;
    for message in body["messages"].as_array_mut().into_iter().flatten() {
        if let Some(blocks) = message["content"].as_array_mut() {
            let before = blocks.len();
            blocks.retain(|block| !turn_reasoning::is_thinking(block));
            dropped |= blocks.len() != before;
        }
    }
    dropped
}

#[derive(Default)]
struct SseDecoder {
    media: Option<media::SentMedia>,
    frames: sse::Frames,
    assembler: OpenAiAssembler,
    finish_reason: Option<FinishReason>,
    saw_error: bool,
    refusal: Option<ProviderError>,
    had_candidate: bool,
    complete: bool,
    /// Where a completed reply leaves the reasoning of its tool calls.
    turn: Option<TurnReasoning>,
    api_key: String,
    /// D3/P6: true when any non-blank, non-comment line arrived since the last
    /// `take_activity` — the stall-clock evidence Python's `_lines_with_stall`
    /// counts. `data:` framing (keepalive `data:` frames, empty-delta
    /// heartbeats) resets the clock exactly like decoded events; `:` comment
    /// keepalives deliberately do not (P0: pings must never mask a wedged
    /// upstream).
    activity: bool,
}

impl SseDecoder {
    fn new(filter_minimax: bool) -> Self {
        Self {
            assembler: OpenAiAssembler::new(filter_minimax),
            ..Self::default()
        }
    }

    fn take_activity(&mut self) -> bool {
        std::mem::take(&mut self.activity)
    }

    fn take_heartbeat(&mut self) -> bool {
        self.frames.take_heartbeat()
    }
}

#[derive(Clone, Copy)]
enum AnthropicTerminal {
    Complete,
    StreamError,
    ToolReasonMismatch,
}

#[derive(Default)]
struct AnthropicSseDecoder {
    summarized: bool,
    media: Option<media::SentMedia>,
    frames: sse::Frames,
    tools: BTreeMap<usize, ToolAccumulator>,
    pending_tools: Vec<ToolCall>,
    finish_reason: Option<FinishReason>,
    conflicting_stop_reason: bool,
    terminal: Option<AnthropicTerminal>,
    blocks: BlockCollector,
    /// Where a completed reply leaves the reasoning of its tool calls.
    turn: Option<TurnReasoning>,
    api_key: String,
    /// D3/P6: non-comment line arrived since the last `take_activity`.
    activity: bool,
}

impl AnthropicSseDecoder {
    fn take_activity(&mut self) -> bool {
        std::mem::take(&mut self.activity)
    }

    fn take_heartbeat(&mut self) -> bool {
        self.frames.take_heartbeat()
    }

    fn feed(&mut self, mut bytes: &[u8]) -> Result<Vec<ProviderEvent>, String> {
        if self.terminal.is_some() {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        while let Some(data) = self.frames.next(&mut bytes, &mut self.activity)? {
            self.consume_data(&data, &mut output)?;
            if self.terminal.is_some() {
                break;
            }
        }
        Ok(output)
    }

    fn finish(&mut self) -> Result<Vec<ProviderEvent>, String> {
        if self.terminal.is_some() {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        if let Some(data) = self.frames.finish()? {
            self.consume_data(&data, &mut output)?;
        }
        Ok(output)
    }

    // Called after yielding decoded observations. Returning the mismatch from
    // feed/finish would lose text and usage from the same chunk. An Error
    // event would instead send a protocol fault through the server-retry path.
    fn terminal_event(&self, raw_head: &str) -> Result<ProviderEvent, ProviderError> {
        match self.terminal {
            Some(AnthropicTerminal::Complete) => Ok(ProviderEvent::Done),
            Some(AnthropicTerminal::StreamError) => Err(ProviderError::Incomplete(
                "Anthropic stream reported an error".into(),
            )),
            Some(AnthropicTerminal::ToolReasonMismatch) => Err(ProviderError::Protocol(
                "Anthropic stream ended with tool blocks but no coherent tool_use stop reason"
                    .into(),
            )),
            None if looks_like_html(raw_head) => Err(ProviderError::Http {
                retry_after: None,
                status: 200,
                body: turn_reasoning::diagnostic(
                    self.turn.as_ref(),
                    &http_diagnostic(raw_head, &self.api_key),
                ),
            }),
            None => Err(ProviderError::Incomplete(
                "Anthropic stream ended without message_stop".into(),
            )),
        }
    }

    fn consume_data(&mut self, data: &str, output: &mut Vec<ProviderEvent>) -> Result<(), String> {
        // P6/D3: `data: ping` and other non-JSON frames are non-terminal —
        // Python `except json.JSONDecodeError: continue`.
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return Ok(());
        };
        if let Some(media) = &self.media {
            media.observe(&value);
        }
        match value["type"].as_str().unwrap_or_default() {
            "message_start" => {
                if let Some(usage) = value["message"].get("usage") {
                    output.push(ProviderEvent::Usage(Usage {
                        prompt_tokens: usage["input_tokens"].as_u64(),
                        completion_tokens: usage["output_tokens"].as_u64(),
                        total_tokens: None,
                        raw: turn_reasoning::public_metadata(usage),
                    }));
                }
            }
            "content_block_start" => {
                let index = value["index"].as_u64().unwrap_or(0) as usize;
                self.blocks.start(index, &value["content_block"]);
                if value["content_block"]["type"] == "tool_use" {
                    let tool = &value["content_block"];
                    self.tools.insert(
                        index,
                        ToolAccumulator {
                            id: tool["id"].as_str().unwrap_or_default().to_owned(),
                            name: tool["name"].as_str().unwrap_or_default().to_owned(),
                            arguments: String::new(),
                            initial_arguments: tool.get("input").cloned(),
                        },
                    );
                }
            }
            "content_block_delta" => {
                let index = value["index"].as_u64().unwrap_or(0) as usize;
                if self.blocks.redacted(index) {
                    return Ok(());
                }
                self.blocks.delta(index, &value["delta"]);
                match value["delta"]["type"].as_str().unwrap_or_default() {
                    "text_delta" => {
                        // Python `_stream_anthropic` guards on truthiness
                        // (`d.get("text")`): an empty-delta heartbeat is
                        // activity, never a transcript event.
                        if let Some(text) = value["delta"]["text"]
                            .as_str()
                            .filter(|text| !text.is_empty())
                        {
                            output.push(ProviderEvent::Text(text.into()));
                        }
                    }
                    "thinking_delta" => {
                        if let Some(text) = value["delta"]["thinking"].as_str() {
                            output.push(ProviderEvent::Thinking {
                                text: text.into(),
                                signature: None,
                                summary: self.summarized,
                            });
                        }
                    }
                    "input_json_delta" => {
                        if let Some(json) = value["delta"]["partial_json"].as_str() {
                            self.tools
                                .entry(index)
                                .or_default()
                                .arguments
                                .push_str(json);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = value["index"].as_u64().unwrap_or(0) as usize;
                if let Some(tool) = self.tools.remove(&index) {
                    let (arguments, args_repaired, error) = if tool.arguments.is_empty() {
                        match tool.initial_arguments {
                            Some(value) if value.is_object() => (value, false, None),
                            Some(_) => (
                                Value::Object(Map::new()),
                                false,
                                Some("tool arguments are not an object".into()),
                            ),
                            None => normalize_tool_arguments("{}"),
                        }
                    } else {
                        normalize_tool_arguments(&tool.arguments)
                    };
                    self.pending_tools.push(ToolCall {
                        id: tool.id,
                        name: tool.name,
                        arguments,
                        provider_index: index,
                        args_repaired,
                        error,
                        provider_id: None,
                    });
                }
            }
            "message_delta" => {
                if let Some(usage) = value["usage"].as_object() {
                    output.push(ProviderEvent::Usage(Usage {
                        prompt_tokens: usage.get("input_tokens").and_then(Value::as_u64),
                        completion_tokens: usage.get("output_tokens").and_then(Value::as_u64),
                        total_tokens: None,
                        raw: turn_reasoning::public_metadata(&value["usage"]),
                    }));
                }
                if let Some(reason) = value["delta"]["stop_reason"].as_str() {
                    let finish = match reason {
                        "max_tokens" => FinishReason::Length,
                        "tool_use" => FinishReason::ToolCalls,
                        "end_turn" => FinishReason::Stop,
                        other => FinishReason::Other(other.into()),
                    };
                    self.conflicting_stop_reason |= self
                        .finish_reason
                        .as_ref()
                        .is_some_and(|previous| previous != &finish);
                    self.finish_reason = Some(finish.clone());
                    output.push(ProviderEvent::FinishMetadata(
                        turn_reasoning::public_metadata(&value["delta"]),
                    ));
                    output.push(ProviderEvent::Finish(finish));
                }
            }
            "message_stop" => {
                // A tool block that never closed is a truncated response: the
                // provider must not be reported as a successful completion, and
                // no partial batch may execute. Surface it like the other
                // provider-error terminals (Error event, then no tools/Done).
                if !self.tools.is_empty() {
                    self.terminal = Some(AnthropicTerminal::StreamError);
                    self.tools.clear();
                    self.pending_tools.clear();
                    output.push(ProviderEvent::Error(
                        "Anthropic stream ended with an open tool block".into(),
                    ));
                    return Ok(());
                }
                let tools = std::mem::take(&mut self.pending_tools);
                if !tools.is_empty() {
                    match self.finish_reason.as_ref() {
                        Some(FinishReason::ToolCalls) if !self.conflicting_stop_reason => {
                            if let Some(turn) = &self.turn {
                                if tools
                                    .windows(2)
                                    .all(|pair| pair[0].provider_index < pair[1].provider_index)
                                {
                                    turn.record(self.blocks.finish(), &tools);
                                }
                            }
                            output.extend(tools.into_iter().map(ProviderEvent::ToolCall));
                        }
                        // The wire can close after truncation. Preserve Length
                        // for the engine, but never publish its pending calls.
                        Some(FinishReason::Length) if !self.conflicting_stop_reason => {}
                        _ => {
                            self.terminal = Some(AnthropicTerminal::ToolReasonMismatch);
                            return Ok(());
                        }
                    }
                }
                self.terminal = Some(AnthropicTerminal::Complete);
            }
            "error" => {
                self.terminal = Some(AnthropicTerminal::StreamError);
                self.tools.clear();
                self.pending_tools.clear();
                let message = value["error"]["message"]
                    .as_str()
                    .unwrap_or("Anthropic provider error");
                output.push(ProviderEvent::Error(turn_reasoning::diagnostic(
                    self.turn.as_ref(),
                    &mask_credential(message, &self.api_key),
                )));
            }
            _ => {}
        }
        Ok(())
    }
}

impl SseDecoder {
    fn feed(&mut self, mut bytes: &[u8]) -> Result<Vec<ProviderEvent>, String> {
        if self.complete {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        while let Some(data) = self.frames.next(&mut bytes, &mut self.activity)? {
            self.consume_data(&data, &mut output)?;
            if self.complete {
                break;
            }
        }
        Ok(output)
    }

    fn finish(&mut self) -> Result<Vec<ProviderEvent>, String> {
        if self.complete {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        if let Some(data) = self.frames.finish()? {
            self.consume_data(&data, &mut output)?;
        }
        Ok(output)
    }

    fn consume_data(&mut self, data: &str, output: &mut Vec<ProviderEvent>) -> Result<(), String> {
        if data == "[DONE]" {
            if self.saw_error {
                return Ok(());
            }
            // h168 tail: release any clean leak-filter remainder first, then
            // finalize pending calls exactly as Python orders it.
            let tail = self.assembler.flush_leak();
            if !tail.is_empty() {
                output.push(ProviderEvent::Text(tail));
            }
            // A finish reason describes the candidate response, but `[DONE]`
            // is the Chat Completions completion boundary. Keep tool candidates
            // private until that boundary so an EOF or provider error cannot
            // turn a partial response into an executable call.
            let finalized = self.assembler.finish_tools();
            let had_tools = !finalized.is_empty();
            if let Some(turn) = &self.turn {
                let calls = finalized.iter().filter_map(|event| match event {
                    ProviderEvent::ToolCall(call) => Some(call),
                    _ => None,
                });
                let indices: Vec<_> = calls.clone().map(|call| call.provider_index).collect();
                if !indices.is_empty() {
                    turn.record(self.assembler.reasoning.finish(&indices), calls);
                }
            }
            output.extend(finalized);
            if self.finish_reason.is_none() {
                // Python accepts `[DONE]` as the completion boundary: pending
                // calls execute (oracle behavior for tool-call streams whose
                // finish reason never arrived); a text answer completes.
                output.push(ProviderEvent::Finish(if had_tools {
                    FinishReason::ToolCalls
                } else {
                    FinishReason::Stop
                }));
            }
            // A length stop already explains why there may be no usable answer.
            // Do not turn a known truncation into a retryable leaked-only fault.
            // Keep the h168 guard for otherwise empty completions.
            if !matches!(self.finish_reason, Some(FinishReason::Length))
                && !self.assembler.had_clean_text()
                && !had_tools
            {
                output.push(ProviderEvent::Error(
                    "stage=provider leaked-only generation: the model emitted control tokens and nothing usable".into(),
                ));
            }
            self.complete = true;
            return Ok(());
        }
        // P6: non-JSON `data:` lines are framing noise, never terminal
        // (Python `except json.JSONDecodeError: continue`).
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            self.had_candidate = true;
            return Ok(());
        };
        // A provider error frame is terminal for the candidate: later frames
        // (a misbehaving gateway can keep streaming) must not surface text or
        // tool candidates after the failure, and no `[DONE]` completion is
        // fabricated. The stream ends with the typed terminal error instead.
        if self.saw_error {
            return Ok(());
        }
        if let Some(media) = &self.media {
            media.observe(&value);
        }
        if let Some(error) = value.get("error") {
            self.saw_error = true;
            self.refusal = usage_refusal(&value, None, self.had_candidate);
            self.assembler.discard_tools();
            if self.refusal.is_some() {
                return Ok(());
            }
            let message = error["message"]
                .as_str()
                .unwrap_or("OpenAI stream reported an error");
            output.push(ProviderEvent::Error(turn_reasoning::diagnostic(
                self.turn.as_ref(),
                &mask_credential(message, &self.api_key),
            )));
            return Ok(());
        }
        // Even a provisional tool fragment or filtered control token makes
        // the stream unsuitable for replay under another account.
        self.had_candidate = true;
        let events = self.assembler.consume(&value);
        for event in &events {
            if let ProviderEvent::Finish(reason) = event {
                self.finish_reason = Some(reason.clone());
            }
        }
        output.extend(events);
        Ok(())
    }
}

#[derive(Default)]
struct OpenAiAssembler {
    tools: BTreeMap<usize, ToolAccumulator>,
    /// h168 control-token leak filter: reasoning models occasionally leak
    /// `<|open|>think<|sep|>…<|close|>think<|sep|>` into `delta.content`.
    leak: LeakFilter,
    /// P3 leaked-token splitter for MiniMax/MiMo: strips raw native
    /// `]<]minimax>[…]` delimiter tokens when a hub route ignores
    /// `reasoning_split` and leaks them into text.
    minimax: Option<MiniMaxFilter>,
    /// Whether any clean text was released this stream (the leaked-only
    /// verdict is `no clean text AND no tool calls`).
    had_text: bool,
    reasoning: ReasoningCollector,
}

impl OpenAiAssembler {
    fn new(filter_minimax: bool) -> Self {
        Self {
            minimax: filter_minimax.then(MiniMaxFilter::default),
            ..Self::default()
        }
    }

    fn had_clean_text(&self) -> bool {
        self.had_text
    }

    /// End-of-stream: release the leak filter's clean tail (never garbage).
    /// Returns the tail text, marking `had_text` when it is non-empty.
    fn flush_leak(&mut self) -> String {
        let tail = self.leak.flush();
        if !tail.is_empty() {
            self.had_text = true;
        }
        tail
    }

    fn consume(&mut self, value: &Value) -> Vec<ProviderEvent> {
        let mut events = Vec::new();
        let choice = value["choices"]
            .as_array()
            .and_then(|choices| {
                choices
                    .iter()
                    .find(|choice| choice.get("index").and_then(Value::as_u64).unwrap_or(0) == 0)
            })
            .unwrap_or(&Value::Null);
        let delta = &choice["delta"];
        let mut content = delta["content"].as_str().unwrap_or_default().to_owned();
        // Some services put their reasoning and their answer in one list.
        for chunk in delta["content"].as_array().into_iter().flatten() {
            if chunk["type"] == "thinking" {
                let text = self.reasoning.chunk(chunk);
                if !text.is_empty() {
                    events.push(ProviderEvent::Thinking {
                        text,
                        signature: None,
                        summary: false,
                    });
                }
            } else if chunk["type"] == "text" {
                content.push_str(chunk["text"].as_str().unwrap_or_default());
            }
        }
        if !content.is_empty() {
            let text = content.as_str();
            let text = if let Some(minimax) = &mut self.minimax {
                minimax.feed(text)
            } else {
                // h168: the stateful leak filter releases only clean text —
                // leaked generation garbage never reaches the transcript.
                self.leak.feed(text)
            };
            if !text.is_empty() {
                self.had_text = true;
                events.push(ProviderEvent::Text(text));
            }
        }
        if let Some(details) = delta["reasoning_details"].as_array() {
            self.reasoning.details(details);
        }
        if let Some(blocks) = delta["thinking_blocks"].as_array() {
            self.reasoning.blocks(blocks);
        }
        let mut shown = false;
        for key in ["reasoning_content", "reasoning"] {
            if let Some(text) = delta[key].as_str().filter(|text| !text.is_empty()) {
                self.reasoning.text(key, text);
                shown = true;
                events.push(ProviderEvent::Thinking {
                    text: text.to_owned(),
                    signature: delta
                        .get("reasoning_signature")
                        .or_else(|| delta.get("signature"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    summary: false,
                });
                break;
            }
        }
        if !shown {
            for entry in delta["reasoning_details"].as_array().into_iter().flatten() {
                let (text, summary) = match entry["type"].as_str() {
                    Some("reasoning.text") => (entry["text"].as_str().unwrap_or_default(), false),
                    Some("reasoning.summary" | "summary") => {
                        (entry["summary"].as_str().unwrap_or_default(), true)
                    }
                    _ => continue,
                };
                if !text.is_empty() {
                    events.push(ProviderEvent::Thinking {
                        text: text.to_owned(),
                        signature: None,
                        summary,
                    });
                }
            }
        }
        for (index, call) in delta["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let provider_index = call["index"].as_u64().unwrap_or(index as u64) as usize;
            self.reasoning.extra(provider_index, &call["extra_content"]);
            let accumulator = self.tools.entry(provider_index).or_default();
            // P8: a gateway repeating the full id/name per delta must not
            // concatenate it ("call_1call_1"); assign-if-nonempty, exactly
            // like Python's `slot["id"] = tc["id"]`.
            if let Some(id) = call["id"].as_str().filter(|id| !id.is_empty()) {
                accumulator.id = id.to_owned();
            }
            if let Some(name) = call["function"]["name"]
                .as_str()
                .filter(|name| !name.is_empty())
            {
                accumulator.name = name.to_owned();
            }
            if let Some(arguments) = call["function"]["arguments"].as_str() {
                accumulator.arguments.push_str(arguments);
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            events.push(ProviderEvent::FinishMetadata(
                turn_reasoning::public_metadata(choice),
            ));
            events.push(ProviderEvent::Finish(match reason {
                "stop" => FinishReason::Stop,
                "length" => FinishReason::Length,
                "tool_calls" | "function_call" => FinishReason::ToolCalls,
                other => FinishReason::Other(other.to_owned()),
            }));
        }
        if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
            events.push(ProviderEvent::Usage(Usage {
                prompt_tokens: usage["prompt_tokens"].as_u64(),
                completion_tokens: usage["completion_tokens"].as_u64(),
                total_tokens: usage["total_tokens"].as_u64(),
                raw: turn_reasoning::public_metadata(usage),
            }));
        }
        events
    }

    fn discard_tools(&mut self) {
        self.tools.clear();
    }

    fn finish_tools(&mut self) -> Vec<ProviderEvent> {
        if let Some(minimax) = &mut self.minimax {
            let tail = minimax.flush();
            if !tail.is_empty() {
                self.had_text = true;
                let mut events = Vec::new();
                events.push(ProviderEvent::Text(tail));
                events.extend(finish_tools_events(&mut self.tools));
                return events;
            }
        }
        finish_tools_events(&mut self.tools)
    }
}

fn finish_tools_events(tools: &mut BTreeMap<usize, ToolAccumulator>) -> Vec<ProviderEvent> {
    std::mem::take(tools)
        .into_iter()
        .map(|(provider_index, accumulator)| {
            // A zero-argument tool may stream empty arguments (or omit the
            // deltas). Map empty to "{}" exactly as the Anthropic path and the
            // Python oracle (`raw = slot["args"] or "{}"`) do, so a legitimate
            // zero-arg call is executed, not refused at the provider layer.
            let raw_args = if accumulator.arguments.is_empty() {
                "{}"
            } else {
                &accumulator.arguments
            };
            let (arguments, args_repaired, error) = normalize_tool_arguments(raw_args);
            ProviderEvent::ToolCall(ToolCall {
                id: accumulator.id,
                name: accumulator.name,
                arguments,
                provider_index,
                args_repaired,
                error,
                provider_id: None,
            })
        })
        .collect()
}

#[derive(Default)]
struct GeminiSseDecoder {
    media: Option<media::SentMedia>,
    frames: sse::Frames,
    /// Function calls seen so far. Gemini may spread `functionCall` parts over
    /// several chunks, and a truncated stream must never hand an executable
    /// call to the engine: calls stay private until the chunk that carries the
    /// route's successful terminal (`finishReason`), exactly like the other
    /// families' completion boundary.
    pending_tools: Vec<ToolCall>,
    /// Every part of the reply as received, for the next steps of the turn.
    parts: Vec<Value>,
    turn: Option<TurnReasoning>,
    api_key: String,
    /// Yield text and usage from the final chunk before reporting its verdict.
    terminal: Option<Result<(), ProviderError>>,
    /// D3/P6: non-comment line arrived since the last `take_activity`.
    activity: bool,
}

impl GeminiSseDecoder {
    fn take_activity(&mut self) -> bool {
        std::mem::take(&mut self.activity)
    }

    fn take_heartbeat(&mut self) -> bool {
        self.frames.take_heartbeat()
    }
}

#[derive(Default)]
struct ResponsesSseDecoder {
    media: Option<media::SentMedia>,
    replay: Option<ResponseHistory>,
    frames: sse::Frames,
    complete: bool,
    failure: Option<ResponsesFailure>,
    output_visible: bool,
    // Includes provisional tools and private output not emitted to observers.
    account_output: bool,
    // Reasoning summaries also set output_visible. Track only public answer
    // deltas here, without buffering a second copy of the streamed answer.
    text_bytes: usize,
    text_digest: sha2::Sha256,
    tools: BTreeMap<String, ResponsesTool>,
    summary_part: Option<(u64, u64)>,
    summary_seen: bool,
    /// D3/P6: non-comment line arrived since the last `take_activity`.
    activity: bool,
}

struct ResponsesTool {
    output_index: usize,
    call: ToolAccumulator,
    arguments_done: bool,
}

impl ResponsesSseDecoder {
    fn take_activity(&mut self) -> bool {
        std::mem::take(&mut self.activity)
    }

    fn take_heartbeat(&mut self) -> bool {
        self.frames.take_heartbeat()
    }

    fn feed(&mut self, mut bytes: &[u8]) -> Result<Vec<ProviderEvent>, String> {
        let mut output = Vec::new();
        while let Some(data) = self.frames.next(&mut bytes, &mut self.activity)? {
            self.consume_data(&data, &mut output)?;
            if self.complete || self.failure.is_some() {
                break;
            }
        }
        Ok(output)
    }

    fn finish(&mut self) -> Result<Vec<ProviderEvent>, String> {
        if self.complete || self.failure.is_some() {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        if let Some(data) = self.frames.finish()? {
            self.consume_data(&data, &mut output)?;
        }
        Ok(output)
    }

    fn tool_for_event(&mut self, value: &Value) -> Result<&mut ResponsesTool, String> {
        let item_id = value["item_id"]
            .as_str()
            .ok_or("Responses function arguments event has no item ID")?;
        self.tools
            .get_mut(item_id)
            .ok_or_else(|| "Responses function arguments event names an unknown item".into())
    }

    /// A buffered stream can supply the answer only in the completed output.
    /// Read public assistant output_text parts in wire order, never arbitrary
    /// text from reasoning, tool items, annotations or private channels.
    fn completed_text_suffix(&self, items: &Value) -> Option<String> {
        use sha2::Digest as _;

        let public = |node: &Value| {
            node["channel"].is_null()
                && node["recipient"].is_null()
                && node.get("status").is_none_or(|s| s == "completed")
                && (node["phase"].is_null()
                    || matches!(node["phase"].as_str(), Some("commentary" | "final_answer")))
        };
        let mut text = String::new();
        for item in items.as_array()? {
            if item["type"] != "message" || item["role"] != "assistant" || !public(item) {
                continue;
            }
            for part in item["content"].as_array().into_iter().flatten() {
                if part["type"] == "output_text" && public(part) {
                    if let Some(value) = part["text"].as_str() {
                        text.push_str(value);
                    }
                }
            }
        }
        // A divergent final snapshot cannot safely replace already visible
        // deltas. Only an exact prefix can be extended, on a UTF-8 boundary.
        if text.len() <= self.text_bytes {
            return None;
        }
        if self.text_bytes > 0 {
            let prefix = text.get(..self.text_bytes)?;
            if sha2::Sha256::digest(prefix.as_bytes()) != self.text_digest.clone().finalize() {
                return None;
            }
            text.drain(..self.text_bytes);
        }
        Some(text)
    }

    fn consume_data(&mut self, data: &str, output: &mut Vec<ProviderEvent>) -> Result<(), String> {
        if self.complete || self.failure.is_some() {
            return Ok(());
        }
        // P6: non-JSON `data:` lines are framing noise, never terminal.
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            self.account_output = true;
            return Ok(());
        };
        if let Some(media) = &self.media {
            media.observe(&value);
        }
        let frame = value["type"].as_str().unwrap_or_default();
        self.account_output |= !matches!(
            frame,
            "response.created"
                | "response.in_progress"
                | "response.queued"
                | "response.failed"
                | "error"
        ) || accounts::has_output(&value)
            || accounts::has_output(&value["response"]);
        match value["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" => {
                if let Some(delta) = value["delta"].as_str() {
                    use sha2::Digest as _;
                    self.output_visible |= !delta.is_empty();
                    self.text_bytes = self.text_bytes.saturating_add(delta.len());
                    self.text_digest.update(delta.as_bytes());
                    output.push(ProviderEvent::Text(delta.into()));
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_summary_text.done" => {
                let part = (
                    value["output_index"].as_u64().unwrap_or_default(),
                    value["summary_index"].as_u64().unwrap_or_default(),
                );
                let new_part = self.summary_part != Some(part);
                if new_part {
                    self.summary_seen = false;
                }
                // A final summary can be the only public text available on a
                // buffered route. Do not duplicate an already streamed part.
                let done = value["type"] == "response.reasoning_summary_text.done";
                let text = if done {
                    value["text"].as_str().filter(|_| !self.summary_seen)
                } else {
                    value["delta"].as_str()
                };
                if let Some(delta) = text.filter(|s| !s.is_empty()) {
                    self.output_visible = true;
                    let separator = if new_part && self.summary_part.is_some() {
                        "\n\n"
                    } else {
                        ""
                    };
                    self.summary_part = Some(part);
                    self.summary_seen = true;
                    output.push(ProviderEvent::Thinking {
                        text: format!("{separator}{delta}"),
                        signature: None,
                        summary: true,
                    });
                }
            }
            "response.reasoning_summary_part.added" | "response.reasoning.encrypted_content" => {
                output.push(ProviderEvent::Artifact(value.clone()));
            }
            "response.output_item.done" => {
                let item = value["item"].clone();
                if item["type"] != "function_call" {
                    output.push(ProviderEvent::Artifact(item));
                }
            }
            "response.function_call_arguments.delta" => {
                let tool = self.tool_for_event(&value)?;
                if tool.arguments_done {
                    return Err("Responses arguments delta follows item completion".into());
                }
                if let Some(delta) = value["delta"].as_str() {
                    tool.call.arguments.push_str(delta);
                }
            }
            "response.output_item.added" => {
                let item = &value["item"];
                if item["type"] == "function_call" {
                    let item_id = item["id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .ok_or("Responses function item has no ID")?;
                    let id = item["call_id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .ok_or("Responses function item has no call ID")?;
                    let name = item["name"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .ok_or("Responses function item has no name")?;
                    let output_index = value["output_index"]
                        .as_u64()
                        .and_then(|index| usize::try_from(index).ok())
                        .ok_or("Responses function item has no valid output index")?;
                    if self.tools.contains_key(item_id)
                        || self
                            .tools
                            .values()
                            .any(|tool| tool.call.id == id || tool.output_index == output_index)
                    {
                        return Err("Responses function item reuses an identity".into());
                    }
                    self.tools.insert(
                        item_id.into(),
                        ResponsesTool {
                            output_index,
                            call: ToolAccumulator {
                                id: id.into(),
                                name: name.into(),
                                ..ToolAccumulator::default()
                            },
                            arguments_done: false,
                        },
                    );
                }
            }
            "response.function_call_arguments.done" => {
                let tool = self.tool_for_event(&value)?;
                if let Some(arguments) = value["arguments"].as_str() {
                    // The final item carries the authoritative argument string;
                    // a transport may omit some preceding deltas.
                    tool.call.arguments = arguments.into();
                }
                tool.arguments_done = true;
            }
            "response.completed" if value["response"]["status"] == "completed" => {
                if self.tools.values().any(|tool| !tool.arguments_done) {
                    return Err("Responses completed with unfinished function arguments".into());
                }
                let had_tools = !self.tools.is_empty();
                if let Some(history) = &self.replay {
                    let items = &value["response"]["output"];
                    if had_tools
                        || items
                            .as_array()
                            .is_some_and(|v| v.iter().any(|i| i["type"] == "function_call"))
                    {
                        history.record(items, &self.tools)?;
                    }
                }
                if let Some(text) = self.completed_text_suffix(&value["response"]["output"]) {
                    self.output_visible = true;
                    output.push(ProviderEvent::Text(text));
                }
                let mut tools = std::mem::take(&mut self.tools)
                    .into_values()
                    .collect::<Vec<_>>();
                tools.sort_by_key(|tool| tool.output_index);
                for tool in tools {
                    // Zero-argument function calls may carry empty arguments; map
                    // to "{}" like the Anthropic path and the oracle so they execute.
                    let raw_args = if tool.call.arguments.is_empty() {
                        "{}"
                    } else {
                        &tool.call.arguments
                    };
                    let (arguments, args_repaired, error) = normalize_tool_arguments(raw_args);
                    output.push(ProviderEvent::ToolCall(ToolCall {
                        id: tool.call.id,
                        name: tool.call.name,
                        arguments,
                        provider_index: tool.output_index,
                        args_repaired,
                        error,
                        provider_id: None,
                    }));
                }
                if let Some(usage) = value["response"]["usage"].as_object() {
                    output.push(ProviderEvent::Usage(Usage {
                        prompt_tokens: usage.get("input_tokens").and_then(Value::as_u64),
                        completion_tokens: usage.get("output_tokens").and_then(Value::as_u64),
                        total_tokens: usage.get("total_tokens").and_then(Value::as_u64),
                        raw: Value::Object(usage.clone()),
                    }));
                }
                // Finish metadata is journaled. Never clone the terminal
                // output (including opaque reasoning) into a durable row.
                // Usage has its own event. Only the live decoder retains
                // the ordered items needed by the next tool iteration.
                output.push(ProviderEvent::FinishMetadata(serde_json::json!({
                    "status": value["response"]["status"]
                })));
                output.push(ProviderEvent::Finish(if had_tools {
                    FinishReason::ToolCalls
                } else {
                    FinishReason::Stop
                }));
                self.complete = true;
            }
            kind @ ("response.incomplete" | "response.failed" | "response.completed" | "error") => {
                let switch_limit = if self.account_output || !self.tools.is_empty() {
                    None
                } else {
                    match kind {
                        "response.failed" => accounts::account_limit(&value["response"], None),
                        "error" => accounts::account_limit(&value, None),
                        _ => None,
                    }
                };
                self.tools.clear();
                let (kind, code) = match kind {
                    "response.incomplete" => (
                        ResponsesFailureKind::Incomplete,
                        match value["response"]["incomplete_details"]["reason"].as_str() {
                            Some("max_output_tokens") => Some("max_output_tokens"),
                            Some("content_filter") => Some("content_filter"),
                            _ => None,
                        },
                    ),
                    "response.failed" => (
                        ResponsesFailureKind::Failed,
                        responses_error_code(&value["response"]),
                    ),
                    "error" => (
                        ResponsesFailureKind::ErrorEvent,
                        responses_error_code(&value),
                    ),
                    _ => (ResponsesFailureKind::InvalidCompletion, None),
                };
                self.failure = Some(ResponsesFailure {
                    kind,
                    code,
                    switch_limit,
                    request_id: None,
                    retry_after: None,
                    output_visible: self.output_visible,
                    account_output: self.account_output,
                });
            }
            _ => {}
        }
        Ok(())
    }
}

impl GeminiSseDecoder {
    fn feed(&mut self, mut bytes: &[u8]) -> Result<Vec<ProviderEvent>, String> {
        let mut output = Vec::new();
        while self.terminal.is_none() {
            match self.frames.next(&mut bytes, &mut self.activity) {
                Ok(Some(data)) => self.consume_data(&data, &mut output),
                Ok(None) => break,
                // Earlier frames in this read still count as text and usage.
                Err(error) => self.fail(ProviderError::Protocol(error)),
            }
        }
        Ok(output)
    }

    fn finish(&mut self) -> Result<Vec<ProviderEvent>, String> {
        let mut output = Vec::new();
        if self.terminal.is_none() {
            if let Some(data) = self.frames.finish()? {
                self.consume_data(&data, &mut output);
            }
        }
        Ok(output)
    }

    fn fail(&mut self, error: ProviderError) {
        self.pending_tools.clear();
        self.parts.clear();
        self.terminal = Some(Err(error));
    }

    fn consume_data(&mut self, data: &str, output: &mut Vec<ProviderEvent>) {
        // Keep-alive text is noise. A broken JSON container can hide an
        // error or another call, so a later STOP cannot commit this batch.
        let Ok(mut value) = serde_json::from_str::<Value>(data) else {
            if data.trim_start().starts_with(['{', '[']) {
                self.fail(ProviderError::Protocol(
                    "Invalid Gemini response object".into(),
                ));
            }
            return;
        };
        gemini::drop_nulls(&mut value);
        if let Some(media) = &self.media {
            media.observe(&value);
        }
        // The engine consumes an Error event as a transient failure before
        // reading any following verdict. A refusal needs a single typed error.
        if let Some(refusal) = gemini::stream_refusal(&value) {
            self.fail(ProviderError::Protocol(refusal));
            return;
        }
        // API taxonomy: a native Gemini error body is a provider error, never a
        // silent truncation. Surface its message (scrubbed, bounded) and stop:
        // no pending call may become executable after a terminal error.
        if let Some(error) = value.get("error") {
            let message = error["message"]
                .as_str()
                .unwrap_or("Gemini stream reported an error");
            // These parts have not reached STOP, so the turn cache cannot
            // yet recognize an error that quotes one of their signatures.
            let message = if self.parts.iter().any(|part| {
                part["thoughtSignature"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && message.contains(s))
            }) {
                "Gemini rejected the signed response.".to_owned()
            } else {
                gemini::stream_error(self.turn.as_ref(), &mask_credential(message, &self.api_key))
            };
            output.push(ProviderEvent::Error(message));
            self.fail(ProviderError::Incomplete(
                "Gemini stream reported an error".into(),
            ));
            return;
        }
        let candidate = &value["candidates"][0];
        // Usage-only frames and a bare STOP are valid. A malformed part
        // must never look like an empty continuation of the previous batch.
        let parts = candidate["content"].get("parts");
        if !value.is_object()
            || value.get("candidates").is_some_and(|v| !v.is_array())
            || value["candidates"].get(0).is_some_and(|v| !v.is_object())
            || candidate.get("content").is_some_and(|v| !v.is_object())
            || candidate
                .get("finishReason")
                .is_some_and(|v| !v.is_string())
            || parts.is_some_and(|v| {
                v.as_array()
                    .is_none_or(|a| !a.iter().all(gemini::valid_part))
            })
        {
            self.fail(ProviderError::Protocol(
                "Invalid Gemini response structure".into(),
            ));
            return;
        }
        for part in parts.and_then(Value::as_array).into_iter().flatten() {
            if self.turn.is_some() {
                self.parts.push(part.clone());
            }
            if let Some(text) = part["text"].as_str() {
                if part["thought"].as_bool().unwrap_or(false) {
                    output.push(ProviderEvent::Thinking {
                        text: text.to_owned(),
                        signature: part["thoughtSignature"].as_str().map(str::to_owned),
                        // Native Gemini uses thought-marked parts for summaries.
                        summary: true,
                    });
                } else if !text.is_empty() {
                    // A signature can arrive alone on an empty text.
                    output.push(ProviderEvent::Text(text.to_owned()));
                }
            }
            if let Some(call) = part.get("functionCall") {
                let Some(name) = call["name"].as_str().filter(|name| !name.trim().is_empty())
                else {
                    self.fail(ProviderError::Protocol(
                        "Gemini returned an unnamed tool call".into(),
                    ));
                    return;
                };
                let provider_index = self.pending_tools.len();
                // Google's ID is optional and the engine needs one. This one
                // stays in Kepik: the next request returns the kept part.
                let id = call["id"]
                    .as_str()
                    .filter(|id| !id.trim().is_empty())
                    .map_or_else(
                        || format!("local-{}", uuid::Uuid::new_v4().simple()),
                        str::to_owned,
                    );
                let (arguments, args_repaired, error) =
                    normalize_tool_arguments_value(call.get("args"));
                self.pending_tools.push(ToolCall {
                    id,
                    name: name.to_owned(),
                    arguments,
                    provider_index,
                    args_repaired,
                    error,
                    provider_id: None,
                });
            }
        }
        if let Some(usage) = value.get("usageMetadata") {
            output.push(ProviderEvent::Usage(Usage {
                prompt_tokens: usage["promptTokenCount"].as_u64(),
                // Google reports thinking apart from the visible answer. Both
                // are billed as output, as other services count them.
                completion_tokens: ["candidatesTokenCount", "thoughtsTokenCount"]
                    .iter()
                    .filter_map(|key| usage[*key].as_u64())
                    .reduce(u64::saturating_add),
                total_tokens: usage["totalTokenCount"].as_u64(),
                raw: turn_reasoning::public_metadata(usage),
            }));
        }
        if let Some(reason) = candidate["finishReason"].as_str() {
            // The engine accepts Other with partial text. Only documented
            // content filters qualify for that policy on this route.
            let finish = match reason {
                "" | "FINISH_REASON_UNSPECIFIED" => return,
                "STOP" if !self.pending_tools.is_empty() => FinishReason::ToolCalls,
                "STOP" => FinishReason::Stop,
                "MAX_TOKENS" | "CONTINUATION" => FinishReason::Length,
                "SAFETY"
                | "RECITATION"
                | "LANGUAGE"
                | "BLOCKLIST"
                | "PROHIBITED_CONTENT"
                | "SPII"
                | "IMAGE_SAFETY"
                | "IMAGE_PROHIBITED_CONTENT"
                | "IMAGE_RECITATION"
                | "ESCALATION" => FinishReason::Other(reason.to_owned()),
                _ => {
                    self.fail(ProviderError::Protocol(gemini::finish_error(reason).into()));
                    return;
                }
            };
            self.terminal = Some(Ok(()));
            // The finish chunk is the successful completion boundary. Gemini
            // reports STOP even when the candidate carries function calls, so
            // calls are committed only on STOP; MAX_TOKENS/safety/etc. discard
            // pending calls and preserve the abnormal finish instead.
            let tools = std::mem::take(&mut self.pending_tools);
            if finish == FinishReason::ToolCalls {
                if let Some(turn) = &self.turn {
                    turn.record(Kept::Gemini(std::mem::take(&mut self.parts)), &tools);
                }
                output.extend(tools.into_iter().map(ProviderEvent::ToolCall));
            }
            // Keep the raw candidate and its Parts out of portable finish metadata.
            output.push(ProviderEvent::FinishMetadata(
                serde_json::json!({"finishReason": reason}),
            ));
            output.push(ProviderEvent::Finish(finish));
        }
    }
}

#[derive(Default)]
struct ToolAccumulator {
    id: String,
    name: String,
    arguments: String,
    initial_arguments: Option<Value>,
}

/// Append Anthropic user content, merging into a trailing user message.
/// `/v1/messages` rejects two same-role messages in a row, which a parallel
/// tool batch (one tool-result message per call) or user steering directly
/// after a tool group would otherwise produce. Python `_ir_to_anthropic`
/// merges exactly the same way.
fn append_anthropic_user(converted: &mut Vec<Value>, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = converted.last_mut() {
        if last["role"] == "user" {
            if let Some(array) = last["content"].as_array_mut() {
                array.extend(blocks);
                return;
            }
        }
    }
    converted.push(serde_json::json!({"role": "user", "content": blocks}));
}

fn anthropic_user_blocks(message: &ChatMessage) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !message.content.is_empty() {
        blocks.push(serde_json::json!({"type": "text", "text": message.content}));
    }
    if message.role == "user" {
        if let Some(media) = &message.media {
            blocks.extend(media.iter().map(MediaPart::anthropic_part));
        }
    }
    blocks
}

/// The (message index, content block index) of the LAST content block in
/// `converted`, or `None` when nothing has been emitted yet. Used by the
/// projected Anthropic serializer to translate a cache seat into a
/// block-precise `cache_control` coordinate by message identity.
fn last_block_coordinate(converted: &[Value]) -> Option<(usize, usize)> {
    let message = converted.last()?;
    let blocks = message.get("content").and_then(Value::as_array)?;
    Some((converted.len() - 1, blocks.len().saturating_sub(1)))
}

/// Preserve user media through the context pipeline. Invalid media stays
/// visible to the request validator so it cannot be silently discarded.
pub(crate) fn media_from_projection_value(v: &Value) -> Vec<MediaPart> {
    let items: &[Value] = match v {
        Value::Array(arr) => arr.as_slice(),
        single => std::slice::from_ref(single),
    };
    items
        .iter()
        .map(|item| {
            let media_type = item
                .get("media_type")
                .or_else(|| item.get("mime"))
                .and_then(Value::as_str)
                .unwrap_or("application/octet-stream")
                .to_owned();
            let data = item
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            MediaPart { media_type, data }
        })
        .collect()
}

/// F6a2: the projected message list for the two role-passthrough routes
/// (OpenAI Chat, OpenAI Responses). The mapper hoisted the genuine system
/// prompt out of `messages`; these routes re-place it as a LEADING `system`
/// message, which the legacy serializers already emit verbatim at position
/// (Chat: a `{"role":"system"}` message; Responses: a `system`-role input item
/// — the D19 resolution, no `instructions` field is ever added). An empty
/// system prompt contributes no message.
fn prefixed_with_system(projected: &ProjectedRequest) -> Vec<ChatMessage> {
    let mut messages = Vec::with_capacity(projected.messages.len() + 1);
    if !projected.system.is_empty() {
        messages.push(ChatMessage {
            role: "system".into(),
            content: projected.system.clone(),
            ..Default::default()
        });
    }
    messages.extend_from_slice(&projected.messages);
    messages
}

fn usage_refusal(value: &Value, status: Option<u16>, started: bool) -> Option<ProviderError> {
    let evidence = accounts::account_limit(value, status);
    let code = if evidence == Some(AccountLimit::OpenRouterCredits) {
        "openrouter_credits"
    } else {
        responses_error_code(value).filter(|c| kepik_types::is_provider_usage_limit(c))?
    };
    Some(ProviderError::UsageLimit {
        status,
        code,
        limit: if started { None } else { evidence },
    })
}

#[cfg(test)]
async fn http_status_error_with_timeout(
    response: reqwest::Response,
    body_timeout: Duration,
) -> ProviderError {
    let head = ErrorHead::of(&response);
    head.into_error(read_http_error_body(response, body_timeout).await, "")
}

/// What an error response says before its body is read.
struct ErrorHead {
    status: u16,
    origin: reqwest::Url,
    retry_after: Option<RetryAfter>,
}

impl ErrorHead {
    fn of(response: &reqwest::Response) -> Self {
        Self {
            status: response.status().as_u16(),
            origin: response.url().clone(),
            retry_after: RetryAfter::from_headers(response.headers()),
        }
    }

    fn into_error(self, body: Result<Vec<u8>, String>, api_key: &str) -> ProviderError {
        let Self {
            status,
            origin,
            retry_after,
        } = self;
        let summary = match body {
            Ok(body) => {
                if matches!(status, 402 | 429) && body.len() < MAX_HTTP_ERROR_BODY_BYTES {
                    if let Ok(value) = serde_json::from_slice::<Value>(&body) {
                        if accounts::vendor_balance(&origin, status, &value) {
                            return ProviderError::UsageLimit {
                                status: Some(status),
                                code: "credit_balance_exhausted",
                                limit: Some(AccountLimit::CreditBalance),
                            };
                        }
                        if let Some(error) = usage_refusal(&value, Some(status), false) {
                            return error;
                        }
                    }
                }
                http_diagnostic(&String::from_utf8_lossy(&body), api_key)
            }
            Err(summary) => summary,
        };
        ProviderError::Http {
            retry_after,
            status,
            body: summary,
        }
    }
}

// Catalog, fallback chat and HTML errors are diagnostics only. A partial
// response must never be treated as evidence for an account switch.
async fn diagnostic_body(response: reqwest::Response, api_key: &str) -> String {
    match read_http_error_body(response, HTTP_ERROR_BODY_TIMEOUT).await {
        Ok(body) => {
            let mut summary = http_diagnostic(&String::from_utf8_lossy(&body), api_key);
            if api_key.is_empty()
                && body.len() == MAX_HTTP_ERROR_BODY_BYTES
                && !summary.ends_with("[truncated]")
            {
                summary.push_str(" [read limit reached]");
            }
            summary
        }
        Err(summary) => summary,
    }
}

async fn read_http_error_body(
    response: reqwest::Response,
    body_timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    let mut chunks = response.bytes_stream();
    let read = async {
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(ProviderError::transport)?;
            let remaining = MAX_HTTP_ERROR_BODY_BYTES.saturating_sub(body.len());
            body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            if body.len() == MAX_HTTP_ERROR_BODY_BYTES {
                break;
            }
        }
        Ok::<(), ProviderError>(())
    };
    match timeout(body_timeout, read).await {
        Ok(Ok(())) => Ok(body),
        Ok(Err(error)) => Err(format!("error body unavailable: {error}")),
        Err(_) => Err("error body timed out".into()),
    }
}

pub(crate) fn responses_error_code(envelope: &Value) -> Option<&'static str> {
    // Only constants can reach diagnostics. Messages, parameters and unknown
    // codes can contain echoed user data. Never infer retryability from prose.
    const KNOWN: &[&str] = &[
        "server_error",
        "internal_error",
        "server_is_overloaded",
        "service_unavailable_error",
        "rate_limit_exceeded",
        "rate_limit_error",
        "slow_down",
        "insufficient_quota",
        "credit_balance_exhausted",
        "organization_usage_limit_exceeded",
        "organization_spend_limit_exceeded",
        "project_spend_limit_exceeded",
        "api_key_spend_limit_exceeded",
        "usage_limit_reached",
        "context_length_exceeded",
        "invalid_prompt",
        "invalid_request_error",
        "invalid_encrypted_content",
        "invalid_api_key",
        "model_not_found",
        "content_filter",
        kepik_types::CHATGPT_USAGE_LIMIT,
        "subscription_sharing_usage_unavailable",
        "subscription_sharing_user_unavailable",
        "subscription_sharing_user_not_eligible",
        "subscription_sharing_unsupported_capability",
        "subscription_sharing_route_not_supported",
        "subscription_sharing_invalid_user",
        "chatpass_v2_scope_not_authorized",
        "chatpass_v2_invalid_authorization_context",
    ];
    let outer = &envelope["code"];
    let inner = &envelope["error"]["code"];
    if !outer.is_null() && !inner.is_null() && outer != inner {
        return None;
    }
    let code = if !inner.is_null() {
        inner
    } else if !outer.is_null() {
        outer
    } else {
        &envelope["error"]["type"]
    };
    let code = code.as_str()?;
    KNOWN.iter().copied().find(|known| *known == code)
}

fn responses_request_id(headers: &reqwest::header::HeaderMap, api_key: &str) -> Option<String> {
    const MAX_ID_BYTES: usize = 128;
    let all = headers.get_all("x-request-id");
    let mut values = all.iter();
    let id = values.next()?.to_str().ok()?;
    let suffix = id.strip_prefix("req_")?;
    (values.next().is_none()
        && id.len() <= MAX_ID_BYTES
        && !suffix.is_empty()
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && (api_key.is_empty() || !id.contains(api_key)))
    .then(|| id.to_owned())
}

/// `true` when the response advertises an HTML body. A 200 carrying an HTML
/// error page is the provider's API-error format, not a stream (Python checks
/// the same content-type on both adapters).
fn is_html_response(response: &reqwest::Response) -> bool {
    response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("text/html"))
}

/// Typed API error for a 200 response whose body is an HTML error page: the
/// status is authoritative, the page gist is bounded and redacted, and no SSE
/// parser ever sees the markup. Python reports the same as `stage=api`.
async fn html_api_error(response: reqwest::Response, api_key: &str) -> ProviderError {
    ProviderError::Http {
        retry_after: None,
        status: response.status().as_u16(),
        body: diagnostic_body(response, api_key).await,
    }
}

/// MiniMax/MiMo ids require `reasoning_split` so the upstream emits
/// structured `delta.tool_calls` instead of leaking raw native tool-call
/// tokens into `delta.content` (Python: `"minimax" in model or "mimo" in
/// model`, case-insensitive).
fn chat_level_refusal() -> ProviderError {
    ProviderError::Configuration(
        "This reasoning level belongs to Chat Completions and Gemini connections.".into(),
    )
}

fn requires_reasoning_split(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.contains("minimax") || model.contains("mimo")
}

/// h168 control-token leak filter (ported from Python `_LeakFilter`).
///
/// Modes: text -> token (`<|...|>`) -> think (leaked reasoning) -> post.
/// `<|open|>think<|sep|>CONTENT<|close|>think<|sep|>` is the canonical leak:
/// CONTENT is hidden and every token is removed. The literal `think` around
/// the tokens is part of the SIGNATURE, not text; `post` proves that once the
/// next characters arrive. A signature split across chunks is handled because
/// a partial `<|` tail is held back until it can be classified.
#[derive(Default)]
struct LeakFilter {
    buf: String,
    mode: LeakMode,
    hits: u64,
    word: String,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum LeakMode {
    #[default]
    Text,
    Token,
    Think,
    Post,
}

impl LeakFilter {
    /// A trailing `<` is the only text-mode state that can begin a split
    /// control token. Holding exactly that byte is sufficient: once `<` is
    /// followed by anything else it can never become `<|`, and once the `|`
    /// arrives the buffer is already in token mode. This is tighter than the
    /// oracle's fixed 14-byte tail, preserving short clean text for Rust's
    /// partial-salvage contract without weakening leak detection.
    const TOKEN_START: char = '<';

    fn feed(&mut self, chunk: &str) -> String {
        self.buf.push_str(chunk);
        let mut out = String::new();
        loop {
            match self.mode {
                LeakMode::Text => match self.buf.find("<|") {
                    None => {
                        let split = if self.buf.ends_with(Self::TOKEN_START) {
                            self.buf.len() - Self::TOKEN_START.len_utf8()
                        } else {
                            self.buf.len()
                        };
                        out.push_str(&self.buf[..split]);
                        self.buf.drain(..split);
                        break;
                    }
                    Some(index) => {
                        out.push_str(&self.buf[..index]);
                        self.buf.drain(..index);
                        self.mode = LeakMode::Token;
                    }
                },
                LeakMode::Token => match self.buf.find("|>") {
                    None => break,
                    Some(index) => {
                        let token = self.buf[..index + 2].to_owned();
                        self.buf.drain(..index + 2);
                        self.hits += 1;
                        if token.starts_with("<|open|>") {
                            self.mode = LeakMode::Think;
                        } else if token.starts_with("<|close|>") && self.buf.starts_with("think") {
                            // `<|close|>think` is the closing signature — the
                            // word is NOT text (the `post` mode proves it).
                            self.word = "think".into();
                            self.buf.drain(..5);
                            self.mode = LeakMode::Post;
                        } else {
                            self.mode = LeakMode::Text;
                        }
                    }
                },
                LeakMode::Post => {
                    if self.buf.is_empty() {
                        break;
                    }
                    if self.buf.starts_with("<|") {
                        self.mode = LeakMode::Token;
                    } else {
                        out.push_str(&self.word);
                        self.word.clear();
                        self.mode = LeakMode::Text;
                    }
                }
                LeakMode::Think => match self.buf.find("<|close|>") {
                    None => break,
                    Some(index) => {
                        self.buf.drain(..index);
                        self.mode = LeakMode::Token;
                    }
                },
            }
        }
        out
    }

    /// End of stream: release any clean tail; garbage is dropped
    /// (Python's `_LeakFilter.flush`).
    fn flush(&mut self) -> String {
        if self.mode == LeakMode::Text && !self.buf.contains("<|") {
            return std::mem::take(&mut self.buf);
        }
        self.buf.clear();
        String::new()
    }
}

/// P3 leaked-token splitter for MiniMax/MiMo raw-mode tool-call tokens.
/// Python's `_split_minimax_raw_tool_calls` documents the visible form
/// (`]<]minimax>[<tool_call> ]<]minimax>[]<]minimax>[150]…`); Rust streams text
/// as it arrives, so the filter strips the delimiter tokens chunk-by-chunk and
/// holds back a suffix that could be the start of a delimiter. Raw tokens
/// never reach the transcript; structured calls are the `reasoning_split`
/// path.
#[derive(Default)]
struct MiniMaxFilter {
    buf: String,
}

/// Longest first: the open/close slot delimiters overlap.
const MINIMAX_DELIMITERS: &[&str] = &[
    "]<]minimax>[]<]minimax>[",
    "]<]minimax>[]<]minimax>",
    "]<]minimax>[",
    "]<]minimax>",
];

impl MiniMaxFilter {
    fn feed(&mut self, chunk: &str) -> String {
        self.buf.push_str(chunk);
        let mut out = strip_minimax_tokens(&mut self.buf);
        let hold = longest_delimiter_prefix_suffix(&self.buf);
        if hold > 0 {
            let split = self.buf.len() - hold;
            let split = (0..=split)
                .rev()
                .find(|&index| self.buf.is_char_boundary(index))
                .unwrap_or(0);
            out.push_str(&self.buf[..split]);
            self.buf.drain(..split);
        } else {
            out.push_str(&self.buf);
            self.buf.clear();
        }
        out
    }

    fn flush(&mut self) -> String {
        let mut buf = std::mem::take(&mut self.buf);
        strip_minimax_tokens(&mut buf)
    }
}

/// Remove every complete MiniMax delimiter token, earliest occurrence first
/// (preferring the longest match at the same position).
fn strip_minimax_tokens(buf: &mut String) -> String {
    let mut out = String::new();
    loop {
        let mut best: Option<(usize, &str)> = None;
        for delimiter in MINIMAX_DELIMITERS {
            if let Some(index) = buf.find(delimiter) {
                let replace = match best {
                    None => true,
                    Some((best_index, best_delimiter)) => {
                        index < best_index
                            || (index == best_index && delimiter.len() > best_delimiter.len())
                    }
                };
                if replace {
                    best = Some((index, delimiter));
                }
            }
        }
        let Some((index, delimiter)) = best else {
            break;
        };
        out.push_str(&buf[..index]);
        buf.drain(..index + delimiter.len());
    }
    out
}

/// Byte length of the longest suffix of `buf` that is a proper prefix of a
/// known delimiter (a delimiter split across chunks must not leak).
fn longest_delimiter_prefix_suffix(buf: &str) -> usize {
    let mut hold = 0;
    for delimiter in MINIMAX_DELIMITERS {
        for length in 1..delimiter.len() {
            if buf.ends_with(&delimiter[..length]) {
                hold = hold.max(length);
            }
        }
    }
    hold
}

fn normalize_base_url(value: &str) -> String {
    value
        .trim_end_matches('/')
        .trim_end_matches("/v1")
        .trim_end_matches('/')
        .to_owned()
}

fn is_valid_base64_payload(data: &str) -> bool {
    let mut stripped_len: usize = 0;
    let mut pad_count: usize = 0;
    for byte in data.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if stripped_len >= 24_000_000 {
            return false;
        }
        if byte == b'=' {
            pad_count += 1;
            if pad_count > 2 {
                return false;
            }
        } else if pad_count > 0 || !(byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/') {
            return false;
        }
        stripped_len += 1;
    }
    stripped_len >= 4 && stripped_len.is_multiple_of(4)
}

fn is_valid_media_part(part: &MediaPart) -> bool {
    MediaKind::of(&part.media_type).is_some() && is_valid_base64_payload(&part.data)
}

/// Refuse staged message fields that no adapter can project losslessly.
/// User messages may carry validated `MediaPart`s. Non-user media and
/// invalid/empty payloads are refused before transport without echoing values.
fn validate_staged_message_fields(messages: &[ChatMessage]) -> Result<(), ProviderError> {
    for message in messages {
        if let Some(media) = &message.media {
            if message.role != "user" {
                return Err(ProviderError::Configuration(
                    "media attachments are unsupported in provider requests for non-user messages; leave ChatMessage.media unset"
                        .into(),
                ));
            }
            if media.is_empty()
                || message.tool_calls.is_some()
                || !media.iter().all(is_valid_media_part)
            {
                return Err(ProviderError::Configuration(
                    "invalid or unsupported media attachments in user message".into(),
                ));
            }
        }
        if message.reasoning.is_some() {
            return Err(ProviderError::Configuration(
                "prior reasoning is unsupported without a bound provider artifact; leave ChatMessage.reasoning unset"
                    .into(),
            ));
        }
        if message.reasoning_signature.is_some() {
            return Err(ProviderError::Configuration(
                "reasoning_signature is unsupported without an issuer-bound artifact; leave ChatMessage.reasoning_signature unset"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// Check the correlation of results actually present in generic Responses
/// history. This does not qualify exact replay or require a complete batch.
fn validate_responses_tool_correlation(messages: &[ChatMessage]) -> Result<(), ProviderError> {
    let refusal = || {
        ProviderError::Configuration(
            "OpenAI Responses function history has missing, unmatched, or duplicate call correlation"
                .into(),
        )
    };
    let mut pending = std::collections::BTreeSet::new();
    for message in messages {
        if message.role == "tool" {
            let id = message
                .tool_call_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(refusal)?;
            if !pending.remove(id) {
                return Err(refusal());
            }
            continue;
        }

        // A new non-result message closes the preceding batch. IDs may be
        // reused in a later batch, but results cannot refer across it.
        pending.clear();
        if message.role == "assistant" {
            for call in message.tool_calls.iter().flatten() {
                if !pending.insert(call.id.as_str()) {
                    return Err(refusal());
                }
            }
        }
    }
    Ok(())
}

/// Refuse request options whose wire meaning is not verified for the route.
/// An OpenAI Chat budget would have to choose between `max_tokens` (rejected by
/// o-series) and `max_completion_tokens` (not accepted by every compatible
/// gateway); Responses without a stateless history cannot continue a tool
/// batch, so advertising schemas there would promise a workflow the route
/// cannot finish.
/// Reasoning variants follow the same policy (see [`validate_reasoning_config`]).
fn validate_request_options(
    protocol: ProviderProtocol,
    options: &RequestOptions,
) -> Result<(), ProviderError> {
    if options.max_output_tokens == Some(0) {
        return Err(ProviderError::Configuration(
            "max_output_tokens must be at least 1 when set".into(),
        ));
    }
    if protocol == ProviderProtocol::OpenAi && options.max_output_tokens.is_some() {
        return Err(ProviderError::Configuration(
            "OpenAI Chat output budgets are unsupported until a route dialect selects their compatible field; leave max_output_tokens unset"
                .into(),
        ));
    }
    if protocol == ProviderProtocol::OpenAiResponses && !options.tools.is_empty() {
        return Err(ProviderError::Configuration(
            "native tool schemas are unsupported on this provider route until its tool continuation is qualified"
                .into(),
        ));
    }
    if let Some(reasoning) = options.reasoning {
        validate_reasoning_config(protocol, options, reasoning)?;
    }
    Ok(())
}

/// Route-level refusal for a reasoning variant the route cannot express with
/// a verified wire field. Shared by pre-transport validation and the request
/// serializers so a bypassed validation gate can still never silently drop
/// the configuration. OpenAI Chat serves arbitrary compatible gateways whose
/// reasoning dialect is unqualified (the same policy as its output-budget
/// refusal); Responses has no verified token-budget field; Gemini takes its own
/// levels instead of an effort.
fn reasoning_route_refusal(
    protocol: ProviderProtocol,
    reasoning: ReasoningConfig,
) -> Option<ProviderError> {
    match (protocol, reasoning) {
        // The level is checked against the model's own list when the request
        // is built.
        (ProviderProtocol::OpenAi | ProviderProtocol::Gemini, ReasoningConfig::ChatLevel(_)) => {
            None
        }
        (_, ReasoningConfig::ChatLevel(_)) => Some(chat_level_refusal()),
        (ProviderProtocol::OpenAi, _) => Some(ProviderError::Configuration(
            "OpenAI Chat reasoning configuration is unsupported until a route dialect selects its compatible field; leave reasoning unset"
                .into(),
        )),
        (ProviderProtocol::OpenAiResponses, ReasoningConfig::BudgetTokens(_)) => {
            Some(ProviderError::Configuration(
                "OpenAI Responses reasoning budgets are unsupported without a verified wire field; use reasoning effort or leave reasoning unset"
                    .into(),
            ))
        }
        (ProviderProtocol::Gemini, ReasoningConfig::Effort(_)) => Some(gemini::effort_refusal()),
        _ => None,
    }
}

/// Refuse reasoning configurations whose wire meaning or bounds are not
/// verified. Anthropic's legacy thinking budget carries hard API bounds
/// (minimum 1024, strictly below max_tokens) that are enforced here rather
/// than spent as a guaranteed HTTP 400. Requesting reasoning for the current
/// turn never replays prior reasoning: staged message fields stay refused by
/// [`validate_staged_message_fields`], which runs first.
fn validate_reasoning_config(
    protocol: ProviderProtocol,
    options: &RequestOptions,
    reasoning: ReasoningConfig,
) -> Result<(), ProviderError> {
    if reasoning == ReasoningConfig::BudgetTokens(0) {
        return Err(ProviderError::Configuration(
            "reasoning budget_tokens must be at least 1 when set".into(),
        ));
    }
    if let Some(error) = reasoning_route_refusal(protocol, reasoning) {
        return Err(error);
    }
    if let (ProviderProtocol::Anthropic, ReasoningConfig::BudgetTokens(budget)) =
        (protocol, reasoning)
    {
        if budget < 1024 {
            return Err(ProviderError::Configuration(
                "Anthropic thinking budget_tokens must be at least 1024".into(),
            ));
        }
        if budget
            >= options
                .max_output_tokens
                .unwrap_or(NATIVE_DEFAULT_OUTPUT_TOKENS)
        {
            return Err(ProviderError::Configuration(
                "Anthropic thinking budget_tokens must be less than max_tokens; raise max_output_tokens or lower the reasoning budget"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// Validate the resolved provider endpoint before any request is built.
/// Deterministic misconfiguration must fail as [`ProviderError::Configuration`]
/// (never retried, never journaled as an opaque transport fault) with an
/// actionable reason. The values themselves are deliberately never included
/// in the message: a base URL may carry credentials in userinfo or a query
/// string, and the API key is a secret.
///
/// Intentional difference from the Python oracle: Python silently defaults
/// an unconfigured endpoint to a local port. Kern refuses instead — sending
/// a personal prompt to a possibly-unrelated local service is not a safe
/// default.
pub fn validate_endpoint(base_url: &str, api_key: &str) -> Result<(), ProviderError> {
    if base_url.is_empty() {
        return Err(ProviderError::Configuration(
            "no provider endpoint is configured; set KEPIK_BASE_URL in settings.json or the daemon environment"
                .into(),
        ));
    }
    let url = reqwest::Url::parse(base_url).map_err(|_| {
        ProviderError::Configuration(
            "KEPIK_BASE_URL is not a valid URL; use an absolute http(s):// address".into(),
        )
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ProviderError::Configuration(
            "KEPIK_BASE_URL must use http or https".into(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ProviderError::Configuration(
            "KEPIK_BASE_URL must not embed credentials (user:password); set KEPIK_API_KEY instead"
                .into(),
        ));
    }
    if api_key.chars().any(char::is_control) {
        return Err(ProviderError::Configuration(
            "KEPIK_API_KEY contains control characters; re-enter it without line breaks".into(),
        ));
    }
    Ok(())
}

/// Keep bytes until the end of a mislabeled HTML response. A chunk may
/// split both a UTF-8 character and a credential echoed by a gateway.
fn collect_response_head(head: &mut Vec<u8>, chunk: &[u8]) {
    if head.len() >= 1024 && head.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'<') {
        return;
    }
    let remaining = MAX_HTTP_ERROR_BODY_BYTES - head.len();
    head.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
}

/// Custom credentials need not have a recognizable prefix. Mask them
/// before HTML extraction or display truncation can split an echo.
fn mask_credential<'a>(message: &'a str, api_key: &str) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    let mut safe = Cow::Borrowed(message);
    if !api_key.is_empty() {
        if api_key.contains(['"', '\\']) {
            let quoted = serde_json::Value::from(api_key).to_string();
            safe = Cow::Owned(safe.replace(&quoted[1..quoted.len() - 1], "[REDACTED]"));
        }
        if safe.contains(api_key) {
            safe = Cow::Owned(if api_key.len() < SHORT_KEY_BYTES {
                mask_word(&safe, api_key)
            } else {
                safe.replace(api_key, "[REDACTED]")
            });
        }
    }
    safe
}

/// A placeholder such as `x` occurs inside ordinary words and error codes.
fn mask_word(text: &str, key: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut safe, mut from) = (String::with_capacity(text.len()), 0);
    for (at, _) in text.match_indices(key) {
        let end = at + key.len();
        if text[..at].chars().next_back().is_some_and(word)
            || text[end..].chars().next().is_some_and(word)
        {
            continue;
        }
        safe.push_str(&text[from..at]);
        safe.push_str("[REDACTED]");
        from = end;
    }
    safe.push_str(&text[from..]);
    safe
}

fn http_diagnostic(body: &str, api_key: &str) -> String {
    const MAX_CHARS: usize = 4_000;
    if !api_key.is_empty() && body.len() >= MAX_HTTP_ERROR_BODY_BYTES {
        // The read cap may have cut a credential in half.
        return "Provider error details withheld [read limit reached]".into();
    }
    // Normalize JSON escapes in both property names and values. Keep the
    // error envelope so the retry policy can still read its code.
    let normalized;
    let body = if !api_key.is_empty()
        && body.trim_start().starts_with(['{', '[', '"'])
        && body.contains('\\')
    {
        // A truncated 429 cannot authorize another retry. Decoding escapes
        // can shorten the body enough to make its code readable again.
        if body.trim().chars().nth(MAX_CHARS).is_some() {
            return "Provider error details withheld [truncated]".into();
        }
        let Ok(value) = serde_json::from_str::<Value>(body) else {
            return "Provider error details withheld".into();
        };
        normalized = value.to_string();
        &normalized
    } else {
        body
    };
    let body = mask_credential(body, api_key);
    let trimmed = body.trim();
    let summary = if looks_like_html(trimmed) {
        let title = between_case_insensitive(trimmed, "<title", "</title>")
            .and_then(|title| title.split_once('>').map(|(_, text)| strip_html_tags(text)))
            .filter(|title| !title.is_empty());
        let text = strip_html_tags(trimmed);
        let text = title
            .map(|title| format!("HTML error: {title}; {text}"))
            .unwrap_or_else(|| format!("HTML error: {text}"));
        // Removing tags and collapsing whitespace can rebuild an echo.
        mask_credential(&text, api_key).into_owned()
    } else {
        trimmed.into()
    };
    let mut bounded = summary.chars().take(MAX_CHARS).collect::<String>();
    if bounded.len() < summary.len() {
        bounded.push_str(" [truncated]");
    }
    redact_text(&bounded)
}

/// Provider-supplied stream error text (`error.message` frames). A gateway may
/// echo request material — including an `Authorization`/`sk-` credential it saw
/// — into its diagnostic, and this text is journaled and shown verbatim. Scrub
/// it with the same provider/error policy as HTTP bodies and bound it first.
/// Ordinary messages pass through unchanged.
fn provider_error_message(text: &str) -> String {
    const MAX_CHARS: usize = 4_000;
    let mut bounded = text.chars().take(MAX_CHARS).collect::<String>();
    if bounded.chars().count() < text.chars().count() {
        bounded.push_str(" [truncated]");
    }
    redact_text(&bounded)
}

fn looks_like_html(text: &str) -> bool {
    // An incomplete SSE stream can contain markup inside a private delta.
    // Never use the stream itself as an HTML diagnostic.
    if !text.trim_start().starts_with('<') {
        return false;
    }
    let lower = text
        .get(..text.len().min(512))
        .unwrap_or(text)
        .to_ascii_lowercase();
    lower.contains("<html") || lower.contains("<!doctype html") || lower.contains("<title")
}

fn between_case_insensitive<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let lower = text.to_ascii_lowercase();
    let start_index = lower.find(&start.to_ascii_lowercase())?;
    let after_start = &text[start_index..];
    let after_start_lower = &lower[start_index..];
    let end_index = after_start_lower.find(&end.to_ascii_lowercase())?;
    Some(&after_start[..end_index])
}

fn strip_html_tags(text: &str) -> String {
    let mut output = String::new();
    let mut inside_tag = false;
    for character in text.chars() {
        match character {
            '<' => inside_tag = true,
            '>' => {
                inside_tag = false;
                output.push(' ');
            }
            _ if !inside_tag => output.push(character),
            _ => {}
        }
    }
    output.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_tool_arguments(raw: &str) -> (Value, bool, Option<String>) {
    let parsed = serde_json::from_str::<Value>(raw);
    if let Ok(value) = parsed {
        if value.is_object() {
            return (value, false, None);
        }
        return (
            Value::Object(Map::new()),
            false,
            Some("tool arguments are not an object".into()),
        );
    }
    // Some compatible servers duplicate the complete JSON object when chunks
    // are replayed. Accept only an exact equal pair; never truncate arbitrary
    // malformed input silently.
    if raw.len().is_multiple_of(2) {
        let midpoint = raw.len() / 2;
        if raw.is_char_boundary(midpoint) && raw[..midpoint] == raw[midpoint..] {
            if let Ok(value) = serde_json::from_str::<Value>(&raw[..midpoint]) {
                if value.is_object() {
                    return (value, true, None);
                }
            }
        }
    }
    // CAP-01: JSON-aware structural repair. Only tokens OUTSIDE string values
    // are rewritten (bare Python literals, smart-quote string delimiters,
    // trailing commas); string contents are copied verbatim, never altered.
    // Ambiguous input fails closed instead of being guessed at. Intentional
    // difference from the Python oracle (kern/client.py `repair_tool_args`):
    // Python translates smart quotes globally before its state pass, which
    // corrupts smart quotes inside string values; Rust preserves them.
    if let Some(repaired) = repair_structural_json(raw) {
        if let Ok(value) = serde_json::from_str::<Value>(&repaired) {
            if value.is_object() {
                return (value, true, None);
            }
        }
    }
    // Bounded, redacted echo: never embed unbounded raw args in error text.
    // Redaction can expand short markers ("sk-" -> "[REDACTED]"), so re-bound
    // the echo AFTER redaction to keep the documented 512-character limit.
    const MAX_ARG_ECHO_CHARS: usize = 512;
    let mut echo = raw.chars().take(MAX_ARG_ECHO_CHARS).collect::<String>();
    let truncated = echo.chars().count() < raw.chars().count();
    echo = redact_text(&echo);
    if echo.chars().count() > MAX_ARG_ECHO_CHARS {
        echo = echo.chars().take(MAX_ARG_ECHO_CHARS).collect();
    }
    if truncated {
        echo.push_str(" [truncated]");
    }
    (
        Value::Object(Map::new()),
        false,
        Some(format!("invalid tool arguments: {echo}")),
    )
}

/// Normalize a structured `functionCall.args` value through the same single
/// deterministic pass every text-assembled family uses. Gemini's wire shape is
/// a JSON object, but a compatible gateway (or a misbehaving model) can emit a
/// string-encoded object or a non-object JSON value; both must land as an
/// object or be flagged, never as an opaque `Value` the tool executor has to
/// guess at. A missing `args` is the legitimate zero-argument form.
fn normalize_tool_arguments_value(args: Option<&Value>) -> (Value, bool, Option<String>) {
    match args {
        None => normalize_tool_arguments("{}"),
        Some(Value::Object(object)) => (Value::Object(object.clone()), false, None),
        Some(Value::String(raw)) => normalize_tool_arguments(raw),
        Some(_) => (
            Value::Object(Map::new()),
            false,
            Some("tool arguments are not an object".into()),
        ),
    }
}

/// CAP-01: single-pass, string-boundary-aware structural repair of near-JSON
/// tool arguments. Returns the repaired text only when a structural rewrite
/// happened; returns `None` when nothing changed or the input is ambiguous.
/// The caller re-parses the result, so any rewrite that does not yield a valid
/// JSON object is refused — a wrong repair is worse than a refusal.
///
/// Repairs applied strictly outside string values:
/// - bare whole-word `None`/`True`/`False` tokens -> `null`/`true`/`false`;
/// - smart quotes (`“`/`”`) in structural position -> straight delimiters;
/// - a comma whose next non-whitespace character is `}` or `]` is dropped.
///
/// String content is preserved: literal lookalikes (`None.txt`), smart quotes,
/// and `,]`/`,}` sequences inside strings are never touched. Raw control
/// characters (invalid in JSON) are JSON-escaped — a semantics-preserving
/// encoding repair matching the oracle, not a content change.
fn repair_structural_json(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.char_indices().peekable();
    let mut changed = false;
    while let Some((_, ch)) = chars.next() {
        match ch {
            '"' => {
                out.push('"');
                copy_straight_string(&mut chars, &mut out, &mut changed)?;
            }
            '“' | '”' => {
                // A smart quote outside any string can only be a delimiter
                // attempt; contents never exist outside strings.
                out.push('"');
                changed = true;
                copy_smart_string(&mut chars, &mut out, &mut changed)?;
            }
            ',' => {
                let mut lookahead = chars.clone();
                let trailing = loop {
                    match lookahead.peek() {
                        Some(&(_, next)) if next.is_ascii_whitespace() => {
                            lookahead.next();
                        }
                        Some(&(_, next)) => break matches!(next, '}' | ']'),
                        None => break false,
                    }
                };
                if trailing {
                    changed = true;
                } else {
                    out.push(',');
                }
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut word = String::new();
                word.push(c);
                while let Some(&(_, next)) = chars.peek() {
                    if next.is_ascii_alphanumeric() || next == '_' {
                        word.push(next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                match word.as_str() {
                    "None" => {
                        out.push_str("null");
                        changed = true;
                    }
                    "True" => {
                        out.push_str("true");
                        changed = true;
                    }
                    "False" => {
                        out.push_str("false");
                        changed = true;
                    }
                    _ => out.push_str(&word),
                }
            }
            _ => out.push(ch),
        }
    }
    if changed {
        Some(out)
    } else {
        None
    }
}

/// Append the JSON escape for a raw control character (U+0000..U+001F). This
/// changes only the encoding, never the decoded string content: a literal
/// newline becomes `\n`, exactly as the Python oracle's repair does. Escaping
/// is unambiguous (one sensible repair), so it is a safe repair, not a guess.
fn push_json_control_escape(out: &mut String, c: char) {
    match c {
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\u{8}' => out.push_str("\\b"),
        '\u{c}' => out.push_str("\\f"),
        _ => out.push_str(&format!("\\u{:04x}", c as u32)),
    }
}

/// Copy a straight-quoted JSON string (content and closing quote) into `out`;
/// the opening quote was already pushed by the caller. Escape pairs are copied
/// untouched so `\"` never ends the string early. Returns `None` when the string
/// is unterminated. String CONTENT is preserved: literal lookalikes and smart
/// quotes are copied verbatim; a raw control character (invalid in JSON) is
/// JSON-escaped, which changes the encoding but not the decoded content.
fn copy_straight_string(
    chars: &mut Peekable<CharIndices<'_>>,
    out: &mut String,
    changed: &mut bool,
) -> Option<()> {
    while let Some((_, ch)) = chars.next() {
        match ch {
            '\\' => {
                out.push(ch);
                let (_, escaped) = chars.next()?;
                out.push(escaped);
            }
            '"' => {
                out.push('"');
                return Some(());
            }
            c if (c as u32) < 0x20 => {
                push_json_control_escape(out, c);
                *changed = true;
            }
            _ => out.push(ch),
        }
    }
    None
}

/// Copy a smart-quoted string into `out`, converting only its delimiters to
/// straight quotes. Both `“` and `”` openers close on `”`. A bare straight
/// quote or `“` inside the content cannot be assigned unambiguously to
/// content or structure, so the whole repair is refused (`None`). Escape
/// pairs are copied verbatim; raw control characters are JSON-escaped
/// (semantics-preserving). The caller's re-parse still rejects invalid
/// escapes, keeping the repair fail-closed.
fn copy_smart_string(
    chars: &mut Peekable<CharIndices<'_>>,
    out: &mut String,
    changed: &mut bool,
) -> Option<()> {
    while let Some((_, ch)) = chars.next() {
        match ch {
            '”' => {
                out.push('"');
                return Some(());
            }
            '"' | '“' => return None,
            '\\' => {
                out.push(ch);
                let (_, escaped) = chars.next()?;
                out.push(escaped);
            }
            c if (c as u32) < 0x20 => {
                push_json_control_escape(out, c);
                *changed = true;
            }
            _ => out.push(ch),
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    pub(crate) const TEST_PROTOCOLS: [ProviderProtocol; 4] = [
        ProviderProtocol::OpenAi,
        ProviderProtocol::OpenAiResponses,
        ProviderProtocol::Anthropic,
        ProviderProtocol::Gemini,
    ];
    const STAGED_INPUT_SENTINEL: &str = "sentinel-private-provider-payload";

    #[test]
    fn projection_metrics_count_utf8_and_empty_results_without_content() {
        let request = ProjectedRequest {
            system: "🦔".into(),
            messages: vec![
                ChatMessage {
                    role: "assistant".into(),
                    content: "é".into(),
                    tool_calls: Some(vec![ChatToolCall {
                        id: "private".into(),
                        name: "read".into(),
                        arguments: serde_json::json!({"path": STAGED_INPUT_SENTINEL}),
                    }]),
                    ..Default::default()
                },
                ChatMessage {
                    role: "tool".into(),
                    content: STAGED_INPUT_SENTINEL.into(),
                    ..Default::default()
                },
                ChatMessage {
                    role: "tool".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            request.projection_metrics(),
            serde_json::json!({
                "system_bytes": 4,
                "messages": 3,
                "message_content_bytes": 2 + STAGED_INPUT_SENTINEL.len(),
                "tool_calls": 1,
                "tool_results": 2,
                "tool_result_bytes": STAGED_INPUT_SENTINEL.len(),
            })
        );
    }

    #[test]
    fn route_fingerprint_distinguishes_path_and_port_not_credentials() {
        let client = |url: &str, key: &str| ProviderClient::new(url, key);
        let a = client("https://gateway.example/provider-a", "k1");
        let b = client("https://gateway.example/provider-b", "k1");
        let a_other_key = client("https://gateway.example/provider-a", "k2-secret");
        let a_other_port = client("https://gateway.example:8443/provider-a", "k1");
        assert_ne!(
            a.route_fingerprint("m1"),
            b.route_fingerprint("m1"),
            "path-differentiated gateways segment apart"
        );
        assert_eq!(
            a.route_fingerprint("m1"),
            a_other_key.route_fingerprint("m1"),
            "credentials never enter the fingerprint"
        );
        assert_ne!(
            a.route_fingerprint("m1"),
            a_other_port.route_fingerprint("m1"),
            "a different port is a different route"
        );
        assert_ne!(
            a.route_fingerprint("m1"),
            a.route_fingerprint("m2"),
            "model participates in the identity"
        );
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum ChatEntrypoint {
        Stream,
        Options,
        Protocol,
        ProtocolOptions,
        Send,
    }

    pub(crate) fn fixture_client(base_url: String, protocol: ProviderProtocol) -> ProviderClient {
        let mut client = ProviderClient::with_protocol(base_url, "fixture-key", protocol);
        client.client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        client
    }

    pub(crate) async fn call_fixture_chat(
        client: &ProviderClient,
        entrypoint: ChatEntrypoint,
        protocol: ProviderProtocol,
        messages: Vec<ChatMessage>,
        options: &RequestOptions,
    ) -> Result<(), ProviderError> {
        let stream = match entrypoint {
            ChatEntrypoint::Stream => client.stream_chat("fixture-model".into(), messages).await,
            ChatEntrypoint::Options => {
                client
                    .stream_chat_with_options("fixture-model".into(), messages, options.clone())
                    .await
            }
            ChatEntrypoint::Protocol => {
                client
                    .stream_chat_with_protocol(protocol, "fixture-model".into(), messages)
                    .await
            }
            ChatEntrypoint::ProtocolOptions => {
                client
                    .stream_chat_with_protocol_options(
                        protocol,
                        "fixture-model".into(),
                        messages,
                        options,
                    )
                    .await
            }
            ChatEntrypoint::Send => {
                let text = client
                    .send_chat("fixture-model", messages)
                    .await
                    .map_err(|error| {
                        *error
                            .downcast::<ProviderError>()
                            .expect("compatibility helper must retain typed request errors")
                    })?;
                assert_eq!(text, "fixture reply");
                return Ok(());
            }
        }?;
        let events = stream
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(events.last(), Some(&ProviderEvent::Done));
        Ok(())
    }

    async fn assert_staged_inputs_refused_before_http(entrypoint: ChatEntrypoint) {
        // An unaccepted loopback listener detects even a connection attempt.
        // Bound the call so a missing guard fails rather than hanging on HTTP.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        for protocol in TEST_PROTOCOLS {
            let client = fixture_client(base_url.clone(), protocol);
            for role in ["system", "user", "assistant", "tool"] {
                for capability in ["media", "reasoning", "reasoning_signature"] {
                    for empty in [false, true] {
                        let mut message = ChatMessage {
                            role: role.into(),
                            content: STAGED_INPUT_SENTINEL.into(),
                            ..Default::default()
                        };
                        let value = if empty { "" } else { STAGED_INPUT_SENTINEL };
                        match capability {
                            "media" => {
                                message.media = Some(if empty {
                                    Vec::new()
                                } else {
                                    vec![MediaPart {
                                        media_type: STAGED_INPUT_SENTINEL.into(),
                                        data: STAGED_INPUT_SENTINEL.into(),
                                    }]
                                });
                            }
                            "reasoning" => message.reasoning = Some(value.into()),
                            "reasoning_signature" => {
                                message.reasoning_signature = Some(value.into());
                            }
                            _ => unreachable!(),
                        }
                        // A preceding valid message must not hide later staged fields.
                        let messages = vec![
                            ChatMessage {
                                role: "user".into(),
                                content: "hello".into(),
                                ..Default::default()
                            },
                            message,
                        ];
                        let result = timeout(
                            Duration::from_secs(2),
                            call_fixture_chat(
                                &client,
                                entrypoint,
                                protocol,
                                messages,
                                &RequestOptions::default(),
                            ),
                        )
                        .await;
                        assert!(
                            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                            "{entrypoint:?}/{protocol:?}/{role}/{capability}/{empty} attempted HTTP"
                        );
                        let error = result
                            .expect("staged input validation must finish before transport")
                            .expect_err("staged fields must be refused, including empty values");
                        assert!(
                            matches!(error, ProviderError::Configuration(_)),
                            "{error:?}"
                        );
                        assert_eq!(error.retry_class(), None);
                        let display = error.to_string();
                        assert!(display.contains(capability), "{display}");
                        assert!(!display.contains(STAGED_INPUT_SENTINEL), "{display}");
                        assert!(!format!("{error:?}").contains(STAGED_INPUT_SENTINEL));
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn stream_chat_refuses_staged_inputs_before_http() {
        assert_staged_inputs_refused_before_http(ChatEntrypoint::Stream).await;
    }

    #[tokio::test]
    async fn stream_chat_with_options_refuses_staged_inputs_before_http() {
        assert_staged_inputs_refused_before_http(ChatEntrypoint::Options).await;
    }

    #[tokio::test]
    async fn explicit_protocol_refuses_staged_inputs_before_http() {
        assert_staged_inputs_refused_before_http(ChatEntrypoint::Protocol).await;
    }

    #[tokio::test]
    async fn explicit_protocol_options_refuses_staged_inputs_before_http() {
        assert_staged_inputs_refused_before_http(ChatEntrypoint::ProtocolOptions).await;
    }

    #[tokio::test]
    async fn send_chat_refuses_staged_inputs_before_http() {
        assert_staged_inputs_refused_before_http(ChatEntrypoint::Send).await;
    }

    #[test]
    fn chat_message_serde_retains_staged_fields_including_empty_values() {
        for media in [
            serde_json::json!([]),
            serde_json::json!([{
                "media_type": "image/png",
                "data": STAGED_INPUT_SENTINEL,
            }]),
        ] {
            for value in ["", STAGED_INPUT_SENTINEL] {
                let json = serde_json::json!({
                    "role": "assistant",
                    "content": "hello",
                    "media": media,
                    "reasoning": value,
                    "reasoning_signature": value,
                });
                let message: ChatMessage = serde_json::from_value(json.clone()).unwrap();
                assert!(message.media.is_some());
                assert_eq!(message.reasoning.as_deref(), Some(value));
                assert_eq!(message.reasoning_signature.as_deref(), Some(value));
                assert_eq!(serde_json::to_value(message).unwrap(), json);
            }
        }
        let json = serde_json::json!({"role": "user", "content": "hello"});
        let message: ChatMessage = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(
            message,
            ChatMessage {
                role: "user".into(),
                content: "hello".into(),
                ..Default::default()
            }
        );
        assert_eq!(serde_json::to_value(message).unwrap(), json);
        let options = RequestOptions::default();
        assert!(options.tools.is_empty());
        assert_eq!(options.max_output_tokens, None);
    }

    /// Capture the entire JSON request, not just whichever bytes accompany
    /// the headers in the first read. Only this ephemeral loopback peer is used.
    pub(crate) async fn chat_body_fixture(
        protocol: ProviderProtocol,
        entrypoint: ChatEntrypoint,
    ) -> (String, tokio::task::JoinHandle<Value>) {
        let (path, content_type, body) = if entrypoint == ChatEntrypoint::Send {
            (
                "/v1/chat/completions",
                "application/json",
                r#"{"choices":[{"message":{"content":"fixture reply"}}]}"#,
            )
        } else {
            let (path, body) = match protocol {
                ProviderProtocol::OpenAi => (
                    "/v1/chat/completions",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                ),
                ProviderProtocol::OpenAiResponses => (
                    "/v1/responses",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
                ),
                ProviderProtocol::Anthropic => (
                    "/v1/messages",
                    "data: {\"type\":\"message_stop\"}\n\n",
                ),
                ProviderProtocol::Gemini => (
                    "/v1beta/models/fixture-model:streamGenerateContent?alt=sse",
                    "data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n",
                ),
            };
            (path, "text/event-stream", body)
        };
        capture_chat_body(path, content_type, body).await
    }

    pub(super) async fn capture_chat_body(
        path: &'static str,
        content_type: &'static str,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            timeout(Duration::from_secs(5), async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0_u8; 1024];
                let header_end = loop {
                    let read = socket.read(&mut chunk).await.unwrap();
                    assert_ne!(read, 0, "request ended before headers");
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(index) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                        break index + 4;
                    }
                };
                let headers = std::str::from_utf8(&request[..header_end]).unwrap();
                assert!(headers.starts_with(&format!("POST {path} HTTP/1.1\r\n")));
                let length: usize = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .expect("JSON request must have a content length")
                    .1
                    .trim()
                    .parse()
                    .unwrap();
                while request.len() < header_end + length {
                    let read = socket.read(&mut chunk).await.unwrap();
                    assert_ne!(read, 0, "request ended before body");
                    request.extend_from_slice(&chunk[..read]);
                }
                let json = serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                json
            })
            .await
            .expect("loopback request fixture timed out")
        });
        (format!("http://{address}"), server)
    }

    fn default_chat_body(protocol: ProviderProtocol) -> Value {
        match protocol {
            ProviderProtocol::OpenAi => serde_json::json!({
                "model": "fixture-model",
                "messages": [{"role": "user", "content": "hello"}],
                "stream": true,
                "stream_options": {"include_usage": true},
            }),
            ProviderProtocol::OpenAiResponses => serde_json::json!({
                "model": "fixture-model",
                "input": [{"role": "user", "content": [{"type": "input_text", "text": "hello"}]}],
                "stream": true,
            }),
            ProviderProtocol::Anthropic => serde_json::json!({
                "model": "fixture-model",
                "messages": [{"role": "user", "content": [{"type": "text", "text": "hello"}]}],
                "stream": true,
                "max_tokens": 8192,
            }),
            ProviderProtocol::Gemini => serde_json::json!({
                "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
            }),
        }
    }

    #[tokio::test]
    async fn responses_storage_is_disabled_only_when_opted_in() {
        let protocol = ProviderProtocol::OpenAiResponses;
        let sse = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"fixture reply\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
        );
        for disable_storage in [false, true] {
            let (base, server) = capture_chat_body("/v1/responses", "text/event-stream", sse).await;
            let client = fixture_client(base, protocol);
            let mut expected = default_chat_body(protocol);
            let client = if disable_storage {
                expected["store"] = Value::Bool(false);
                client.with_responses_storage_disabled()
            } else {
                client
            };
            let events = client
                .stream_chat(
                    "fixture-model".into(),
                    vec![ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        ..Default::default()
                    }],
                )
                .await
                .unwrap()
                .collect::<Vec<_>>()
                .await
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                events,
                [
                    ProviderEvent::Text("fixture reply".into()),
                    ProviderEvent::FinishMetadata(serde_json::json!({"status": "completed"})),
                    ProviderEvent::Finish(FinishReason::Stop),
                    ProviderEvent::Done,
                ]
            );
            assert_eq!(server.await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn default_fields_remain_usable_with_unchanged_bodies_on_every_entrypoint() {
        for protocol in TEST_PROTOCOLS {
            for entrypoint in [
                ChatEntrypoint::Stream,
                ChatEntrypoint::Options,
                ChatEntrypoint::Protocol,
                ChatEntrypoint::ProtocolOptions,
                ChatEntrypoint::Send,
            ] {
                let (base, server) = chat_body_fixture(protocol, entrypoint).await;
                let client = fixture_client(base, protocol);
                call_fixture_chat(
                    &client,
                    entrypoint,
                    protocol,
                    vec![ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        ..Default::default()
                    }],
                    &RequestOptions::default(),
                )
                .await
                .unwrap();
                let expected = if entrypoint == ChatEntrypoint::Send {
                    serde_json::json!({
                        "model": "fixture-model",
                        "messages": [{"role": "user", "content": "hello"}],
                        "stream": false,
                    })
                } else {
                    default_chat_body(protocol)
                };
                assert_eq!(
                    server.await.unwrap(),
                    expected,
                    "{entrypoint:?}/{protocol:?}"
                );
            }
        }
    }

    async fn assert_options_refused_before_http(
        protocol: ProviderProtocol,
        entrypoint: ChatEntrypoint,
        options: RequestOptions,
    ) {
        // An unaccepted loopback listener detects even a connection attempt.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let client = fixture_client(base_url, protocol);
        let result = timeout(
            Duration::from_secs(2),
            call_fixture_chat(
                &client,
                entrypoint,
                protocol,
                vec![ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                    ..Default::default()
                }],
                &options,
            ),
        )
        .await;
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "{entrypoint:?}/{protocol:?} attempted HTTP"
        );
        let error = result
            .expect("option validation must finish before transport")
            .expect_err("unsupported options must be refused");
        assert!(
            matches!(error, ProviderError::Configuration(_)),
            "{error:?}"
        );
        assert_eq!(error.retry_class(), None);
        let display = error.to_string();
        assert!(
            !display.contains("fixture-key") && !display.contains("hello"),
            "{display}"
        );
    }

    #[tokio::test]
    async fn openai_chat_output_budgets_are_refused_before_http() {
        for entrypoint in [ChatEntrypoint::Options, ChatEntrypoint::ProtocolOptions] {
            assert_options_refused_before_http(
                ProviderProtocol::OpenAi,
                entrypoint,
                RequestOptions {
                    tools: Vec::new(),
                    max_output_tokens: Some(64),
                    reasoning: None,
                },
            )
            .await;
        }
    }

    #[tokio::test]
    async fn zero_output_budget_is_refused_on_every_protocol() {
        for protocol in TEST_PROTOCOLS {
            assert_options_refused_before_http(
                protocol,
                ChatEntrypoint::ProtocolOptions,
                RequestOptions {
                    tools: Vec::new(),
                    max_output_tokens: Some(0),
                    reasoning: None,
                },
            )
            .await;
        }
    }

    #[tokio::test]
    async fn responses_tool_schemas_are_refused_before_http() {
        assert_options_refused_before_http(
            ProviderProtocol::OpenAiResponses,
            ChatEntrypoint::ProtocolOptions,
            RequestOptions {
                tools: vec![ToolSchema {
                    name: "read_paths".into(),
                    description: "Read paths".into(),
                    input_schema: serde_json::json!({"type": "object", "properties": {}}),
                }],
                max_output_tokens: None,
                reasoning: None,
            },
        )
        .await;
    }
    #[tokio::test]
    async fn supported_tool_schemas_and_output_limits_reach_their_native_wire_shapes() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {"paths": {"type": "array", "items": {"type": "string"}}},
            "required": ["paths"],
            "additionalProperties": false,
        });
        // Exceed a fixture read buffer to exercise complete request capture.
        let description = "Read the selected paths. ".repeat(100);
        let tools = vec![ToolSchema {
            name: "read_paths".into(),
            description: description.clone(),
            input_schema: schema.clone(),
        }];
        let cases = [
            (
                ProviderProtocol::OpenAi,
                RequestOptions {
                    tools: tools.clone(),
                    max_output_tokens: None,
                    reasoning: None,
                },
            ),
            (
                ProviderProtocol::Anthropic,
                RequestOptions {
                    tools: tools.clone(),
                    max_output_tokens: Some(321),
                    reasoning: None,
                },
            ),
            (
                ProviderProtocol::OpenAiResponses,
                RequestOptions {
                    tools: Vec::new(),
                    max_output_tokens: Some(321),
                    reasoning: None,
                },
            ),
            (
                ProviderProtocol::Gemini,
                RequestOptions {
                    tools: tools.clone(),
                    max_output_tokens: Some(321),
                    reasoning: None,
                },
            ),
        ];
        for (protocol, options) in cases {
            for entrypoint in [ChatEntrypoint::Options, ChatEntrypoint::ProtocolOptions] {
                let (base, server) = chat_body_fixture(protocol, entrypoint).await;
                let client = fixture_client(base, protocol);
                call_fixture_chat(
                    &client,
                    entrypoint,
                    protocol,
                    vec![ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        ..Default::default()
                    }],
                    &options,
                )
                .await
                .unwrap();
                let mut expected = default_chat_body(protocol);
                match protocol {
                    ProviderProtocol::OpenAi => {
                        expected["tools"] = serde_json::json!([{
                            "type": "function",
                            "function": {
                                "name": "read_paths", "description": description, "parameters": schema,
                            },
                        }]);
                    }
                    ProviderProtocol::OpenAiResponses => {
                        expected["max_output_tokens"] = serde_json::json!(321);
                    }
                    ProviderProtocol::Anthropic => {
                        expected["tools"] = serde_json::json!([{
                            "name": "read_paths", "description": description, "input_schema": schema,
                        }]);
                        expected["max_tokens"] = serde_json::json!(321);
                    }
                    ProviderProtocol::Gemini => {
                        expected["tools"] = serde_json::json!([{"functionDeclarations": [{
                            "name": "read_paths", "description": description,
                            "parametersJsonSchema": schema,
                        }]}]);
                        expected["generationConfig"]["maxOutputTokens"] = serde_json::json!(321);
                    }
                }
                assert_eq!(
                    server.await.unwrap(),
                    expected,
                    "{entrypoint:?}/{protocol:?}"
                );
            }
        }
    }

    /// CAP-10 Phase A: opt-in reasoning effort must reach the Responses wire
    /// as `reasoning.effort`, with the rest of the body unchanged.
    #[tokio::test]
    async fn reasoning_effort_reaches_the_responses_wire() {
        for (effort, wire) in [
            (ReasoningEffort::Low, "low"),
            (ReasoningEffort::Medium, "medium"),
            (ReasoningEffort::High, "high"),
        ] {
            for entrypoint in [ChatEntrypoint::Options, ChatEntrypoint::ProtocolOptions] {
                let (base, server) =
                    chat_body_fixture(ProviderProtocol::OpenAiResponses, entrypoint).await;
                let client = fixture_client(base, ProviderProtocol::OpenAiResponses);
                let options = RequestOptions {
                    reasoning: Some(ReasoningConfig::Effort(effort)),
                    ..Default::default()
                };
                call_fixture_chat(
                    &client,
                    entrypoint,
                    ProviderProtocol::OpenAiResponses,
                    vec![ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        ..Default::default()
                    }],
                    &options,
                )
                .await
                .unwrap();
                let mut expected = default_chat_body(ProviderProtocol::OpenAiResponses);
                expected["reasoning"] = serde_json::json!({"effort": wire});
                assert_eq!(server.await.unwrap(), expected, "{entrypoint:?}/{effort:?}");
            }
        }
    }

    /// CAP-10 Phase A: a thinking-token budget must reach the Anthropic wire
    /// as the legacy `thinking` object, within the verified API bounds
    /// (minimum 1024, strictly below max_tokens including the 8192 default).
    #[tokio::test]
    async fn reasoning_budget_reaches_the_anthropic_thinking_wire() {
        let cases = [
            (1024u64, None, 8192u64),
            (4096, None, 8192),
            (8191, None, 8192),
            (16384, Some(32768), 32768),
        ];
        for (budget, max_output_tokens, expected_max_tokens) in cases {
            for entrypoint in [ChatEntrypoint::Options, ChatEntrypoint::ProtocolOptions] {
                let (base, server) =
                    chat_body_fixture(ProviderProtocol::Anthropic, entrypoint).await;
                let client = fixture_client(base, ProviderProtocol::Anthropic);
                let options = RequestOptions {
                    max_output_tokens,
                    reasoning: Some(ReasoningConfig::BudgetTokens(budget)),
                    ..Default::default()
                };
                call_fixture_chat(
                    &client,
                    entrypoint,
                    ProviderProtocol::Anthropic,
                    vec![ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        ..Default::default()
                    }],
                    &options,
                )
                .await
                .unwrap();
                let mut expected = default_chat_body(ProviderProtocol::Anthropic);
                expected["max_tokens"] = serde_json::json!(expected_max_tokens);
                expected["thinking"] =
                    serde_json::json!({"type": "enabled", "budget_tokens": budget});
                assert_eq!(
                    server.await.unwrap(),
                    expected,
                    "{entrypoint:?}/budget={budget}"
                );
            }
        }
    }

    /// CAP-10 Phase A: effort on Anthropic must request adaptive thinking plus
    /// `output_config.effort` (the verified current-model shape; legacy
    /// `budget_tokens` is rejected by current Claude models).
    #[tokio::test]
    async fn reasoning_effort_reaches_the_anthropic_adaptive_wire() {
        for (effort, wire) in [
            (ReasoningEffort::Low, "low"),
            (ReasoningEffort::Medium, "medium"),
            (ReasoningEffort::High, "high"),
        ] {
            for entrypoint in [ChatEntrypoint::Options, ChatEntrypoint::ProtocolOptions] {
                let (base, server) =
                    chat_body_fixture(ProviderProtocol::Anthropic, entrypoint).await;
                let client = fixture_client(base, ProviderProtocol::Anthropic);
                let options = RequestOptions {
                    reasoning: Some(ReasoningConfig::Effort(effort)),
                    ..Default::default()
                };
                call_fixture_chat(
                    &client,
                    entrypoint,
                    ProviderProtocol::Anthropic,
                    vec![ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        ..Default::default()
                    }],
                    &options,
                )
                .await
                .unwrap();
                let mut expected = default_chat_body(ProviderProtocol::Anthropic);
                expected["thinking"] = adaptive_thinking();
                expected["output_config"] = serde_json::json!({"effort": wire});
                assert_eq!(server.await.unwrap(), expected, "{entrypoint:?}/{effort:?}");
            }
        }
    }

    /// CAP-10 Phase A: a thinking-token budget must reach the Gemini wire as
    /// `generationConfig.thinkingConfig.thinkingBudget`, leaving the output
    /// budget untouched.
    #[tokio::test]
    async fn reasoning_budget_reaches_the_gemini_thinking_config_wire() {
        for entrypoint in [ChatEntrypoint::Options, ChatEntrypoint::ProtocolOptions] {
            let (base, server) = chat_body_fixture(ProviderProtocol::Gemini, entrypoint).await;
            let client = fixture_client(base, ProviderProtocol::Gemini);
            let options = RequestOptions {
                reasoning: Some(ReasoningConfig::BudgetTokens(2048)),
                ..Default::default()
            };
            call_fixture_chat(
                &client,
                entrypoint,
                ProviderProtocol::Gemini,
                vec![ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                    ..Default::default()
                }],
                &options,
            )
            .await
            .unwrap();
            let mut expected = default_chat_body(ProviderProtocol::Gemini);
            expected["generationConfig"]["thinkingConfig"] =
                serde_json::json!({"thinkingBudget": 2048});
            assert_eq!(server.await.unwrap(), expected, "{entrypoint:?}");
        }
    }

    /// CAP-10 Phase A: the default `None` must leave every route's request
    /// body byte-identical to the pre-reasoning shape — no reasoning,
    /// thinking, output_config, or thinkingConfig keys anywhere.
    #[tokio::test]
    async fn default_reasoning_none_leaves_every_route_body_unchanged() {
        assert_eq!(RequestOptions::default().reasoning, None);
        for protocol in TEST_PROTOCOLS {
            for entrypoint in [ChatEntrypoint::Options, ChatEntrypoint::ProtocolOptions] {
                let (base, server) = chat_body_fixture(protocol, entrypoint).await;
                let client = fixture_client(base, protocol);
                call_fixture_chat(
                    &client,
                    entrypoint,
                    protocol,
                    vec![ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        ..Default::default()
                    }],
                    &RequestOptions::default(),
                )
                .await
                .unwrap();
                let body = server.await.unwrap();
                assert_eq!(
                    body,
                    default_chat_body(protocol),
                    "{entrypoint:?}/{protocol:?}"
                );
                assert!(
                    body.get("reasoning").is_none(),
                    "{entrypoint:?}/{protocol:?}"
                );
                assert!(
                    body.get("thinking").is_none(),
                    "{entrypoint:?}/{protocol:?}"
                );
                assert!(
                    body.get("output_config").is_none(),
                    "{entrypoint:?}/{protocol:?}"
                );
                if let Some(generation) = body.get("generationConfig") {
                    assert!(
                        generation.get("thinkingConfig").is_none(),
                        "{entrypoint:?}/{protocol:?}"
                    );
                }
            }
        }
    }

    /// CAP-10 Phase A: the OpenAI Chat route's reasoning dialect is unqualified
    /// (the same policy as its output-budget refusal), so every reasoning
    /// variant must be refused before any HTTP attempt.
    #[tokio::test]
    async fn openai_chat_reasoning_is_refused_before_http() {
        for entrypoint in [ChatEntrypoint::Options, ChatEntrypoint::ProtocolOptions] {
            for reasoning in [
                ReasoningConfig::Effort(ReasoningEffort::High),
                ReasoningConfig::BudgetTokens(4096),
            ] {
                assert_options_refused_before_http(
                    ProviderProtocol::OpenAi,
                    entrypoint,
                    RequestOptions {
                        reasoning: Some(reasoning),
                        ..Default::default()
                    },
                )
                .await;
            }
        }
    }

    /// CAP-10 Phase A: variants without a verified wire field on the route
    /// (Responses token budgets, Gemini effort) must be refused fail-closed.
    #[tokio::test]
    async fn unverified_reasoning_variants_are_refused_before_http() {
        assert_options_refused_before_http(
            ProviderProtocol::OpenAiResponses,
            ChatEntrypoint::ProtocolOptions,
            RequestOptions {
                reasoning: Some(ReasoningConfig::BudgetTokens(4096)),
                ..Default::default()
            },
        )
        .await;
        assert_options_refused_before_http(
            ProviderProtocol::Gemini,
            ChatEntrypoint::ProtocolOptions,
            RequestOptions {
                reasoning: Some(ReasoningConfig::Effort(ReasoningEffort::High)),
                ..Default::default()
            },
        )
        .await;
    }

    /// CAP-10 Phase A: a zero thinking budget is meaningless on every route
    /// and must be refused, mirroring the zero output-budget rule.
    #[tokio::test]
    async fn zero_reasoning_budget_is_refused_on_every_protocol() {
        for protocol in TEST_PROTOCOLS {
            assert_options_refused_before_http(
                protocol,
                ChatEntrypoint::ProtocolOptions,
                RequestOptions {
                    reasoning: Some(ReasoningConfig::BudgetTokens(0)),
                    ..Default::default()
                },
            )
            .await;
        }
    }

    /// CAP-10 Phase A: Anthropic's verified thinking-budget bounds (minimum
    /// 1024, strictly below max_tokens) are enforced before transport rather
    /// than spent as a guaranteed HTTP 400.
    #[tokio::test]
    async fn anthropic_reasoning_budget_bounds_are_refused_before_http() {
        for reasoning in [
            // Below the verified 1024 minimum.
            ReasoningConfig::BudgetTokens(1023),
            // Equal to the adapter's default max_tokens (8192).
            ReasoningConfig::BudgetTokens(8192),
            // Above the default max_tokens.
            ReasoningConfig::BudgetTokens(16384),
        ] {
            assert_options_refused_before_http(
                ProviderProtocol::Anthropic,
                ChatEntrypoint::ProtocolOptions,
                RequestOptions {
                    reasoning: Some(reasoning),
                    ..Default::default()
                },
            )
            .await;
        }
        for budget in [16384u64, 20000] {
            assert_options_refused_before_http(
                ProviderProtocol::Anthropic,
                ChatEntrypoint::ProtocolOptions,
                RequestOptions {
                    max_output_tokens: Some(16384),
                    reasoning: Some(ReasoningConfig::BudgetTokens(budget)),
                    ..Default::default()
                },
            )
            .await;
        }
    }

    #[test]
    fn only_a_verified_context_review_gets_the_small_chat_budget() {
        let url = "https://api.experientiallabs.ai/v1/chat/completions";
        let model = "deepseek-v4.1-flash-1214-uncensored";
        let plain = RequestOptions::default();
        let tools = RequestOptions {
            tools: vec![ToolSchema {
                name: "read".to_owned(),
                ..Default::default()
            }],
            ..Default::default()
        };
        use RequestPurpose::{ContextReview, Task};
        for (purpose, endpoint, slug, options, enabled) in [
            (ContextReview, url, model, &plain, true),
            (Task, url, model, &plain, false),
            (ContextReview, url, model, &tools, false),
            (
                ContextReview,
                url,
                "deepseek-v4.1-flash-uncensored",
                &plain,
                false,
            ),
            (
                ContextReview,
                "https://example.com/v1/chat/completions",
                model,
                &plain,
                false,
            ),
            (
                ContextReview,
                "https://api.experientiallabs.ai/other/v1/chat/completions",
                model,
                &plain,
                false,
            ),
        ] {
            let body = ChatRequest {
                model: slug,
                messages: vec![],
                stream: true,
                stream_options: None,
                tools: vec![],
                reasoning_split: None,
                review: purpose.review_limits(endpoint, slug, options),
                reasoning: Map::new(),
            };
            let mut expected = serde_json::json!({"model":slug,"messages":[],"stream":true});
            if enabled {
                expected["max_tokens"] = Value::from(1200);
                expected["reasoning_effort"] = Value::from("none");
            }
            assert_eq!(serde_json::to_value(body).unwrap(), expected);
        }
    }

    /// CAP-10 engine adoption: the verified allowlist binds each documented
    /// reasoning-capable model to peak effort on its verified route.
    #[test]
    fn verified_peak_reasoning_binds_verified_models_to_high_effort() {
        for model in [
            "claude-fable-5-1",
            "claude-mythos-5-1",
            "claude-fable-5",
            "claude-mythos-5",
            "claude-opus-5-5",
            "claude-opus-5",
            "claude-opus-4-8",
            "claude-opus-4-7",
            "claude-opus-4-6",
            "claude-sonnet-5-5",
            "claude-sonnet-5",
            "claude-sonnet-4-6",
            "claude-haiku-5-5",
        ] {
            assert_eq!(
                verified_peak_reasoning(ProviderProtocol::Anthropic, model),
                Some(ReasoningConfig::Effort(ReasoningEffort::High)),
                "{model}"
            );
        }
        for model in ["gpt-6-astra", "gpt-6.1-sol"] {
            assert_eq!(
                verified_peak_reasoning(ProviderProtocol::OpenAiResponses, model),
                Some(ReasoningConfig::Effort(ReasoningEffort::High)),
                "{model}"
            );
        }
    }

    /// CAP-10 engine adoption: unknown or unverified models stay unset on every
    /// route, and routes without a verified reasoning surface stay unset for
    /// every model — the mapping never guesses from a prefix.
    #[test]
    fn verified_peak_reasoning_leaves_unverified_models_and_routes_unset() {
        for protocol in [ProviderProtocol::OpenAi, ProviderProtocol::Gemini] {
            for model in [
                "claude-opus-5-5",
                "gpt-6-astra",
                "gpt-6.1-sol",
                "gemini-3.8-flash-antigravity",
                "gemini-2.5-pro",
                "test-model",
            ] {
                assert_eq!(
                    verified_peak_reasoning(protocol, model),
                    None,
                    "{protocol:?} {model}"
                );
            }
        }
        for model in [
            // Legacy budget models: peak budget needs output-budget planning.
            "claude-haiku-4-5",
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-5",
            "claude-sonnet-4-5-20250929",
            // Pre-4.6 thinking shape; adaptive effort is not verified here.
            "claude-opus-4-5",
            "claude-opus-4-5-20251101",
            // Retired, unknown, and platform/snapshot variants stay unset.
            "claude-3-5-sonnet-20241022",
            "claude-unknown-9",
            "claude-opus-5-5-20260401",
            "anthropic.claude-opus-5-5",
            "claude-opus-5-5@20260401",
            "test-model",
            "",
        ] {
            assert_eq!(
                verified_peak_reasoning(ProviderProtocol::Anthropic, model),
                None,
                "{model}"
            );
        }
        for model in [
            // Reasoning models whose per-model effort subset is not yet
            // model-page-verified in this slice.
            "gpt-5.6-terra",
            "gpt-5.6-luna",
            "gpt-5.5",
            "gpt-5.4",
            "o3",
            "o4-mini",
            "gpt-6-astra-2026-04-30",
            "test-model",
            "",
        ] {
            assert_eq!(
                verified_peak_reasoning(ProviderProtocol::OpenAiResponses, model),
                None,
                "{model}"
            );
        }
        for model in [
            "gemini-3.8-flash-antigravity",
            "gemini-3.8-flash",
            "gemini-4-argon",
            "gemini-2.5-flash",
            "gemini-2.5-pro",
        ] {
            assert_eq!(
                verified_peak_reasoning(ProviderProtocol::Gemini, model),
                None,
                "{model}"
            );
        }
    }

    /// CAP-10 Phase A: request-side reasoning must NOT unlock the staged
    /// replay refusal. Message-level reasoning/signature/media stay refused
    /// before transport, with the unchanged refusal text, even when the turn
    /// legitimately requests reasoning effort.
    #[tokio::test]
    async fn request_reasoning_does_not_unlock_staged_replay() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        for protocol in TEST_PROTOCOLS {
            let client = fixture_client(base_url.clone(), protocol);
            for (capability, refusal) in [
                (
                    "reasoning",
                    "prior reasoning is unsupported without a bound provider artifact",
                ),
                (
                    "reasoning_signature",
                    "reasoning_signature is unsupported without an issuer-bound artifact",
                ),
                (
                    "media",
                    "media attachments are unsupported in provider requests",
                ),
            ] {
                let mut message = ChatMessage {
                    role: "assistant".into(),
                    content: STAGED_INPUT_SENTINEL.into(),
                    ..Default::default()
                };
                match capability {
                    "reasoning" => message.reasoning = Some(STAGED_INPUT_SENTINEL.into()),
                    "reasoning_signature" => {
                        message.reasoning_signature = Some(STAGED_INPUT_SENTINEL.into());
                    }
                    "media" => {
                        message.media = Some(vec![MediaPart {
                            media_type: "image/png".into(),
                            data: STAGED_INPUT_SENTINEL.into(),
                        }]);
                    }
                    _ => unreachable!(),
                }
                let options = RequestOptions {
                    reasoning: Some(ReasoningConfig::Effort(ReasoningEffort::High)),
                    ..Default::default()
                };
                let result = timeout(
                    Duration::from_secs(2),
                    client.stream_chat_with_protocol_options(
                        protocol,
                        "fixture-model".into(),
                        vec![message],
                        &options,
                    ),
                )
                .await;
                assert!(
                    matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                    "{protocol:?}/{capability} attempted HTTP"
                );
                let error = result
                    .expect("staged validation must finish before transport")
                    .err()
                    .expect("staged fields must stay refused with request reasoning set");
                assert!(
                    matches!(error, ProviderError::Configuration(_)),
                    "{error:?}"
                );
                assert_eq!(error.retry_class(), None);
                let display = error.to_string();
                assert!(
                    display.contains(refusal),
                    "{protocol:?}/{capability}: {display}"
                );
                assert!(!display.contains(STAGED_INPUT_SENTINEL), "{display}");
            }
        }
    }

    /// CAP-10 Phase A: refusal messages must name the reasoning option and the
    /// violated bound without echoing request content or credentials.
    #[tokio::test]
    async fn reasoning_refusal_messages_name_the_unsupported_option() {
        let cases = [
            (
                ProviderProtocol::OpenAi,
                RequestOptions {
                    reasoning: Some(ReasoningConfig::Effort(ReasoningEffort::High)),
                    ..Default::default()
                },
                "reasoning",
            ),
            (
                ProviderProtocol::OpenAiResponses,
                RequestOptions {
                    reasoning: Some(ReasoningConfig::BudgetTokens(4096)),
                    ..Default::default()
                },
                "reasoning",
            ),
            (
                ProviderProtocol::Gemini,
                RequestOptions {
                    reasoning: Some(ReasoningConfig::Effort(ReasoningEffort::High)),
                    ..Default::default()
                },
                "reasoning",
            ),
            (
                ProviderProtocol::Anthropic,
                RequestOptions {
                    reasoning: Some(ReasoningConfig::BudgetTokens(0)),
                    ..Default::default()
                },
                "reasoning",
            ),
            (
                ProviderProtocol::Anthropic,
                RequestOptions {
                    reasoning: Some(ReasoningConfig::BudgetTokens(512)),
                    ..Default::default()
                },
                "1024",
            ),
            (
                ProviderProtocol::Anthropic,
                RequestOptions {
                    reasoning: Some(ReasoningConfig::BudgetTokens(8192)),
                    ..Default::default()
                },
                "max_tokens",
            ),
        ];
        for (protocol, options, expected) in cases {
            let client = fixture_client("http://127.0.0.1:1".into(), protocol);
            let error = client
                .stream_chat_with_protocol_options(
                    protocol,
                    "fixture-model".into(),
                    vec![ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        ..Default::default()
                    }],
                    &options,
                )
                .await
                .err()
                .expect("unsupported reasoning must be refused");
            assert!(
                matches!(error, ProviderError::Configuration(_)),
                "{protocol:?}: {error:?}"
            );
            assert_eq!(error.retry_class(), None);
            let display = error.to_string();
            assert!(display.contains(expected), "{protocol:?}: {display}");
            assert!(!display.contains("fixture-key"), "{display}");
            assert!(!display.contains("hello"), "{display}");
        }
    }

    /// Unusable endpoints must fail fast with a readable, non-retryable
    /// configuration error naming the setting to fix — never the opaque
    /// "provider transport error: builder error" retried three times that the
    /// user hit live. Credentials in the URL or key must never surface.
    #[tokio::test]
    async fn unusable_endpoints_fail_fast_as_configuration_errors() {
        // Endpoint unset: the live failure the user hit.
        let client = ProviderClient::with_protocol("", "dummy-key", ProviderProtocol::OpenAi);
        let error = client
            .stream_chat("fixture-model".into(), Vec::new())
            .await
            .err()
            .expect("an unset endpoint must fail before any request is sent");
        assert!(
            matches!(error, ProviderError::Configuration(_)),
            "{error:?}"
        );
        assert_eq!(
            error.retry_class(),
            None,
            "a deterministic configuration fault must not consume the retry budget"
        );
        let text = error.to_string();
        assert!(text.contains("provider configuration error"), "{text}");
        assert!(text.contains("KEPIK_BASE_URL"), "{text}");
        assert!(
            !text.contains("dummy-key"),
            "credentials must never reach the surfaced error: {text}"
        );
        assert!(!text.contains("after 3 retries"), "{text}");

        // A relative URL is not a valid absolute endpoint.
        let client = ProviderClient::with_protocol("/v1/chat", "", ProviderProtocol::OpenAi);
        let error = client
            .stream_chat("fixture-model".into(), Vec::new())
            .await
            .err()
            .expect("a relative endpoint must fail");
        let text = error.to_string();
        assert!(text.contains("not a valid URL"), "{text}");

        // A non-http scheme is refused.
        let client =
            ProviderClient::with_protocol("ftp://example.invalid", "", ProviderProtocol::OpenAi);
        let error = client
            .stream_chat("fixture-model".into(), Vec::new())
            .await
            .err()
            .expect("a non-http endpoint must fail");
        let text = error.to_string();
        assert!(text.contains("must use http or https"), "{text}");

        // Credentials embedded in the URL: refused, secret never surfaces.
        let client = ProviderClient::with_protocol(
            "http://user:url-password@127.0.0.1:1",
            "",
            ProviderProtocol::OpenAi,
        );
        let error = client
            .stream_chat("fixture-model".into(), Vec::new())
            .await
            .err()
            .expect("a credentialed URL must be refused");
        assert!(
            matches!(error, ProviderError::Configuration(_)),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(text.contains("must not embed credentials"), "{text}");
        assert!(!text.contains("url-password"), "{text}");

        // An API key with a control byte: refused without echoing the key.
        let client = ProviderClient::with_protocol(
            "http://127.0.0.1:1",
            "bad\nkey",
            ProviderProtocol::OpenAi,
        );
        let error = client
            .stream_chat("fixture-model".into(), Vec::new())
            .await
            .err()
            .expect("a control-bearing key must be refused");
        assert!(
            matches!(error, ProviderError::Configuration(_)),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(text.contains("control characters"), "{text}");
        assert!(!text.contains("bad"), "{text}");
    }

    /// Endpoint validation must not over-reject: a well-formed endpoint that
    /// simply refuses connections keeps the existing retryable transport
    /// classification.
    #[tokio::test]
    async fn unreachable_but_valid_endpoint_stays_a_retryable_transport_error() {
        let client =
            ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::OpenAi);
        let error = client
            .stream_chat("fixture-model".into(), Vec::new())
            .await
            .err()
            .expect("a closed port must fail");
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        assert_eq!(
            error.retry_class(),
            Some(crate::engine::resilience::RetryClass::Transport)
        );
    }

    /// Transport errors on a valid turn must never surface a credentialed
    /// base URL: the canonical `ProviderError::transport` constructor strips
    /// the URL even when credentials hide in a query string rather than
    /// userinfo.
    #[tokio::test]
    async fn transport_errors_never_surface_credentialed_urls() {
        let client = ProviderClient::with_protocol(
            "http://127.0.0.1:1/v1?token=url-secret",
            "",
            ProviderProtocol::OpenAi,
        );
        let error = client
            .stream_chat("fixture-model".into(), Vec::new())
            .await
            .err()
            .expect("a closed port must fail");
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        let text = error.to_string();
        assert!(!text.contains("url-secret"), "{text}");
        assert!(!text.contains("for url ("), "{text}");
    }

    #[test]
    fn parses_text_usage_finish_and_done() {
        let mut decoder = SseDecoder::default();
        let events = decoder
            .feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"choices\":[{\"finish_reason\":\"stop\",\"delta\":{}}],\"usage\":{\"total_tokens\":3}}\n\ndata: [DONE]\n\n")
            .unwrap();
        assert!(events.contains(&ProviderEvent::Text("hi".into())));
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::Stop)));
        assert!(decoder.complete);
        assert!(!events.contains(&ProviderEvent::Done));
        assert!(events
            .iter()
            .any(|event| matches!(event, ProviderEvent::Usage(_))));
    }

    #[test]
    fn openai_ignores_frames_after_done_at_every_chunk_boundary() {
        let through_done = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"answer [DONE]\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":3}}\n\n",
            "data: [DONE]\n\n",
        );
        let suffix = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":99}}\n\n",
            "data: [DONE]\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"late EOF\"}}]}",
        );
        let body = [through_done, suffix].concat();
        for split in 0..=body.len() {
            let (first, rest) = body.as_bytes().split_at(split);
            let mut decoder = SseDecoder::default();
            let mut events = decoder.feed(first).unwrap();
            assert_eq!(
                decoder.complete,
                split >= through_done.len(),
                "split {split}"
            );
            events.extend(decoder.feed(rest).unwrap());
            assert!(decoder.complete, "split {split}");
            assert!(decoder.finish().unwrap().is_empty(), "split {split}");
            assert!(
                matches!(
                    events.as_slice(),
                    [
                        ProviderEvent::Text(text),
                        ProviderEvent::FinishMetadata(_),
                        ProviderEvent::Finish(FinishReason::Stop),
                        ProviderEvent::Usage(usage),
                    ] if text == "answer [DONE]" && usage.total_tokens == Some(3)
                ),
                "split {split}: {events:?}"
            );
        }
    }

    #[test]
    fn context_usage_validates_each_protocols_raw_input_key() {
        use serde_json::json;

        for (protocol, key) in [
            (ProviderProtocol::OpenAi, "prompt_tokens"),
            (ProviderProtocol::OpenAiResponses, "input_tokens"),
            (ProviderProtocol::Anthropic, "input_tokens"),
            (ProviderProtocol::Gemini, "promptTokenCount"),
        ] {
            // Exercise each decoder's existing Usage emission independently of
            // which frames the HTTP stream forwards (Responses emits on completion).
            let decode = |raw: Value, prompt_tokens| {
                let frame = match protocol {
                    ProviderProtocol::OpenAi => json!({"choices":[],"usage":raw}),
                    ProviderProtocol::OpenAiResponses => json!({
                        "type":"response.completed", "response":{"status":"completed","usage":raw}
                    }),
                    ProviderProtocol::Anthropic => {
                        json!({"type":"message_start","message":{"usage":raw}})
                    }
                    ProviderProtocol::Gemini => json!({"usageMetadata":raw}),
                };
                let sse = format!("data: {frame}\n\n");
                let events = match protocol {
                    ProviderProtocol::OpenAi => SseDecoder::default().feed(sse.as_bytes()),
                    ProviderProtocol::OpenAiResponses => {
                        ResponsesSseDecoder::default().feed(sse.as_bytes())
                    }
                    ProviderProtocol::Anthropic => {
                        AnthropicSseDecoder::default().feed(sse.as_bytes())
                    }
                    ProviderProtocol::Gemini => GeminiSseDecoder::default().feed(sse.as_bytes()),
                }
                .unwrap();
                let legacy: Vec<_> = events
                    .into_iter()
                    .filter_map(|event| match event {
                        ProviderEvent::Usage(sample) => Some(sample),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    legacy,
                    [Usage {
                        prompt_tokens,
                        completion_tokens: None,
                        total_tokens: None,
                        raw,
                    }],
                    "{protocol:?} legacy usage"
                );
                legacy.into_iter().next().unwrap()
            };

            let initial = decode(json!({(key):50}), Some(50));
            let no_update = [decode(json!({}), None), decode(json!({(key):null}), None)];
            let repair = decode(json!({(key):0}), Some(0));
            for malformed in [json!(-1), json!(1.0), json!("1"), json!(true), json!([])] {
                let mut context = RequestContextUsage::default();
                context.absorb(protocol, &initial);
                for sample in &no_update {
                    context.absorb(protocol, sample);
                    assert_eq!(
                        context.observation().map(|usage| usage.input_tokens),
                        Some(50)
                    );
                }

                let invalid = decode(json!({(key):malformed}), None);
                context.absorb(protocol, &invalid);
                assert_eq!(context.observation(), None, "{protocol:?}: {malformed}");
                for sample in &no_update {
                    context.absorb(protocol, sample);
                    assert_eq!(context.observation(), None, "{protocol:?}: {malformed}");
                }

                context.absorb(protocol, &repair);
                assert_eq!(
                    context.observation().map(|usage| usage.input_tokens),
                    Some(0)
                );
            }
        }
    }

    #[test]
    fn openai_assembler_filters_nonzero_choices_and_preserves_reasoning_deltas() {
        let mut assembler = OpenAiAssembler::default();
        let ignored = assembler.consume(&serde_json::json!({
            "choices": [{"index": 1, "delta": {"content": "wrong"}}]
        }));
        assert!(ignored.is_empty());
        let events = assembler.consume(&serde_json::json!({
            "choices": [{"index": 0, "delta": {
                "reasoning_content": "thinking",
                "reasoning_signature": "sig"
            }}]
        }));
        assert!(events.iter().any(|event| {
            matches!(event, ProviderEvent::Thinking { text, signature: Some(signature), summary: false } if text == "thinking" && signature == "sig")
        }));
        let usage_only = assembler.consume(&serde_json::json!({
            "choices": [],
            "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}
        }));
        assert!(usage_only.iter().any(
            |event| matches!(event, ProviderEvent::Usage(usage) if usage.total_tokens == Some(3))
        ));
        assert!(!usage_only
            .iter()
            .any(|event| matches!(event, ProviderEvent::Text(_) | ProviderEvent::ToolCall(_))));
    }

    #[test]
    fn eof_without_done_or_finish_is_incomplete() {
        let mut decoder = SseDecoder::default();
        let events = decoder
            .feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n")
            .unwrap();
        assert!(events.contains(&ProviderEvent::Text("partial".into())));
        assert!(!decoder.complete);
        assert!(decoder.finish().unwrap().is_empty());
    }

    #[test]
    fn assembles_split_tool_call_and_rejects_non_object_arguments() {
        let mut assembler = OpenAiAssembler::default();
        assembler.consume(&serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0,
                "id": "c1",
                "function": {"name": "read", "arguments": Value::String(r#"{"path":"a"#.into())}
            }]}}]
        }));
        let events = assembler.consume(&serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0,
                "function": {"arguments": Value::String(r#""}"#.into())}
            }]}}]
        }));
        let mut events = events;
        events.extend(assembler.consume(&serde_json::json!({
            "choices": [{"finish_reason": "tool_calls", "delta": {}}]
        })));
        assert!(!events
            .iter()
            .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
        events.extend(assembler.finish_tools());
        let tool = events
            .into_iter()
            .find_map(|event| match event {
                ProviderEvent::ToolCall(call) => Some(call),
                _ => None,
            })
            .unwrap();
        assert_eq!(tool.id, "c1");
        assert_eq!(tool.name, "read");
        assert!(tool.error.is_none());
    }

    #[test]
    fn openai_zero_arg_tool_call_with_empty_arguments_executes() {
        // A zero-argument tool may stream function.arguments "" (or omit argument
        // deltas). The oracle (client.py `raw = slot["args"] or "{}"`) and Rust's
        // own Anthropic path execute such calls with {}; the OpenAI caller must
        // map empty accumulated arguments to "{}" too, not refuse them.
        for arguments in [Value::String(String::new()), Value::Null] {
            let mut assembler = OpenAiAssembler::default();
            assembler.consume(&serde_json::json!({
                "choices": [{"delta": {"tool_calls": [{
                    "index": 0, "id": "c1",
                    "function": {"name": "spawn", "arguments": arguments}
                }]}}]
            }));
            let tool = assembler
                .finish_tools()
                .into_iter()
                .find_map(|event| match event {
                    ProviderEvent::ToolCall(call) => Some(call),
                    _ => None,
                })
                .unwrap();
            assert_eq!(tool.name, "spawn");
            assert_eq!(tool.arguments, serde_json::json!({}));
            assert!(
                tool.error.is_none(),
                "zero-arg OpenAI call must not be refused: {:?}",
                tool.error
            );
        }
    }

    #[test]
    fn responses_zero_arg_tool_call_with_empty_arguments_executes() {
        let mut decoder = ResponsesSseDecoder::default();
        let events = decoder
            .feed(
                b"data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"spawn\"}}\n\ndata: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"fc_1\",\"arguments\":\"\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
            )
            .unwrap();
        let tool = events
            .into_iter()
            .find_map(|event| match event {
                ProviderEvent::ToolCall(call) => Some(call),
                _ => None,
            })
            .unwrap();
        assert_eq!(tool.name, "spawn");
        assert_eq!(tool.arguments, serde_json::json!({}));
        assert!(
            tool.error.is_none(),
            "zero-arg Responses call must not be refused: {:?}",
            tool.error
        );
    }

    #[test]
    fn openai_tool_calls_wait_for_done_even_after_finish() {
        let mut decoder = SseDecoder::default();
        let before_done = decoder
            .feed(
                br#"data: {"choices":[{"delta":{"content":"partial","tool_calls":[{"index":0,"id":"call","function":{"name":"read","arguments":"{\"path\":\"a.txt\"}"}}]}}]}

data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}

"#,
            )
            .unwrap();
        assert!(before_done.contains(&ProviderEvent::Text("partial".into())));
        assert!(before_done.contains(&ProviderEvent::Finish(FinishReason::ToolCalls)));
        assert!(!before_done
            .iter()
            .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
        assert!(!decoder.complete);
        assert!(decoder.finish().unwrap().is_empty());

        // The terminal frame may be split or have no final newline at EOF.
        assert!(decoder.feed(b"data: [DO").unwrap().is_empty());
        assert!(decoder.feed(b"NE]").unwrap().is_empty());
        let after_done = decoder.finish().unwrap();
        assert!(decoder.complete);
        assert_eq!(after_done.len(), 1);
        let ProviderEvent::ToolCall(call) = &after_done[0] else {
            panic!("expected the completed tool call");
        };
        assert_eq!(call.id, "call");
        assert_eq!(call.name, "read");
        assert_eq!(call.arguments, serde_json::json!({"path": "a.txt"}));
        assert!(call.error.is_none());
        assert!(decoder.finish().unwrap().is_empty());
    }

    #[test]
    fn openai_error_after_finish_discards_pending_tools() {
        let mut decoder = SseDecoder::default();
        let events = decoder
            .feed(
                br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call","function":{"name":"read","arguments":"{}"}}]}}]}

data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}

data: {"error":{"message":"upstream failed"}}

data: [DONE]

"#,
            )
            .unwrap();
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::ToolCalls)));
        assert!(events.contains(&ProviderEvent::Error("upstream failed".into())));
        assert!(!events
            .iter()
            .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
        assert!(!decoder.complete);
        assert!(decoder.finish().unwrap().is_empty());
    }

    #[tokio::test]
    async fn openai_http_fixture_withholds_tools_from_incomplete_streams() {
        for (terminal, complete) in [("", false), ("data: [DONE]", true)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0_u8; 4096];
                loop {
                    let read = socket.read(&mut chunk).await.unwrap();
                    assert_ne!(read, 0);
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let body = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":\"partial\",\"tool_calls\":[{{\"index\":0,\"id\":\"call\",\"function\":{{\"name\":\"read\",\"arguments\":\"{{}}\"}}}}]}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n{terminal}"
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            let client = ProviderClient::with_protocol(
                format!("http://{address}"),
                "",
                ProviderProtocol::OpenAi,
            );
            let events = client
                .stream_chat("test-model".into(), vec![])
                .await
                .unwrap()
                .collect::<Vec<_>>()
                .await;
            assert!(events
                .iter()
                .any(|event| matches!(event, Ok(ProviderEvent::Text(text)) if text == "partial")));
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, Ok(ProviderEvent::ToolCall(_))))
                    .count(),
                usize::from(complete)
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, Ok(ProviderEvent::Done)))
                    .count(),
                usize::from(complete)
            );
            if complete {
                assert!(events.iter().all(Result::is_ok));
                assert!(matches!(events.last(), Some(Ok(ProviderEvent::Done))));
            } else {
                assert!(matches!(
                    events.last(),
                    Some(Err(ProviderError::Incomplete(_)))
                ));
            }
            server.await.unwrap();
        }
    }

    #[test]
    fn normalizes_duplicate_and_repaired_tool_arguments() {
        let duplicate = normalize_tool_arguments(r#"{"path":"a"}{"path":"a"}"#);
        assert_eq!(duplicate.0["path"], "a");
        assert!(duplicate.1);
        let repaired = normalize_tool_arguments("{“path”:“a”,}");
        assert_eq!(repaired.0["path"], "a");
        assert!(repaired.1);
        assert!(repaired.2.is_none());
    }

    #[test]
    fn summarizes_html_errors_with_bounds_and_redaction() {
        let body = format!(
            "<html><head><title>Bad gateway</title></head><body>{}</body></html>",
            "x".repeat(10_000)
        );
        let summary = http_diagnostic(&body, "");
        assert!(summary.starts_with("HTML error: Bad gateway"));
        assert!(summary.len() < 4_100);
        assert!(!http_diagnostic("Bearer secret-token", "").contains("secret-token"));
    }

    #[test]
    fn normalizes_v1_suffix() {
        assert_eq!(
            normalize_base_url("http://localhost:9000/v1/"),
            "http://localhost:9000"
        );
        assert_eq!(
            normalize_base_url("http://localhost:9000/"),
            "http://localhost:9000"
        );
    }

    #[test]
    fn parses_responses_text_tool_usage_and_completion() {
        let mut decoder = ResponsesSseDecoder::default();
        let events = decoder
            .feed(
                b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"read\"}}\n\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"delta\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}\n\ndata: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"fc_1\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":2,\"output_tokens\":3,\"total_tokens\":5}}}\n\n",
            )
            .unwrap();
        assert!(events.contains(&ProviderEvent::Text("hi".into())));
        assert!(events
            .iter()
            .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::ToolCalls)));
        assert!(events
            .iter()
            .any(|event| matches!(event, ProviderEvent::Usage(_))));
        assert!(decoder.complete);
    }

    fn response_frame(decoder: &mut ResponsesSseDecoder, frame: Value) -> Vec<ProviderEvent> {
        decoder
            .feed(format!("data: {frame}\n\n").as_bytes())
            .unwrap()
    }

    #[test]
    fn responses_completed_text_collects_only_public_assistant_parts() {
        use serde_json::json;
        let mut decoder = ResponsesSseDecoder::default();
        let hidden = json!({"type":"output_text","text":"private"});
        let items = json!([
            {"type":"reasoning","role":"assistant","content":[hidden],"encrypted_content":"opaque"},
            {"type":"message","role":"developer","content":[hidden]},
            {"type":"message","content":[hidden]},
            {"type":"message","role":"assistant","channel":"analysis","content":[hidden]},
            {"type":"message","role":"assistant","phase":"private","content":[hidden]},
            {"type":"message","role":"assistant","status":"incomplete","content":[hidden]},
            {"type":"message","role":"assistant","phase":"final_answer","status":"completed",
             "content":[
                {"type":"output_text","text":"Hello","annotations":[hidden]},
                {"type":"reasoning_text","text":"private"},
                {"type":"refusal","text":"private"},
                {"type":"output_text","channel":"analysis","text":"private"},
                {"type":"output_text","text":" world."}
             ]}
        ]);
        let events = response_frame(
            &mut decoder,
            json!({
                "type":"response.completed","response":{"status":"completed","output":items}
            }),
        );
        assert_eq!(
            events,
            [
                ProviderEvent::Text("Hello world.".into()),
                ProviderEvent::FinishMetadata(json!({"status":"completed"})),
                ProviderEvent::Finish(FinishReason::Stop),
            ]
        );
        assert!(decoder.finish().unwrap().is_empty());
    }

    #[test]
    fn responses_completed_text_precedes_bound_calls_even_after_a_summary() {
        use serde_json::json;
        let mut decoder = ResponsesSseDecoder {
            replay: Some(ResponseHistory::default()),
            ..Default::default()
        };
        let call =
            json!({"type":"function_call","id":"fc","call_id":"c","name":"read","arguments":"{}"});
        let frames = [
            json!({"type":"response.reasoning_summary_text.delta","delta":"Summary"}),
            json!({"type":"response.output_item.added","output_index":2,"item":call}),
            json!({"type":"response.function_call_arguments.done","item_id":"fc","arguments":"{}"}),
            json!({"type":"response.output_text.done","text":"Checking."}),
        ];
        for frame in frames {
            assert!(response_frame(&mut decoder, frame)
                .iter()
                .all(|event| matches!(event, ProviderEvent::Thinking { .. })));
        }
        let events = response_frame(
            &mut decoder,
            json!({
                "type":"response.completed","response":{"status":"completed","output":[
                    {"type":"reasoning","encrypted_content":"opaque"},
                    {"type":"message","role":"assistant","phase":"commentary",
                     "content":[{"type":"output_text","text":"Checking."}]},
                    call
                ]}
            }),
        );
        assert!(matches!(events.as_slice(), [
            ProviderEvent::Text(text), ProviderEvent::ToolCall(tool),
            ProviderEvent::FinishMetadata(_), ProviderEvent::Finish(FinishReason::ToolCalls)
        ] if text == "Checking." && tool.id == "c" && tool.provider_index == 2));
    }

    #[test]
    fn responses_completed_text_extends_only_an_exact_streamed_prefix() {
        use serde_json::json;
        for (deltas, completed, expected) in [
            (["É", "lan"], "Élan", None),
            (["É", "lan"], "Élan prêt", Some(" prêt")),
            (["É", "lan"], "Other text", None),
            (["a", ""], "Élan", None),
        ] {
            let mut decoder = ResponsesSseDecoder::default();
            for delta in deltas {
                let events = response_frame(
                    &mut decoder,
                    json!({"type":"response.output_text.delta","delta":delta}),
                );
                assert_eq!(events, [ProviderEvent::Text(delta.into())]);
            }
            let events = response_frame(
                &mut decoder,
                json!({
                    "type":"response.completed","response":{"status":"completed","output":[
                        {"type":"message","role":"assistant","content":[{"type":"output_text","text":completed}]}
                    ]}
                }),
            );
            let text: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    ProviderEvent::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(text, expected.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn responses_completed_text_requires_a_valid_success_terminal() {
        use serde_json::json;
        for (kind, status) in [
            ("response.failed", "failed"),
            ("response.incomplete", "incomplete"),
            ("response.completed", "failed"),
            ("response.completed", "in_progress"),
        ] {
            let mut decoder = ResponsesSseDecoder::default();
            let candidate = json!({"type":"message","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":"unconfirmed"}]});
            let events = response_frame(
                &mut decoder,
                json!({
                    "type":kind,"response":{"status":status,"output":[candidate]}
                }),
            );
            assert!(events.is_empty());
            assert!(decoder.failure.is_some() && !decoder.output_visible);
            assert!(response_frame(&mut decoder, json!({
                "type":"response.completed","response":{"status":"completed","output":[candidate]}
            })).is_empty());
        }
    }

    #[test]
    fn responses_tool_candidates_wait_for_successful_response_completion() {
        let prefix = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"delta\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"fc_1\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}\n\n"
        );
        for terminal in [
            None,
            Some(
                serde_json::json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}),
            ),
            Some(
                serde_json::json!({"type":"response.failed","response":{"status":"failed","error":{"message":"fixture failure"}}}),
            ),
            Some(serde_json::json!({"type":"error","message":"fixture failure"})),
            Some(serde_json::json!({"type":"response.completed","response":{"status":"failed"}})),
        ] {
            let mut decoder = ResponsesSseDecoder::default();
            let prefix_events = decoder.feed(prefix.as_bytes()).unwrap();
            assert!(!prefix_events
                .iter()
                .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
            if let Some(terminal) = terminal {
                let events = decoder
                    .feed(format!("data: {terminal}\n\n").as_bytes())
                    .unwrap();
                assert!(!events
                    .iter()
                    .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
                // A later success frame must not resurrect a failed response.
                let events = decoder.feed(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n").unwrap();
                assert!(events.is_empty());
            }
            assert!(!decoder.complete);
            assert!(decoder.finish().unwrap().is_empty());
        }
    }

    #[test]
    fn responses_error_policy_uses_checked_codes_and_settled_receipts() {
        use crate::RetryClass::{RateLimit, Server};
        use serde_json::json;
        for (frame, code, retry) in [
            (
                json!({"type":"error","code":"server_error"}),
                Some("server_error"),
                Some(Server),
            ),
            (
                json!({"type":"error","error":{"type":"usage_limit_reached"}}),
                Some("usage_limit_reached"),
                None,
            ),
            (
                json!({"type":"response.failed","response":{"error":{"code":"slow_down"}}}),
                Some("slow_down"),
                Some(RateLimit),
            ),
            (
                json!({"type":"error","code":null,"error":{"code":"context_length_exceeded"}}),
                Some("context_length_exceeded"),
                None,
            ),
            (
                json!({"type":"error","code":"server_error","error":{"code":"insufficient_quota"}}),
                None,
                None,
            ),
            (
                json!({"type":"error","error":{"code":"private_marker","type":"rate_limit_error","message":"server_error"}}),
                None,
                None,
            ),
            (
                json!({"type":"error","message":"private_marker server_error"}),
                None,
                None,
            ),
        ] {
            let mut decoder = ResponsesSseDecoder::default();
            decoder
                .feed(format!("data: {frame}\n\n").as_bytes())
                .unwrap();
            let error = ProviderError::Responses(decoder.failure.unwrap());
            assert_eq!(error.responses_code(), code);
            assert_eq!(error.retry_class(), retry);
            assert!(!format!("{error} {error:?}").contains("private_marker"));
            assert!(error.effect_risk(2, 1));
            assert!(!error.effect_risk(2, 2));
        }
    }

    #[test]
    fn responses_backoff_obeys_retry_after_or_stops() {
        use crate::RetryClass;
        for (header, expected) in [("6", Some(6)), ("600", None), ("bad", None)] {
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert("retry-after", header.parse().unwrap());
            let error = ProviderError::Responses(ResponsesFailure {
                account_output: false,
                switch_limit: None,
                kind: ResponsesFailureKind::Http(429),
                code: Some("rate_limit_exceeded"),
                request_id: None,
                retry_after: RetryAfter::from_headers(&headers),
                output_visible: false,
            });
            let delay = error.retry_class().map(|class| {
                assert_eq!(class, RetryClass::RateLimit);
                error.retry_delay(class, 0).as_secs()
            });
            assert_eq!(delay, expected);
        }
    }

    #[test]
    fn responses_request_id_rejects_unsafe_or_echoed_values() {
        use reqwest::header::{HeaderMap, HeaderValue};

        let mut headers = HeaderMap::new();
        assert_eq!(responses_request_id(&headers, ""), None);
        for invalid in [
            "response_fixture".to_owned(),
            "req_".to_owned(),
            "req_with space".to_owned(),
            format!("req_{}", "a".repeat(125)),
        ] {
            headers.insert("x-request-id", HeaderValue::from_str(&invalid).unwrap());
            assert_eq!(responses_request_id(&headers, ""), None);
        }
        headers.insert("x-request-id", HeaderValue::from_static("req_echo_fixture"));
        assert_eq!(responses_request_id(&headers, "echo_fixture"), None);
        assert_eq!(
            responses_request_id(&headers, "").as_deref(),
            Some("req_echo_fixture")
        );
    }

    #[test]
    fn responses_refuses_unknown_items_and_unfinished_calls() {
        let mut decoder = ResponsesSseDecoder::default();
        assert!(decoder
            .feed(b"data: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"unknown\",\"arguments\":\"{}\"}\n\n")
            .is_err());
        let mut decoder = ResponsesSseDecoder::default();
        assert!(decoder.feed(b"data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read\"}}\n\n").unwrap().is_empty());
        assert!(decoder.feed(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n").is_err());
        assert!(!decoder.complete);
    }

    #[test]
    fn responses_interleaved_calls_keep_item_identity_and_commit_once() {
        let mut decoder = ResponsesSseDecoder::default();
        let frames = [
            serde_json::json!({"type":"response.output_item.added","output_index":1,"item":{"id":"fc_b","type":"function_call","call_id":"call_b","name":"read"}}),
            serde_json::json!({"type":"response.output_item.added","output_index":0,"item":{"id":"fc_a","type":"function_call","call_id":"call_a","name":"read"}}),
            serde_json::json!({"type":"response.function_call_arguments.delta","item_id":"fc_a","delta":"{\"path\":\"a"}),
            serde_json::json!({"type":"response.function_call_arguments.delta","item_id":"fc_b","delta":"{\"path\":\"b.txt\"}"}),
            serde_json::json!({"type":"response.function_call_arguments.done","item_id":"fc_b","arguments":"{\"path\":\"b.txt\"}"}),
            serde_json::json!({"type":"response.function_call_arguments.done","item_id":"fc_a","arguments":"{\"path\":\"a.txt\"}"}),
        ];
        for frame in frames {
            let events = decoder
                .feed(format!("data: {frame}\n\n").as_bytes())
                .unwrap();
            assert!(!events
                .iter()
                .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
        }
        let events = decoder.feed(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n").unwrap();
        let calls = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::ToolCall(call) => Some(call),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            (
                calls[0].id.as_str(),
                calls[0].provider_index,
                &calls[0].arguments
            ),
            ("call_a", 0, &serde_json::json!({"path":"a.txt"}))
        );
        assert_eq!(
            (
                calls[1].id.as_str(),
                calls[1].provider_index,
                &calls[1].arguments
            ),
            ("call_b", 1, &serde_json::json!({"path":"b.txt"}))
        );
        assert!(decoder.complete);
        assert!(decoder.feed(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n").unwrap().is_empty());
    }

    #[test]
    fn preserves_anthropic_thinking_and_signature_artifacts() {
        let mut decoder = AnthropicSseDecoder::default();
        let events = decoder
            .feed(
                br#"data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"reason"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"signed"}}

data: {"type":"message_delta","delta":{"stop_reason":"end_turn"}}

data: {"type":"message_stop"}

"#,
            )
            .unwrap();
        assert!(events.iter().any(|event| {
            matches!(event, ProviderEvent::Thinking { text, summary: false, .. } if text == "reason")
        }));
        assert!(events.iter().any(|event| {
            matches!(event, ProviderEvent::FinishMetadata(value) if value["stop_reason"] == "end_turn")
        }));
    }

    #[test]
    fn anthropic_initial_tool_input_waits_for_message_stop() {
        let mut decoder = AnthropicSseDecoder::default();
        let before_stop = decoder
            .feed(
                br#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call","name":"read","input":{"path":"a.txt"}}}

data: {"type":"content_block_stop","index":0}

data: {"type":"message_delta","delta":{"stop_reason":"tool_use"}}

"#,
            )
            .unwrap();
        assert!(!before_stop
            .iter()
            .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
        let after_stop = decoder
            .feed(
                br#"data: {"type":"message_stop"}

"#,
            )
            .unwrap();
        let tool = after_stop.into_iter().find_map(|event| match event {
            ProviderEvent::ToolCall(tool) => Some(tool),
            _ => None,
        });
        assert_eq!(tool.unwrap().arguments["path"], "a.txt");
    }

    #[test]
    fn anthropic_closed_tool_batch_obeys_the_reported_terminal() {
        use serde_json::json;

        let prefix = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_fixture","type":"message","role":"assistant","model":"fixture-model","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":11,"output_tokens":1}}}

data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Still working —"}}

data: {"type":"content_block_stop","index":0}

data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_a","name":"fixture_echo","input":{}}}

data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"label\":"}}

data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"alpha\"}"}}

data: {"type":"content_block_stop","index":1}

data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_b","name":"fixture_echo","input":{}}}

data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"label\":\"beta\"}"}}

data: {"type":"content_block_stop","index":2}

"#;
        let stop_and_tail = r#"event: message_stop
data: {"type":"message_stop"}

data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":999}}

data: {"type":"message_stop"}

"#;
        let calls =
            [(1, "toolu_a", "alpha"), (2, "toolu_b", "beta")].map(|(provider_index, id, label)| {
                ProviderEvent::ToolCall(ToolCall {
                    id: id.into(),
                    name: "fixture_echo".into(),
                    arguments: json!({"label": label}),
                    provider_index,
                    args_repaired: false,
                    error: None,
                    provider_id: None,
                })
            });

        for (reason, normalized) in [
            ("tool_use", FinishReason::ToolCalls),
            ("end_turn", FinishReason::Stop),
            ("max_tokens", FinishReason::Length),
        ] {
            let delta = json!({"stop_reason": reason, "stop_sequence": null});
            let frame = json!({"type":"message_delta","delta":&delta,"usage":{"output_tokens":9}});
            let before_stop = format!("{prefix}event: message_delta\ndata: {frame}\n\n");
            let whole = format!("{before_stop}{stop_and_tail}");
            let expected_facts = [
                ProviderEvent::Usage(Usage {
                    prompt_tokens: Some(11),
                    completion_tokens: Some(1),
                    total_tokens: None,
                    raw: json!({"input_tokens": 11, "output_tokens": 1}),
                }),
                ProviderEvent::Text("Still working —".into()),
                ProviderEvent::Usage(Usage {
                    prompt_tokens: None,
                    completion_tokens: Some(9),
                    total_tokens: None,
                    raw: json!({"output_tokens": 9}),
                }),
                ProviderEvent::FinishMetadata(delta),
                ProviderEvent::Finish(normalized),
            ];
            let expected_calls: &[ProviderEvent] = if reason == "tool_use" { &calls } else { &[] };
            for fragmented in [false, true] {
                let mut decoder = AnthropicSseDecoder::default();
                let events = if fragmented {
                    let mut facts = Vec::new();
                    for byte in before_stop.as_bytes().chunks(1) {
                        facts.extend(decoder.feed(byte).unwrap());
                    }
                    assert_eq!(facts, expected_facts);
                    assert!(decoder.terminal.is_none());
                    facts.extend(decoder.feed(stop_and_tail.as_bytes()).unwrap());
                    facts
                } else {
                    decoder.feed(whole.as_bytes()).unwrap()
                };
                assert_eq!(events, [expected_facts.as_slice(), expected_calls].concat());
                assert!(decoder.feed(stop_and_tail.as_bytes()).unwrap().is_empty());
                assert!(decoder.finish().unwrap().is_empty());

                let terminal = decoder.terminal_event("");
                if reason == "end_turn" {
                    let error = terminal.unwrap_err();
                    assert!(matches!(&error, ProviderError::Protocol(_)));
                    assert!(error.retry_class().is_none());
                } else {
                    // Done is the SSE boundary; Length is not a successful turn.
                    assert!(matches!(terminal, Ok(ProviderEvent::Done)));
                }
            }
        }
    }

    #[test]
    fn anthropic_failed_terminal_discards_tools_and_blocks_later_events() {
        let mut decoder = AnthropicSseDecoder::default();
        let events = decoder
            .feed(
                br#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call","name":"read","input":{}}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a.txt\"}"}}

data: {"type":"content_block_stop","index":0}

data: {"type":"message_delta","delta":{"stop_reason":"tool_use"}}

data: {"type":"error","error":{"message":"fixture failure"}}

data: {"type":"message_stop"}

"#,
            )
            .unwrap();
        assert!(events.contains(&ProviderEvent::Error("fixture failure".into())));
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::ToolCalls)));
        assert!(!events
            .iter()
            .any(|event| matches!(event, ProviderEvent::ToolCall(_))));
        assert!(matches!(
            decoder.terminal,
            Some(AnthropicTerminal::StreamError)
        ));
        assert!(decoder
            .feed(b"data: {\"type\":\"message_stop\"}\n\n")
            .unwrap()
            .is_empty());
        assert!(decoder.finish().unwrap().is_empty());
    }

    #[test]
    fn preserves_gemini_thought_signature_on_thinking_event() {
        let mut decoder = GeminiSseDecoder::default();
        let events = decoder
            .feed(
                br#"data: {"candidates":[{"content":{"parts":[{"text":"reason","thought":true,"thoughtSignature":"sig"}]}}]}

"#,
            )
            .unwrap();
        assert!(events.iter().any(|event| {
            matches!(event, ProviderEvent::Thinking { text, signature: Some(signature), summary: true } if text == "reason" && signature == "sig")
        }));
    }

    #[test]
    fn responses_qualifies_only_explicit_summary_deltas() {
        let events = ResponsesSseDecoder::default()
            .feed(
                b"data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"raw\"}\n\n\
                  data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"summary\"}\n\n",
            )
            .unwrap();
        assert_eq!(
            events,
            [ProviderEvent::Thinking {
                text: "summary".into(),
                signature: None,
                summary: true,
            }]
        );
    }

    #[tokio::test]
    async fn stream_type_is_async_and_send() {
        let client = ProviderClient::new("http://127.0.0.1:1", "");
        let result = client.stream_chat("model".into(), vec![]).await;
        assert!(result.is_err());
        let _: Option<ProviderEvent> = None;
        let _ = ProviderEvent::Done;
    }

    #[tokio::test]
    async fn responses_http_stream_commits_calls_only_after_successful_completion() {
        for terminal in [
            None,
            Some(
                serde_json::json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}),
            ),
            Some(
                serde_json::json!({"type":"response.failed","response":{"status":"failed","error":{"message":"fixture failure"}}}),
            ),
            Some(
                serde_json::json!({"type":"response.completed","response":{"status":"completed"}}),
            ),
        ] {
            let success = terminal
                .as_ref()
                .is_some_and(|value| value["type"] == "response.completed");
            let has_terminal = terminal.is_some();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0_u8; 4096];
                loop {
                    let read = socket.read(&mut chunk).await.unwrap();
                    assert_ne!(read, 0);
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let mut frames = vec![
                    serde_json::json!({"type":"response.output_text.delta","delta":"partial"}),
                    serde_json::json!({"type":"response.output_item.added","output_index":0,"item":{"id":"fc_1","type":"function_call","call_id":"call_1","name":"read"}}),
                    serde_json::json!({"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"a.txt\"}"}),
                ];
                frames.extend(terminal);
                let body = frames
                    .into_iter()
                    .map(|frame| format!("data: {frame}\n\n"))
                    .collect::<String>();
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            let events = ProviderClient::with_protocol(
                format!("http://{address}"),
                "",
                ProviderProtocol::OpenAiResponses,
            )
            .stream_chat("test-model".into(), vec![])
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
            assert!(events
                .iter()
                .any(|event| matches!(event, Ok(ProviderEvent::Text(text)) if text == "partial")));
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, Ok(ProviderEvent::ToolCall(_))))
                    .count(),
                usize::from(success)
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, Ok(ProviderEvent::Done)))
                    .count(),
                usize::from(success)
            );
            if success {
                assert!(events.iter().all(Result::is_ok));
            } else if has_terminal {
                assert!(matches!(
                    events.as_slice(),
                    [Ok(ProviderEvent::Text(_)), Err(ProviderError::Responses(_))]
                ));
            } else {
                assert!(matches!(
                    events.last(),
                    Some(Err(ProviderError::Incomplete(_)))
                ));
            }
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn responses_http_fixture_preserves_request_contract_and_streams_events() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let request_text = String::from_utf8_lossy(&request);
            assert!(request_text.starts_with("POST /v1/responses HTTP/1.1"));
            assert!(request_text
                .to_ascii_lowercase()
                .contains("authorization: bearer secret"));
            let body = r#"{"model":"test-model","input":[{"role":"user","content":[{"type":"input_text","text":"hello"}]}],"stream":true}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            // The fixture body is intentionally invalid JSON after headers only
            // when used as a body; replace it with split SSE frames below.
            let stream = concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
            );
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                stream.len()
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(&stream.as_bytes()[..17]).await.unwrap();
            socket.write_all(&stream.as_bytes()[17..]).await.unwrap();
            let _ = response;
        });
        let client = ProviderClient::new(format!("http://{address}"), "secret");
        let mut stream = client
            .stream_chat_with_protocol(
                ProviderProtocol::OpenAiResponses,
                "test-model".into(),
                vec![ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                    tool_call_id: None,
                    tool_calls: None,
                    ..Default::default()
                }],
            )
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event.unwrap());
        }
        assert!(events.contains(&ProviderEvent::Text("hello".into())));
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::Stop)));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn provider_redirect_is_not_followed_or_forwarded_with_credentials_or_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination_address = destination.local_addr().unwrap();
        let destination_task = tokio::spawn(async move {
            if let Ok(Ok((mut socket, _))) =
                tokio::time::timeout(Duration::from_millis(500), destination.accept()).await
            {
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                true
            } else {
                false
            }
        });
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            let (header_end, content_length, chunked) = loop {
                let read = socket.read(&mut chunk).await.unwrap();
                assert_ne!(read, 0, "request ended before headers");
                request.extend_from_slice(&chunk[..read]);
                if let Some(pos) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    let header_end = pos + 4;
                    let headers = String::from_utf8_lossy(&request[..pos]).into_owned();
                    let content_length = headers.lines().find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    });
                    let chunked = headers.lines().any(|line| {
                        line.split_once(':').is_some_and(|(name, value)| {
                            name.eq_ignore_ascii_case("transfer-encoding")
                                && value.to_ascii_lowercase().contains("chunked")
                        })
                    });
                    break (header_end, content_length, chunked);
                }
            };
            if let Some(content_length) = content_length {
                while request.len() - header_end < content_length {
                    let read = socket.read(&mut chunk).await.unwrap();
                    assert_ne!(read, 0, "request ended before its body");
                    request.extend_from_slice(&chunk[..read]);
                }
            } else if chunked {
                // The body is chunk-framed; read until the terminal chunk.
                while !request[header_end..].windows(7).any(|w| w == b"0\r\n\r\n") {
                    let read = socket.read(&mut chunk).await.unwrap();
                    assert_ne!(read, 0, "request ended before its chunked body");
                    request.extend_from_slice(&chunk[..read]);
                }
            }
            let response = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{destination_address}/collect\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });

        let client = ProviderClient::with_protocol(
            format!("http://{address}"),
            "redirect-secret",
            ProviderProtocol::Anthropic,
        );
        let error = match client
            .stream_chat(
                "claude-test".into(),
                vec![ChatMessage {
                    role: "user".into(),
                    content: "private prompt marker".into(),
                    ..Default::default()
                }],
            )
            .await
        {
            Ok(_) => panic!("provider redirected a credentialed request"),
            Err(error) => error,
        };
        assert!(matches!(error, ProviderError::Http { status: 307, .. }));
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /v1/messages HTTP/1.1"));
        assert!(request
            .to_ascii_lowercase()
            .contains("x-api-key: redirect-secret"));
        assert!(request.contains("private prompt marker"));
        assert!(
            !destination_task.await.unwrap(),
            "redirect destination must never receive a credentialed request"
        );
    }

    #[tokio::test]
    async fn anthropic_http_fixture_preserves_headers_system_and_streams_events() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&request);
            assert!(text.starts_with("POST /v1/messages HTTP/1.1"));
            let lower = text.to_ascii_lowercase();
            assert!(lower.contains("x-api-key: secret"));
            assert!(lower.contains("anthropic-version: 2023-06-01"));
            assert!(text.contains("system"));
            let stream = concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":2,\"output_tokens\":0}}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            );
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                stream.len()
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(stream.as_bytes()).await.unwrap();
        });
        let client = ProviderClient::new(format!("http://{address}"), "secret");
        let mut stream = client
            .stream_chat_with_protocol(
                ProviderProtocol::Anthropic,
                "claude-test".into(),
                vec![
                    ChatMessage {
                        role: "system".into(),
                        content: "be concise".into(),
                        tool_call_id: None,
                        tool_calls: None,
                        ..Default::default()
                    },
                    ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        tool_call_id: None,
                        tool_calls: None,
                        ..Default::default()
                    },
                ],
            )
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event.unwrap());
        }
        assert!(events.contains(&ProviderEvent::Text("hello".into())));
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::Stop)));
        assert!(events
            .iter()
            .any(|event| matches!(event, ProviderEvent::Usage(_))));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn anthropic_http_failed_terminal_emits_error_then_stops_without_tool_or_done() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                assert_ne!(read, 0);
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let stream = concat!(
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call\",\"name\":\"read\",\"input\":{}}}\n\n",
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
                "data: {\"type\":\"error\",\"error\":{\"message\":\"fixture failure\"}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            );
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                stream.len()
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(stream.as_bytes()).await.unwrap();
        });
        let events = ProviderClient::with_protocol(
            format!("http://{address}"),
            "secret",
            ProviderProtocol::Anthropic,
        )
        .stream_chat("claude-test".into(), vec![])
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
        let error_index = events
            .iter()
            .position(|event| matches!(event, Ok(ProviderEvent::Error(message)) if message == "fixture failure"))
            .expect("failed terminal should emit an Error event");
        assert!(!events[error_index + 1..]
            .iter()
            .any(|event| matches!(event, Ok(ProviderEvent::ToolCall(_) | ProviderEvent::Done))));
        assert!(
            matches!(events.last(), Some(Err(ProviderError::Incomplete(message))) if message.contains("reported an error"))
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn gemini_http_fixture_preserves_native_path_and_role_conversion() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&request);
            assert!(text.contains("/v1beta/models/gemini-test:streamGenerateContent?alt=sse"));
            assert!(text.to_ascii_lowercase().contains("x-goog-api-key: secret"));
            assert!(text.contains("systemInstruction"));
            assert!(text.contains("\"role\":\"model\""));
            let stream = concat!(
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hello\"}]}}]}\n\n",
                "data: {\"candidates\":[{\"finishReason\":\"STOP\",\"content\":{\"parts\":[]}}],\"usageMetadata\":{\"promptTokenCount\":2,\"candidatesTokenCount\":1,\"totalTokenCount\":3}}\n\n"
            );
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                stream.len()
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(stream.as_bytes()).await.unwrap();
        });
        let client = ProviderClient::new(format!("http://{address}"), "secret");
        let mut stream = client
            .stream_chat_with_protocol(
                ProviderProtocol::Gemini,
                "gemini-test".into(),
                vec![
                    ChatMessage {
                        role: "system".into(),
                        content: "be concise".into(),
                        tool_call_id: None,
                        tool_calls: None,
                        ..Default::default()
                    },
                    ChatMessage {
                        role: "assistant".into(),
                        content: "prior".into(),
                        tool_call_id: None,
                        tool_calls: None,
                        ..Default::default()
                    },
                    ChatMessage {
                        role: "user".into(),
                        content: "hello".into(),
                        tool_call_id: None,
                        tool_calls: None,
                        ..Default::default()
                    },
                ],
            )
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event.unwrap());
        }
        assert!(events.contains(&ProviderEvent::Text("hello".into())));
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::Stop)));
        assert!(events
            .iter()
            .any(|event| matches!(event, ProviderEvent::Usage(_))));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn chat_continuation_replays_assistant_before_tool_result_on_wire() {
        let (base, server) =
            chat_body_fixture(ProviderProtocol::OpenAi, ChatEntrypoint::Stream).await;
        let client = fixture_client(base, ProviderProtocol::OpenAi);
        call_fixture_chat(
            &client,
            ChatEntrypoint::Stream,
            ProviderProtocol::OpenAi,
            vec![
                ChatMessage {
                    role: "user".into(),
                    content: "Read a.txt".into(),
                    ..Default::default()
                },
                ChatMessage {
                    role: "assistant".into(),
                    content: "Reading it.".into(),
                    tool_calls: Some(vec![ChatToolCall {
                        id: "call_1".into(),
                        name: "read".into(),
                        arguments: serde_json::json!({"path":"a.txt"}),
                    }]),
                    ..Default::default()
                },
                ChatMessage {
                    role: "tool".into(),
                    tool_call_id: Some("call_1".into()),
                    tool_name: Some("read".into()),
                    content: "file content".into(),
                    ..Default::default()
                },
            ],
            &RequestOptions::default(),
        )
        .await
        .unwrap();
        let wire = server.await.unwrap();
        let messages = wire["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"], "Reading it.");
        assert_eq!(messages[1]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[1]["tool_calls"][0]["function"]["name"], "read");
        assert_eq!(
            messages[1]["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"a.txt\"}"
        );
        assert_eq!(messages[2]["role"], "tool");
        assert_eq!(messages[2]["tool_call_id"], "call_1");
        assert_eq!(messages[2]["content"], "file content");
    }

    #[tokio::test]
    async fn responses_invalid_function_correlation_is_refused_before_http() {
        let call_id = "sentinel-call-A";
        let other_id = "sentinel-call-B";
        let payload = "sentinel-inert-result";
        let call = ChatToolCall {
            id: call_id.into(),
            name: "fixture_fn".into(),
            arguments: serde_json::json!({}),
        };
        let assistant = ChatMessage {
            role: "assistant".into(),
            tool_calls: Some(vec![call.clone()]),
            ..Default::default()
        };
        let result = |id: Option<&str>| ChatMessage {
            role: "tool".into(),
            tool_call_id: id.map(String::from),
            content: payload.into(),
            ..Default::default()
        };
        let cases = [
            ("orphan", vec![result(Some(call_id))]),
            ("missing", vec![assistant.clone(), result(None)]),
            ("empty", vec![assistant.clone(), result(Some(""))]),
            ("blank", vec![assistant.clone(), result(Some(" "))]),
            ("unmatched", vec![assistant.clone(), result(Some(other_id))]),
            (
                "duplicate result",
                vec![
                    assistant.clone(),
                    result(Some(call_id)),
                    result(Some(call_id)),
                ],
            ),
            (
                "duplicate call",
                vec![
                    ChatMessage {
                        tool_calls: Some(vec![call.clone(), call]),
                        ..assistant.clone()
                    },
                    result(Some(call_id)),
                ],
            ),
            (
                "closed batch",
                vec![
                    assistant,
                    ChatMessage {
                        role: "user".into(),
                        ..Default::default()
                    },
                    result(Some(call_id)),
                ],
            ),
        ];
        let protocol = ProviderProtocol::OpenAiResponses;
        let options = RequestOptions::default();
        for (case, messages) in cases {
            for layout in [WireLayout::Legacy, WireLayout::Projected] {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.set_nonblocking(true).unwrap();
                let client = fixture_client(
                    format!("http://{}", listener.local_addr().unwrap()),
                    protocol,
                );
                let outcome = timeout(Duration::from_secs(2), async {
                    match layout {
                        WireLayout::Legacy => {
                            call_fixture_chat(
                                &client,
                                ChatEntrypoint::ProtocolOptions,
                                protocol,
                                messages.clone(),
                                &options,
                            )
                            .await
                        }
                        WireLayout::Projected => client
                            .stream_chat_projected(
                                protocol,
                                "fixture-model".into(),
                                &ProjectedRequest {
                                    messages: messages.clone(),
                                    ..Default::default()
                                },
                                &options,
                            )
                            .await
                            .map(drop),
                    }
                })
                .await;
                assert!(
                    matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                    "{layout:?}/{case} attempted HTTP"
                );
                let error = outcome
                    .unwrap_or_else(|_| panic!("{layout:?}/{case} did not refuse before transport"))
                    .expect_err("invalid function history must be refused");
                assert!(
                    matches!(&error, ProviderError::Configuration(message) if message.contains("call correlation"))
                );
                assert_eq!(error.retry_class(), None);
                let display = error.to_string();
                for sentinel in [call_id, other_id, payload] {
                    assert!(
                        !display.contains(sentinel),
                        "{layout:?}/{case} echoed input"
                    );
                }
            }
        }
    }

    #[test]
    fn responses_completion_with_calls_reports_tool_continuation() {
        let mut decoder = ResponsesSseDecoder::default();
        let events = decoder.feed(concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"fc_1\",\"arguments\":\"{}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
        ).as_bytes()).unwrap();
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::ToolCalls)));
        assert!(!events.contains(&ProviderEvent::Finish(FinishReason::Stop)));
    }

    #[test]
    fn responses_malformed_frames_do_not_block_or_stall_the_terminal_event() {
        // Non-JSON `data:` frames are framing noise (P6). They must never
        // suppress activity or the terminal event: the decoder still reports
        // the completed response rather than ending the stream incomplete.
        let mut decoder = ResponsesSseDecoder::default();
        let events = decoder
            .feed(
                b"data: keep-alive\n\ndata: {\"broken\":\n\ndata: hi\n\ndata: {\"type\":\"response.text.delta\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
            )
            .unwrap();
        assert!(events.contains(&ProviderEvent::Finish(FinishReason::Stop)));
        assert!(decoder.complete);
        assert!(decoder.take_activity());
        assert!(decoder.finish().unwrap().is_empty());
    }

    #[tokio::test]
    async fn retryable_status_survives_a_stalled_error_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 4096];
            let _ = socket.read(&mut request).await.unwrap();
            socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"error\":").await.unwrap();
            tokio::time::sleep(Duration::from_millis(250)).await;
        });
        let response = Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}/fixture"))
            .send()
            .await
            .unwrap();
        let error = http_status_error_with_timeout(response, Duration::from_millis(25)).await;
        assert!(
            matches!(error, ProviderError::Http { status: 429, ref body, .. } if body == "error body timed out")
        );
        assert_eq!(
            error.retry_class(),
            Some(crate::engine::resilience::RetryClass::RateLimit)
        );
        server.await.unwrap();
    }

    /// Serve exactly one HTTP request with a fixed status and JSON body, and
    /// hand back the raw request head for assertions.
    async fn catalog_fixture(
        status: &'static str,
        body: String,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{address}/v1/"), server)
    }

    #[test]
    fn model_limits_keep_shared_input_and_output_distinct() {
        let rows = parse_model_catalog(&serde_json::json!([
            {"id":"combined","limit":{"context":131072,"input":8192,"output":4096}},
            {"id":"input","inputTokenLimit":65536},
            {"id":"output","outputTokenLimit":1024},
            {"id":"invalid","context_length":null,"max_input_tokens":"123","max_output_tokens":-1},
            {"id":"zero","context_length":0,"max_input_tokens":0,"max_output_tokens":0}
        ]))
        .unwrap()
        .entries;
        assert_eq!(
            rows[0].limits(),
            ModelLimits {
                context_length: Some(131_072),
                max_input_tokens: Some(8192),
                max_output_tokens: Some(4096),
                ..Default::default()
            }
        );
        assert_eq!(rows[0].limits().window(), Some(8192));
        assert_eq!(rows[1].limits().window(), Some(65_536));
        assert_eq!(
            serde_json::to_value(&rows[1]).unwrap(),
            serde_json::json!({"id":"input","max_input_tokens":65536})
        );
        assert_eq!(rows[2].limits().window(), None);
        assert_eq!(
            serde_json::to_value(&rows[2]).unwrap(),
            serde_json::json!({"id":"output","max_output_tokens":1024})
        );
        for row in &rows[3..] {
            assert_eq!(row.limits(), ModelLimits::default());
        }
        let mut limits = ModelLimits {
            context_length: Some(4096),
            max_input_tokens: Some(8192),
            max_output_tokens: Some(1),
            ..Default::default()
        };
        assert_eq!(limits.window(), Some(4096));
        limits.context_length = Some(0);
        assert_eq!(limits.window(), Some(8192));
    }

    #[test]
    fn launcher_catalog_keeps_only_typed_facts_for_the_first_exact_id() {
        let catalog = parse_model_catalog(&serde_json::json!({"data":[
            {"id":"a","input_modalities":["text","audio"],"reasoning_efforts":["max","none","low"],
             "label":"discard","metadata":{"body":"discard"},"arbitrary":"discard"},
            {"id":"a","vision":true,"reasoning_efforts":["high"]},
            {"id":"unknown-vision-high"},
            {"id":" invalid","tools":true}
        ]}))
        .unwrap();
        assert_eq!(catalog.entries.len(), 2);
        let facts = &catalog.facts["a"];
        assert_eq!(facts["audio"], true);
        assert_eq!(facts["vision"], false);
        assert_eq!(
            facts["reasoning_levels"],
            serde_json::json!(["none", "low", "max"])
        );
        assert_eq!(catalog.facts.len(), 1);
        assert!(!facts.to_string().contains("discard"));
    }

    #[tokio::test]
    async fn list_models_parses_catalog_with_bearer_auth_and_limits() {
        let body = serde_json::json!({
            "object": "list",
            "data": [
                {"id": "alpha", "context_length": 200000, "max_output_tokens": 64000},
                {"id": "beta", "limit": {"context": 128000, "output": 8192}},
                {"id": "gamma", "context_length": true, "max_output_tokens": -5},
                {"id": "delta", "context_length": 0, "limit": {"context": 1000, "output": 1.5}},
                {"id": "epsilon", "context_window": 256000},
                {"id": "zeta", "input_token_limit": 1000000},
                {"id": "eta", "max_context_length": 64000},
                {"id": "alpha", "context_length": 1},
            ],
        })
        .to_string();
        let (base, server) = catalog_fixture("200 OK", body).await;
        let models = ProviderClient::new(base, "secret")
            .list_models()
            .await
            .unwrap();
        let request = server.await.unwrap();
        assert!(request.starts_with("GET /v1/models HTTP/1.1"));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer secret"));
        assert_eq!(
            models,
            vec![
                ModelEntry {
                    id: "alpha".into(),
                    context_length: Some(200_000),
                    max_input_tokens: None,
                    max_output_tokens: Some(64_000),
                },
                ModelEntry {
                    id: "beta".into(),
                    context_length: Some(128_000),
                    max_input_tokens: None,
                    max_output_tokens: Some(8192),
                },
                ModelEntry {
                    id: "gamma".into(),
                    context_length: None,
                    max_input_tokens: None,
                    max_output_tokens: None,
                },
                ModelEntry {
                    id: "delta".into(),
                    context_length: Some(1000),
                    max_input_tokens: None,
                    max_output_tokens: None,
                },
                ModelEntry {
                    id: "epsilon".into(),
                    context_length: Some(256_000),
                    max_input_tokens: None,
                    max_output_tokens: None,
                },
                ModelEntry {
                    id: "zeta".into(),
                    context_length: None,
                    max_input_tokens: Some(1_000_000),
                    max_output_tokens: None,
                },
                ModelEntry {
                    id: "eta".into(),
                    context_length: Some(64_000),
                    max_input_tokens: None,
                    max_output_tokens: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn list_models_parses_models_and_bare_array_with_rich_limits() {
        let models_body = serde_json::json!({
            "models": [
                {"id": "plural-limits", "limits": {"context_window": 131072, "max_completion_tokens": 16384}},
                {"id": "camel", "contextLength": 65536, "maxOutputTokens": 4096},
                {"id": "llama", "meta": {"n_ctx_train": 32768}, "max_tokens": 2048}
            ]
        })
        .to_string();
        let (base, server) = catalog_fixture("200 OK", models_body).await;
        let models = ProviderClient::new(base, "").list_models().await.unwrap();
        server.await.unwrap();
        assert_eq!(
            models,
            vec![
                ModelEntry {
                    id: "plural-limits".into(),
                    context_length: Some(131_072),
                    max_input_tokens: None,
                    max_output_tokens: Some(16_384),
                },
                ModelEntry {
                    id: "camel".into(),
                    context_length: Some(65_536),
                    max_input_tokens: None,
                    max_output_tokens: Some(4_096),
                },
                ModelEntry {
                    id: "llama".into(),
                    context_length: Some(32_768),
                    max_input_tokens: None,
                    max_output_tokens: Some(2_048),
                },
            ]
        );

        let bare_body = serde_json::json!([
            {"id": "bare-model", "metadata": {"context_length": 200000, "max_tokens": 8192}}
        ])
        .to_string();
        let (base, server) = catalog_fixture("200 OK", bare_body).await;
        let bare = ProviderClient::new(base, "").list_models().await.unwrap();
        server.await.unwrap();
        assert_eq!(
            bare,
            vec![ModelEntry {
                id: "bare-model".into(),
                context_length: Some(200_000),
                max_input_tokens: None,
                max_output_tokens: Some(8_192),
            }]
        );
    }

    #[tokio::test]
    async fn list_models_omits_auth_header_without_api_key() {
        let body = r#"{"data":[{"id":"only"}]}"#.to_owned();
        let (base, server) = catalog_fixture("200 OK", body).await;
        let models = ProviderClient::new(base, "").list_models().await.unwrap();
        let request = server.await.unwrap();
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "only");
    }

    #[tokio::test]
    async fn list_models_skips_malformed_ids_and_bounds_the_list() {
        let mut data = vec![
            serde_json::json!({"id": ""}),
            serde_json::json!({"id": " padded"}),
            serde_json::json!({"id": "padded "}),
            serde_json::json!({"id": "line\nbreak"}),
            serde_json::json!({"id": "escape\u{1b}[31m"}),
            serde_json::json!({"id": "x".repeat(MAX_MODEL_ID_CHARS + 1)}),
            serde_json::json!({"id": 42}),
            serde_json::json!("not-an-object"),
            serde_json::json!({"name": "no-id"}),
            serde_json::json!({"id": "y".repeat(MAX_MODEL_ID_CHARS)}),
        ];
        for index in 0..(MAX_MODEL_CATALOG_ENTRIES + 50) {
            data.push(serde_json::json!({"id": format!("model-{index}")}));
        }
        let body = serde_json::json!({ "data": data }).to_string();
        let (base, server) = catalog_fixture("200 OK", body).await;
        let models = ProviderClient::new(base, "k").list_models().await.unwrap();
        server.await.unwrap();
        assert_eq!(models.len(), MAX_MODEL_CATALOG_ENTRIES);
        assert_eq!(models[0].id, "y".repeat(MAX_MODEL_ID_CHARS));
        assert_eq!(models[1].id, "model-0");
        assert!(models
            .iter()
            .all(|model| is_valid_catalog_model_id(&model.id)));
    }

    #[tokio::test]
    async fn catalog_rejects_credential_echoes_in_successful_responses() {
        for (key, id, rejected) in [
            ("QzLocalFixture", "vendor/QzLocalFixture-1", true),
            ("k", "k", true),
            ("k", "oak", false),
            ("", "oak", false),
        ] {
            let body = serde_json::json!({"data":[{"id":"ok"},{"id":id,"vision":true}]});
            let (base, server) = catalog_fixture("200 OK", body.to_string()).await;
            let result = ProviderClient::new(base, key)
                .list_models_with_facts()
                .await;
            server.await.unwrap();
            if rejected {
                assert!(matches!(result, Err(ProviderError::Protocol(ref message))
                    if message.contains("withheld") && !message.contains(key)));
            } else {
                assert_eq!(result.unwrap().entries[1].id, id);
            }
        }
    }

    #[tokio::test]
    async fn list_models_maps_non_success_status_to_http_error_without_secret() {
        let body = r#"{"error":"upstream down"}"#.to_owned();
        let (base, server) = catalog_fixture("503 Service Unavailable", body).await;
        let error = ProviderClient::new(base, "sk-super-secret-key")
            .list_models()
            .await
            .unwrap_err();
        server.await.unwrap();
        assert!(matches!(error, ProviderError::Http { status: 503, .. }));
        assert!(!error.to_string().contains("sk-super-secret-key"));
    }

    #[tokio::test]
    async fn arbitrary_credential_echoes_are_masked_before_display_truncation() {
        const MARKER: &str = "QzEchoFixture";
        const CREDENTIAL: &str = "QzEchoFixture.unknown/gateway+7";
        for protocol in TEST_PROTOCOLS {
            for offset in [0, 3983] {
                let message = format!("{}{CREDENTIAL}", "x".repeat(offset));
                let error = serde_json::json!({"type":"error","error":{"message":message}});
                for (status, body) in [
                    ("400 Bad Request", error.to_string()),
                    ("200 OK", format!("data: {error}\n\n")),
                    ("200 OK", format!("<title>Gateway</title><p>{message}</p>")),
                ] {
                    let (base, server) = catalog_fixture(status, body).await;
                    let client = ProviderClient::with_protocol(base, CREDENTIAL, protocol);
                    let shown = match client.stream_chat("fixture".into(), vec![]).await {
                        Err(error) => format!("{error} {error:?}"),
                        Ok(stream) => {
                            let events = stream.collect::<Vec<_>>().await;
                            assert!(events.iter().any(Result::is_err));
                            format!("{events:?}")
                        }
                    };
                    server.await.unwrap();
                    assert!(!shown.contains(MARKER), "{protocol:?} {offset} {status}");
                    if protocol != ProviderProtocol::OpenAiResponses && offset == 0 {
                        assert!(shown.contains("[REDACTED]"), "{protocol:?} {status}");
                    }
                }
            }
        }
        let (base, server) = catalog_fixture("401 Unauthorized", CREDENTIAL.into()).await;
        let error = ProviderClient::new(base, CREDENTIAL)
            .list_models()
            .await
            .unwrap_err();
        server.await.unwrap();
        assert!(!error.to_string().contains(MARKER));
    }

    #[tokio::test]
    async fn escaped_http_echoes_cannot_extend_the_retry_budget() {
        let start = r#"{"error":{"code":"rate_limit_exceeded","message":"é"#;
        let end = r#""}}"#;
        let fixed = start.chars().count() + end.len();
        for size in [4_000, 4_001, fixed + 700 * 6] {
            let count = size - fixed;
            let message = r"\u0061".repeat(count / 6) + &"a".repeat(count % 6);
            let body = format!("  {start}{message}{end}\n");
            assert_eq!(body.trim().chars().count(), size);
            for key in ["", "FixtureOnly"] {
                let (base, server) = catalog_fixture("429 Too Many Requests", body.clone()).await;
                let client = ProviderClient::new(base, key);
                let Err(error) = client.stream_chat("fixture".into(), vec![]).await else {
                    panic!("expected a 429");
                };
                server.await.unwrap();
                assert_eq!(error.retry_class(), Some(crate::RetryClass::RateLimit));
                assert_eq!(
                    error.setup_retry_class(1, 1, false).is_some(),
                    size == 4_000
                );
                assert_eq!(error.http_body_code().is_some(), size == 4_000);
                assert_eq!(error.to_string().contains("[truncated]"), size > 4_000);
            }
        }
    }

    #[tokio::test]
    async fn escaped_http_echoes_keep_the_original_retry_class() {
        let key = ["FixtureOnly", "CatalogPart"].join("/");
        for encoded in [key.replace('/', r"\/"), key.replace('F', r"\u0046")] {
            for (code, field, expected) in [
                (
                    r#""code":"rate_limit_exceeded","#,
                    format!(r#""message":"{encoded}""#),
                    Some("rate_limit_exceeded"),
                ),
                (
                    r#""type":"rate_limit_error","#,
                    format!(r#""details":[{{"{encoded}":1}}]"#),
                    Some("rate_limit_error"),
                ),
                ("", format!(r#""message":"{encoded}""#), None),
            ] {
                let body = format!(r#"{{"error":{{{code}{field}}}}}"#);
                let (base, server) = catalog_fixture("429 Too Many Requests", body).await;
                let client = ProviderClient::new(base, &key);
                let Err(error) = client.stream_chat("fixture".into(), vec![]).await else {
                    panic!("expected a 429");
                };
                server.await.unwrap();
                let ProviderError::Http {
                    status: 429, body, ..
                } = &error
                else {
                    panic!("expected a plain HTTP refusal");
                };
                assert!(body.contains("[REDACTED]"));
                assert!(!body.contains(&encoded) && !body.contains(&key));
                assert_eq!(error.retry_class(), Some(crate::RetryClass::RateLimit));
                assert_eq!(
                    error.setup_retry_class(1, 1, false).is_some(),
                    expected.is_some()
                );
                assert!(error.http_body_code().as_deref() == expected);
            }
            let broken = format!(r#"{{"error":"{encoded}""#);
            assert!(!http_diagnostic(&broken, &key).contains(&encoded));
        }
    }

    #[test]
    fn a_placeholder_key_does_not_garble_error_codes() {
        let body = r#"{"error":{"code":"rate_limit_exceeded","message":"key x refused, x=x"}}"#;
        assert_eq!(
            http_diagnostic(body, "x"),
            r#"{"error":{"code":"rate_limit_exceeded","message":"key [REDACTED] refused, [REDACTED]=[REDACTED]"}}"#
        );
        // A real key is hidden wherever it stands.
        assert_eq!(mask_credential("aSECRETb", "SECRET"), "a[REDACTED]b");
    }

    #[tokio::test]
    async fn html_error_previews_cannot_reconstruct_a_credential() {
        let key = ["FixtureOnly", "GatewayPart"].join(" ");
        for padding in [0, 3960] {
            let body = format!(
                "<html><title>Proxy</title>{}FixtureOnly<b>GatewayPart</b></html>",
                "x".repeat(padding)
            );
            let (base, server) = catalog_fixture("503 Unavailable", body).await;
            let error = ProviderClient::new(base, &key)
                .list_models()
                .await
                .unwrap_err();
            server.await.unwrap();
            let shown = error.to_string();
            assert!(shown.contains("Proxy") && shown.contains("[REDACTED]"));
            assert!(!shown.contains("FixtureOnly"));
            assert_eq!(error.retry_class(), Some(crate::RetryClass::Server));
        }
    }

    #[test]
    fn error_previews_keep_split_credentials_private() {
        let key = "aFixture\"With\\Escapes";
        let body = serde_json::json!({"error":{"message":key}}).to_string();
        assert!(!http_diagnostic(&body, key).contains("aFixture"));
        let mut bytes = vec![];
        let page = format!("<title>gateway</title>{}{}", " ".repeat(1000), key);
        for chunk in page.as_bytes().chunks(2) {
            collect_response_head(&mut bytes, chunk);
        }
        let shown = http_diagnostic(std::str::from_utf8(&bytes).unwrap(), key);
        assert!(shown.contains("gateway") && shown.contains("[REDACTED]"));
        assert!(!shown.contains("aFixture"));
        let clipped = format!("{}aFixture", " ".repeat(MAX_HTTP_ERROR_BODY_BYTES - 8));
        assert!(!http_diagnostic(&clipped, key).contains("aFixture"));
    }

    #[tokio::test]
    async fn error_previews_report_a_credential_cut_once() {
        let body = format!("{}QzFixture", " ".repeat(MAX_HTTP_ERROR_BODY_BYTES - 9));
        let (base, server) = catalog_fixture("503 Unavailable", body).await;
        let error = ProviderClient::new(base, "QzFixtureComplete")
            .list_models()
            .await
            .unwrap_err();
        server.await.unwrap();
        let shown = error.to_string();
        assert_eq!(shown.matches("[read limit reached]").count(), 1);
        assert!(!shown.contains("QzFixture"));
    }

    #[tokio::test]
    async fn diagnostic_reads_stop_at_the_limit_without_waiting_for_eof() {
        for (status, code) in [
            ("503 Unavailable", 503),
            ("200 OK", 200),
            ("429 Limited", 429),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let (done, wait) = tokio::sync::oneshot::channel();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 1024];
                assert!(socket.read(&mut buf).await.unwrap() > 0);
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n"
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                let mut body = b"<title>Gateway</title>".to_vec();
                body.resize(MAX_HTTP_ERROR_BODY_BYTES, b' ');
                socket.write_all(&body).await.unwrap();
                let _ = wait.await;
            });
            let error = timeout(Duration::from_secs(3), async {
                if code == 200 {
                    let response = reqwest::Client::builder()
                        .no_proxy()
                        .build()
                        .unwrap()
                        .get(base)
                        .send()
                        .await
                        .unwrap();
                    html_api_error(response, "").await
                } else {
                    ProviderClient::new(base, "")
                        .list_models()
                        .await
                        .unwrap_err()
                }
            })
            .await
            .expect("diagnostic reader waited for EOF");
            done.send(()).unwrap();
            server.await.unwrap();
            assert!(matches!(error, ProviderError::Http { status, ref body, .. }
                if status == code && body.contains("Gateway") && body.ends_with("[read limit reached]")));
        }
    }

    #[tokio::test]
    async fn list_models_requires_data_array() {
        for body in [r#"{"object":"list"}"#, r#"{"data":{"id":"x"}}"#, "not json"] {
            let (base, server) = catalog_fixture("200 OK", body.to_owned()).await;
            let error = ProviderClient::new(base, "k")
                .list_models()
                .await
                .unwrap_err();
            server.await.unwrap();
            assert!(
                matches!(error, ProviderError::Protocol(_)),
                "unexpected error for {body}: {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn list_models_transport_error_does_not_expose_url_credentials() {
        // Own the address until the request finishes. Releasing it before
        // dialing can send the GET to another test that binds the same port.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let client = ProviderClient::new(base, "sk-super-secret-key");
        let close_without_response = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut byte = [0];
            socket.read_exact(&mut byte).await.unwrap();
            assert_eq!(byte, [b'G']);
        };
        let (result, ()) = tokio::time::timeout(MODEL_CATALOG_TIMEOUT, async {
            tokio::join!(client.list_models(), close_without_response)
        })
        .await
        .expect("owned loopback connection should fail without an HTTP response");
        let error = result.unwrap_err();
        assert!(matches!(error, ProviderError::Transport(_)));
        let text = error.to_string();
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains("sk-super-secret-key"), "{text}");
    }
}

/// M3 §4.4 keepalive/stall regression: the first/next-content inactivity
/// deadline must *ignore* keepalives. Python `_lines_with_stall` (P0, live
/// 2026-10-12) forwards SSE comment lines but never lets them extend the
/// deadline: a gateway that politely pings while the upstream is wedged must
/// still stall. `data:` framing (including `data: ping` and empty-delta
/// heartbeats) is content evidence and does reset the clock.
#[cfg(test)]
mod m3_keepalive_parity_tests {
    use super::*;

    #[test]
    fn openai_comment_keepalives_do_not_reset_the_stall_clock() {
        let mut decoder = SseDecoder::default();
        let events = decoder
            .feed(b": keepalive\n\n: keepalive\n\ndata: ping\n\n")
            .unwrap();
        assert!(events.is_empty(), "{events:?}");
        // The three comment lines are forwarded/ignored; the `data:` line is
        // the only clock evidence.
        assert!(decoder.take_activity());
        let events = decoder.feed(b": keepalive\n\n: keepalive\n\n").unwrap();
        assert!(events.is_empty());
        assert!(
            !decoder.take_activity(),
            "a stream of comment keepalives must not extend the deadline"
        );
    }

    #[test]
    fn anthropic_comment_keepalives_do_not_reset_the_stall_clock() {
        let mut decoder = AnthropicSseDecoder::default();
        let events = decoder.feed(b": keepalive\n\n: keepalive\n\n").unwrap();
        assert!(events.is_empty());
        assert!(!decoder.take_activity());
        // `event:` framing and `data:` frames still count.
        decoder
            .feed(b"event: ping\ndata: {\"type\":\"ping\"}\n\n")
            .unwrap();
        assert!(decoder.take_activity());
    }

    #[test]
    fn responses_comment_keepalives_do_not_reset_the_stall_clock() {
        let mut decoder = ResponsesSseDecoder::default();
        let events = decoder.feed(b": keepalive\n\n: keepalive\n\n").unwrap();
        assert!(events.is_empty());
        assert!(!decoder.take_activity());
        decoder.feed(b"data: nope\n\n").unwrap();
        assert!(decoder.take_activity());
    }

    #[test]
    fn gemini_comment_keepalives_do_not_reset_the_stall_clock() {
        let mut decoder = GeminiSseDecoder::default();
        let events = decoder.feed(b": keepalive\n\n: keepalive\n\n").unwrap();
        assert!(events.is_empty());
        assert!(!decoder.take_activity());
        decoder
            .feed(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]}}]}\n\n")
            .unwrap();
        assert!(decoder.take_activity());
    }

    #[test]
    fn sse_comment_heartbeats_reset_stall_timer_across_all_decoders() {
        assert_eq!(FIRST_CONTENT_STALL_TIMEOUT, Duration::from_secs(120));
        assert_eq!(NEXT_CONTENT_STALL_TIMEOUT, Duration::from_secs(90));

        let mut openai = SseDecoder::default();
        assert!(openai.feed(b": keepalive\n\n").unwrap().is_empty());
        assert!(!openai.take_activity());
        assert!(openai.take_heartbeat());
        assert!(!openai.take_heartbeat());

        let mut anthropic = AnthropicSseDecoder::default();
        assert!(anthropic.feed(b": ping\n\n").unwrap().is_empty());
        assert!(!anthropic.take_activity());
        assert!(anthropic.take_heartbeat());

        let mut responses = ResponsesSseDecoder::default();
        assert!(responses.feed(b": keepalive\n\n").unwrap().is_empty());
        assert!(!responses.take_activity());
        assert!(responses.take_heartbeat());

        let mut gemini = GeminiSseDecoder::default();
        assert!(gemini.feed(b": keepalive\n\n").unwrap().is_empty());
        assert!(!gemini.take_activity());
        assert!(gemini.take_heartbeat());
    }
}

/// CAP-01 regression suite: tool-argument repair must be JSON-aware.
///
/// The legacy naive whole-string `.replace` chain corrupted string VALUES
/// (`"None.txt"` -> `"null.txt"`, `"echo True"` -> `"echo true"`, smart quotes
/// inside strings mangled) and the corrupted args were flagged `args_repaired`
/// and executed — a wrong-path/command safety hazard. These tests pin the
/// contract: only structural tokens outside string values are repaired, string
/// contents are never altered, ambiguous input is refused fail-closed, and the
/// error echo is bounded and redacted. Intentional difference from the Python
/// oracle (kern/client.py `repair_tool_args`): Python translates smart quotes
/// globally before its state pass, which breaks smart quotes inside string
/// values; Rust preserves them and refuses when it cannot repair safely.
#[cfg(test)]
mod cap01_tool_argument_repair_tests {
    use super::*;

    /// Assert a safe repair happened and return the repaired object.
    fn repaired_object(raw: &str) -> Value {
        let (value, repaired, error) = normalize_tool_arguments(raw);
        assert!(error.is_none(), "unexpected error for {raw:?}: {error:?}");
        assert!(repaired, "expected args_repaired=true for {raw:?}");
        assert!(value.is_object());
        value
    }

    /// Assert fail-closed refusal: empty object, no repair flag, an error.
    fn refused(raw: &str) -> String {
        let (value, repaired, error) = normalize_tool_arguments(raw);
        assert_eq!(value, Value::Object(Map::new()), "for {raw:?}");
        assert!(!repaired, "refusal must not flag args_repaired for {raw:?}");
        error.unwrap_or_else(|| panic!("expected refusal error for {raw:?}"))
    }

    #[test]
    fn none_inside_string_value_is_preserved() {
        let value = repaired_object(r#"{"path":"None.txt",}"#);
        assert_eq!(value["path"], "None.txt");
    }

    #[test]
    fn true_inside_string_value_is_preserved() {
        let value = repaired_object(r#"{"cmd":"echo True",}"#);
        assert_eq!(value["cmd"], "echo True");
    }

    #[test]
    fn false_inside_string_value_is_preserved() {
        let value = repaired_object(r#"{"flag":"False start",}"#);
        assert_eq!(value["flag"], "False start");
    }

    #[test]
    fn literal_lookalike_substring_inside_string_is_preserved() {
        let value = repaired_object(r#"{"a":"Nonexistent","b":None}"#);
        assert_eq!(value["a"], "Nonexistent");
        assert_eq!(value["b"], Value::Null);
    }

    #[test]
    fn smart_quotes_inside_straight_string_are_preserved() {
        let value = repaired_object("{\"note\":\"say “hi”\",}");
        assert_eq!(value["note"], "say “hi”");
    }

    #[test]
    fn smart_quotes_as_structural_delimiters_are_repaired() {
        let value = repaired_object("{“path”:“a”,}");
        assert_eq!(value["path"], "a");
    }

    #[test]
    fn mixed_straight_and_smart_structural_delimiters_are_repaired() {
        let value = repaired_object("{\"a\":“b”,}");
        assert_eq!(value["a"], "b");
    }

    #[test]
    fn python_literals_outside_strings_are_repaired() {
        let value = repaired_object(r#"{"a":None,"b":True,"c":False}"#);
        assert_eq!(value["a"], Value::Null);
        assert_eq!(value["b"], Value::Bool(true));
        assert_eq!(value["c"], Value::Bool(false));
    }

    #[test]
    fn literal_tokens_only_replace_whole_words_outside_strings() {
        // `Trueish` is not a JSON literal nor a Python literal token; the
        // repair must not rewrite it into `trueish` — refuse instead.
        refused(r#"{"a":Trueish}"#);
        let value = repaired_object(r#"{"a":"None","b":None}"#);
        assert_eq!(value["a"], "None");
        assert_eq!(value["b"], Value::Null);
    }

    #[test]
    fn trailing_comma_tokens_inside_strings_are_preserved() {
        let value = repaired_object(r#"{"a":"x,]y","b":"x,}y",}"#);
        assert_eq!(value["a"], "x,]y");
        assert_eq!(value["b"], "x,}y");
    }

    #[test]
    fn structural_trailing_commas_are_removed_in_objects_and_arrays() {
        let value = repaired_object(r#"{"a":[1,2,],}"#);
        assert_eq!(value["a"], serde_json::json!([1, 2]));
    }

    #[test]
    fn structural_trailing_comma_with_whitespace_is_removed() {
        let value = repaired_object("{\"a\":1 , }");
        assert_eq!(value["a"], 1);
    }

    #[test]
    fn nested_objects_and_arrays_keep_string_contents() {
        let value = repaired_object(r#"{"outer":{"inner":[None,True,{"s":"False"}],},}"#);
        assert_eq!(
            value["outer"]["inner"],
            serde_json::json!([null, true, {"s": "False"}])
        );
    }

    #[test]
    fn unicode_string_contents_are_untouched() {
        let value = repaired_object("{\"emoji\":\"🎉 None True False “”\",\"x\":None,}");
        assert_eq!(value["emoji"], "🎉 None True False “”");
        assert_eq!(value["x"], Value::Null);
    }

    #[test]
    fn escaped_quotes_inside_strings_are_respected() {
        let value = repaired_object(r#"{"a":"x\"None\"",}"#);
        assert_eq!(value["a"], "x\"None\"");
    }

    #[test]
    fn already_valid_json_is_returned_without_repair_flag() {
        let (value, repaired, error) =
            normalize_tool_arguments(r#"{"path":"None.txt","cmd":"echo True"}"#);
        assert!(error.is_none());
        assert!(!repaired, "valid JSON must not be flagged as repaired");
        assert_eq!(value["path"], "None.txt");
        assert_eq!(value["cmd"], "echo True");
    }

    #[test]
    fn duplicate_exact_pair_dedup_is_unchanged() {
        let value = repaired_object(r#"{"path":"a"}{"path":"a"}"#);
        assert_eq!(value["path"], "a");
    }

    #[test]
    fn genuinely_invalid_json_is_refused_fail_closed() {
        refused(r#"{"a":}"#);
        refused(r#"{"a":"unterminated}"#);
        refused("not json at all");
        refused(r#"{"a":1,,}"#);
        refused("");
    }

    #[test]
    fn non_object_json_is_refused() {
        let (value, repaired, error) = normalize_tool_arguments("[1,2]");
        assert_eq!(value, Value::Object(Map::new()));
        assert!(!repaired);
        assert_eq!(error.as_deref(), Some("tool arguments are not an object"));
    }

    #[test]
    fn ambiguous_smart_quoted_string_with_straight_quote_is_refused() {
        // A straight quote inside smart-quote delimiters cannot be assigned
        // unambiguously to content or structure; refuse rather than guess.
        refused("{“a”:“x\"y”,}");
    }

    #[test]
    fn nested_smart_quotes_inside_smart_string_are_refused() {
        // Smart-quote content inside smart-quote delimiters is ambiguous;
        // refuse fail-closed instead of guessing boundaries.
        refused("{“note”:“say “hi””,}");
    }

    #[test]
    fn error_echo_is_bounded() {
        let raw = format!("{{\"a\":\"{}\"", "A".repeat(100_000));
        let error = refused(&raw);
        assert!(
            error.chars().count() < 600,
            "error echo must be bounded, got {} chars",
            error.chars().count()
        );
        assert!(error.contains("[truncated]"), "{error}");
        assert!(error.starts_with("invalid tool arguments: "), "{error}");
    }

    #[test]
    fn error_echo_is_redacted() {
        let error = refused(r#"{"auth":"Bearer super-secret-token""#);
        assert!(!error.contains("super-secret-token"), "{error}");
        assert!(error.contains("[REDACTED]"), "{error}");
    }

    #[test]
    fn raw_control_chars_in_string_values_are_escaped_not_refused() {
        // Oracle parity (kern/client.py repair_tool_args escapes raw \n/\t/\r in
        // strings): a literal control char inside a string value has exactly one
        // semantics-preserving repair (JSON-escape it). Multi-line write/edit
        // content is a core workload; refusing it lost a safe repair the oracle
        // performs. Escaping changes the JSON encoding, never the string content.
        let value = repaired_object("{\"content\":\"line1\nline2\"}");
        assert_eq!(value["content"], "line1\nline2");
        let value = repaired_object("{\"content\":\"a\tb\rc\"}");
        assert_eq!(value["content"], "a\tb\rc");
        // Combined with a structural trailing comma.
        let value = repaired_object("{\"content\":\"x\ny\",}");
        assert_eq!(value["content"], "x\ny");
        // Already-escaped control sequences pass through unflagged (no raw control).
        let (value, repaired, error) = normalize_tool_arguments(r#"{"content":"x\ny"}"#);
        assert!(error.is_none());
        assert!(!repaired);
        assert_eq!(value["content"], "x\ny");
    }

    #[test]
    fn error_echo_stays_bounded_after_redaction_expansion() {
        // Redaction expands short markers ("sk-" -> "[REDACTED]"); the echo must
        // be re-bounded AFTER redaction so the documented 512-char limit holds
        // (24-char prefix + <=512 echo + <=12-char truncation suffix = <=548).
        let raw = format!("{{\"a\":\"{}\"", "sk-,".repeat(400));
        let error = refused(&raw);
        assert!(
            error.chars().count() <= 548,
            "echo must stay bounded after redaction, got {} chars",
            error.chars().count()
        );
        assert!(error.starts_with("invalid tool arguments: "), "{error}");
    }

    #[tokio::test]
    async fn valid_user_image_media_serializes_across_all_providers() {
        let png_b64 = "iVBORw0KGgo=";
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: "Inspect this screenshot.".into(),
            media: Some(vec![MediaPart {
                media_type: "image/png".into(),
                data: png_b64.into(),
            }]),
            ..Default::default()
        }];

        for protocol in TEST_PROTOCOLS {
            let (base, server) = chat_body_fixture(protocol, ChatEntrypoint::ProtocolOptions).await;
            let client = fixture_client(base, protocol);
            call_fixture_chat(
                &client,
                ChatEntrypoint::ProtocolOptions,
                protocol,
                messages.clone(),
                &RequestOptions::default(),
            )
            .await
            .unwrap();
            let body = server.await.unwrap();
            match protocol {
                ProviderProtocol::OpenAi => {
                    assert_eq!(
                        body["messages"][0]["content"],
                        serde_json::json!([
                            {"type": "text", "text": "Inspect this screenshot."},
                            {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{png_b64}")}},
                        ])
                    );
                }
                ProviderProtocol::OpenAiResponses => {
                    assert_eq!(
                        body["input"][0]["content"],
                        serde_json::json!([
                            {"type": "input_text", "text": "Inspect this screenshot."},
                            {"type": "input_image", "image_url": format!("data:image/png;base64,{png_b64}")},
                        ])
                    );
                }
                ProviderProtocol::Anthropic => {
                    assert_eq!(
                        body["messages"][0]["content"],
                        serde_json::json!([
                            {"type": "text", "text": "Inspect this screenshot."},
                            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": png_b64}},
                        ])
                    );
                }
                ProviderProtocol::Gemini => {
                    assert_eq!(
                        body["contents"][0]["parts"],
                        serde_json::json!([
                            {"text": "Inspect this screenshot."},
                            {"inlineData": {"mimeType": "image/png", "data": png_b64}},
                        ])
                    );
                }
            }
        }

        // Stateless OpenAI Responses route serializes user media identically.
        let (base, server) = chat_body_fixture(
            ProviderProtocol::OpenAiResponses,
            ChatEntrypoint::ProtocolOptions,
        )
        .await;
        let client = fixture_client(base, ProviderProtocol::OpenAiResponses)
            .with_stateless_tools(ResponseHistory::default());
        call_fixture_chat(
            &client,
            ChatEntrypoint::ProtocolOptions,
            ProviderProtocol::OpenAiResponses,
            messages,
            &RequestOptions::default(),
        )
        .await
        .unwrap();
        let body = server.await.unwrap();
        assert_eq!(
            body["input"][0]["content"],
            serde_json::json!([
                {"type": "input_text", "text": "Inspect this screenshot."},
                {"type": "input_image", "image_url": format!("data:image/png;base64,{png_b64}")},
            ])
        );
    }

    // Merge seam (provider-lane fix pass): the parity regression module is
    // included here so its `use super::*` resolves against this module's full
    // scope (decoders, leak/minimax filters, `Duration`/`timeout`), where a
    // crate-root module would lose those names. The lane left the file
    // unwired; this is the minimal wiring that compiles and runs its tests.
    include!("parity_provider_fix_tests.rs");
    // F6a2: projected-layout wire tests. Included here for the same reason as
    // the parity seam (module scope: the loopback fixture helpers and the
    // decoders live in this `tests` module).
    include!("f6a2_provider_tests.rs");
}
