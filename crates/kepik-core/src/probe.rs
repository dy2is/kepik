//! Single-request capability probe (P2: M3 groundwork, pure kepik-core).
//!
//! `probe_once` measures ONE model with ONE billable request: the marker
//! (`Reply with exactly: KEPIK-OK`, max output 256) and the echo tool ride the
//! SAME stream, so evidence is read from one pass and there is no capability
//! ladder. Catalog limits land in the profile from the caller-supplied slice
//! (zero extra requests). No retry happens inside the probe; every failure is
//! classified for the supervisor's probe-failure counter.
//!
//! TEST-LANE GUARD (design §5): the probe path reads NO environment, and the
//! probe may NEVER run from tests against a real provider — the request seam
//! is the [`ProbeTransport`] trait, whose only in-crate non-network
//! implementation for tests is the scripted provider (`engine/scripted_provider.rs`,
//! normalized streams/errors, zero network). Production uses
//! `impl ProbeTransport for ProviderClient`.

use crate::caps::CapabilityProfile;
use crate::provider::{
    ChatMessage, FinishReason, ModelEntry, ProviderClient, ProviderError, ProviderEvent,
    ProviderProtocol, ProviderStream, RequestOptions, ToolSchema,
};
use futures_util::future::BoxFuture;
use futures_util::StreamExt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::time::timeout;

/// The single base probe prompt (design §6.1): the marker request.
pub const PROBE_MARKER_PROMPT: &str = "Reply with exactly: KEPIK-OK";
/// The exact marker the visible text must match (case-sensitive, after trim).
pub const PROBE_MARKER: &str = "KEPIK-OK";
/// Billable-cheap bound for the probe request (Python ladder steps 1-2: 256).
pub const PROBE_MAX_OUTPUT_TOKENS: u64 = 256;
/// Probe total deadline (design §4.3).
pub const PROBE_TOTAL_DEADLINE: Duration = Duration::from_secs(30);
/// Probe content-stall clock (design §4.3): overrides the turn's 60/45 s stall
/// waits for EVERY inter-event wait inside the probe.
pub const PROBE_FIRST_CONTENT_STALL: Duration = Duration::from_secs(15);

/// The one echo tool the probe declares (design §6.1: rides the SAME request
/// as the marker — no ladder, no second request).
pub fn echo_tool_schema() -> ToolSchema {
    ToolSchema {
        name: "echo".to_string(),
        description: "Echo text back.".to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": { "text": { "type": "string" } },
            "required": ["text"],
        }),
    }
}

/// Diagnostic protocol spelling recorded in the profile. Behavior never forks
/// on this string (routing used the resolved enum before transport).
pub fn protocol_name(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::OpenAi => "openai",
        ProviderProtocol::OpenAiResponses => "openai_responses",
        ProviderProtocol::Anthropic => "anthropic",
        ProviderProtocol::Gemini => "gemini",
    }
}

/// Injected probe clocks. The environment is read NOWHERE in this module —
/// deadlines arrive from the caller; `KERN_*` env wiring is a later slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeConfig {
    pub total_deadline: Duration,
    pub first_content_stall: Duration,
    pub max_output_tokens: u64,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            total_deadline: PROBE_TOTAL_DEADLINE,
            first_content_stall: PROBE_FIRST_CONTENT_STALL,
            max_output_tokens: PROBE_MAX_OUTPUT_TOKENS,
        }
    }
}

/// The provider seam a probe needs: protocol resolution + one streaming chat
/// call with options. Production is [`ProviderClient`]; tests are the scripted
/// provider (never a real endpoint).
pub trait ProbeTransport: Send + Sync {
    fn resolved_protocol(&self, model: &str) -> Result<ProviderProtocol, ProviderError>;
    fn stream_chat<'a>(
        &'a self,
        protocol: ProviderProtocol,
        model: String,
        messages: Vec<ChatMessage>,
        options: &'a RequestOptions,
    ) -> BoxFuture<'a, Result<ProviderStream, ProviderError>>;
}

impl ProbeTransport for ProviderClient {
    fn resolved_protocol(&self, model: &str) -> Result<ProviderProtocol, ProviderError> {
        ProviderClient::resolved_protocol(self, model)
    }

    fn stream_chat<'a>(
        &'a self,
        protocol: ProviderProtocol,
        model: String,
        messages: Vec<ChatMessage>,
        options: &'a RequestOptions,
    ) -> BoxFuture<'a, Result<ProviderStream, ProviderError>> {
        Box::pin(self.stream_chat_with_protocol_options(protocol, model, messages, options))
    }
}

/// Result of ONE probe attempt. `Measured` carries the capability profile the
/// supervisor persists; `Failed` carries the classification that feeds the
/// breaker's probe-failure counter (design §4.1/§6.2).
#[derive(Debug, Clone, PartialEq)]
pub enum ProbeOutcome {
    Measured(Box<CapabilityProfile>),
    Failed(ProbeFailure),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeFailure {
    pub model: String,
    pub error: String,
    pub classification: ProbeFailureClass,
    pub ttft: Option<f64>,
    pub total_s: f64,
    pub protocol: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProbeFailureClass {
    /// Stream ended cleanly but the visible text did not match the marker.
    MarkerMismatch,
    /// The probe's OWN total deadline fired.
    Timeout,
    /// Provider-reported stall, or the probe's own stall clock.
    Stall {
        phase: &'static str,
        seconds: u64,
    },
    Transport,
    Http {
        status: u16,
    },
    Protocol(String),
    Configuration(String),
    /// The stream reported a provider error event mid-flight.
    StreamError(String),
}

impl ProbeFailureClass {
    pub fn from_provider_error(error: &ProviderError) -> Self {
        match error {
            ProviderError::Transport(_) => Self::Transport,
            ProviderError::Http { status, .. } => Self::Http { status: *status },
            ProviderError::Stall { phase, seconds } => Self::Stall {
                phase,
                seconds: *seconds,
            },
            ProviderError::Protocol(message) => Self::Protocol(message.clone()),
            ProviderError::Configuration(message) => Self::Configuration(message.clone()),
            ProviderError::Incomplete(message) => Self::StreamError(message.clone()),
            ProviderError::Responses(_) | ProviderError::UsageLimit { .. } => {
                match error.http_status() {
                    Some(status) => Self::Http { status },
                    None => Self::StreamError(error.to_string()),
                }
            }
        }
    }

    /// Classes that feed the supervisor's probe-failure backoff counter.
    /// Marker mismatches and deterministic local faults do NOT trip the
    /// breaker; HTTP statuses follow the ordinary retry policy (429 and 5xx).
    pub fn feeds_probe_failure(&self) -> bool {
        match self {
            Self::MarkerMismatch | Self::Protocol(_) | Self::Configuration(_) => false,
            Self::Timeout | Self::Stall { .. } | Self::Transport | Self::StreamError(_) => true,
            Self::Http { status } => *status == 429 || (500..=599).contains(status),
        }
    }
}

/// Probe one model with ONE request against `client` (which is expected to be
/// a [`ProviderClient`] in production). Catalog limits are caller-supplied and
/// land in the profile with ZERO extra requests.
pub async fn probe_once<T: ProbeTransport + ?Sized>(
    client: &T,
    model: &str,
    catalog: &[ModelEntry],
) -> ProbeOutcome {
    probe_once_with_config(client, model, catalog, &ProbeConfig::default()).await
}

/// [`probe_once`] with injected clocks (test seam; the same code path).
pub async fn probe_once_with_config<T: ProbeTransport + ?Sized>(
    client: &T,
    model: &str,
    catalog: &[ModelEntry],
    config: &ProbeConfig,
) -> ProbeOutcome {
    let started = Instant::now();
    let protocol = match client.resolved_protocol(model) {
        Ok(protocol) => protocol,
        Err(error) => {
            return failure(
                model,
                ProbeFailureClass::from_provider_error(&error),
                error.to_string(),
                None,
                None,
                started,
            );
        }
    };
    // The TOTAL deadline bounds request opening + the whole stream; the
    // first-content stall clock bounds every inter-event wait inside.
    let attempt = consume_once(client, protocol, model, catalog, config, started);
    match timeout(config.total_deadline, attempt).await {
        Err(_elapsed) => failure(
            model,
            ProbeFailureClass::Timeout,
            format!(
                "probe timed out after {}s (total deadline)",
                config.total_deadline.as_secs()
            ),
            None,
            Some(protocol),
            started,
        ),
        Ok(outcome) => outcome,
    }
}

async fn consume_once<T: ProbeTransport + ?Sized>(
    client: &T,
    protocol: ProviderProtocol,
    model: &str,
    catalog: &[ModelEntry],
    config: &ProbeConfig,
    started: Instant,
) -> ProbeOutcome {
    let messages = vec![ChatMessage {
        role: "user".to_string(),
        content: PROBE_MARKER_PROMPT.to_string(),
        ..ChatMessage::default()
    }];
    // ONE request: the echo tool rides the SAME stream as the marker.
    let options = RequestOptions {
        tools: vec![echo_tool_schema()],
        max_output_tokens: Some(config.max_output_tokens),
        reasoning: None,
    };
    let mut stream = match client
        .stream_chat(protocol, model.to_string(), messages, &options)
        .await
    {
        Ok(stream) => stream,
        Err(error) => {
            return failure(
                model,
                ProbeFailureClass::from_provider_error(&error),
                error.to_string(),
                None,
                Some(protocol),
                started,
            );
        }
    };
    let mut text = String::new();
    let mut ttft: Option<Duration> = None;
    let mut native_tools = false;
    let mut finish = None;
    loop {
        let stall_seconds = config.first_content_stall.as_secs().max(1);
        let item = match timeout(config.first_content_stall, stream.next()).await {
            Err(_elapsed) => {
                return failure(
                    model,
                    ProbeFailureClass::Stall {
                        phase: if ttft.is_some() {
                            "next content"
                        } else {
                            "first content"
                        },
                        seconds: stall_seconds,
                    },
                    format!(
                        "probe stream stalled during {} after {}s",
                        if ttft.is_some() {
                            "next content"
                        } else {
                            "first content"
                        },
                        stall_seconds
                    ),
                    ttft.map(seconds_round2),
                    Some(protocol),
                    started,
                );
            }
            Ok(None) => break,
            Ok(Some(Ok(event))) => event,
            Ok(Some(Err(error))) => {
                return failure(
                    model,
                    ProbeFailureClass::from_provider_error(&error),
                    error.to_string(),
                    ttft.map(seconds_round2),
                    Some(protocol),
                    started,
                );
            }
        };
        match item {
            ProviderEvent::Text(chunk) => {
                if ttft.is_none() {
                    ttft = Some(started.elapsed());
                }
                text.push_str(&chunk);
            }
            // A call to the declared echo tool — even with junk arguments —
            // evidences native-tool support (design §6.2). A different name
            // is not evidence that this route honored the offered schema.
            ProviderEvent::ToolCall(call) if call.name == "echo" => {
                native_tools = true;
            }
            ProviderEvent::ToolCall(_) => {}
            ProviderEvent::Error(message) => {
                return failure(
                    model,
                    ProbeFailureClass::StreamError(message.clone()),
                    message,
                    ttft.map(seconds_round2),
                    Some(protocol),
                    started,
                );
            }
            ProviderEvent::Finish(reason) => finish = Some(reason),
            ProviderEvent::Thinking { .. }
            | ProviderEvent::Artifact(_)
            | ProviderEvent::Usage(_)
            | ProviderEvent::FinishMetadata(_)
            | ProviderEvent::Done => {}
        }
    }
    // Clean end of stream: the marker is REQUIRED (case-sensitive, exact
    // after trim) — intentional defect-fix divergence from Python's
    // any-non-empty-text acceptance (design §6.2, known-difference probe/
    // marker-required).
    if text.trim() != PROBE_MARKER {
        return failure(
            model,
            ProbeFailureClass::MarkerMismatch,
            format!("probe marker mismatch (expected {PROBE_MARKER})"),
            ttft.map(seconds_round2),
            Some(protocol),
            started,
        );
    }
    if !matches!(finish, Some(FinishReason::Stop | FinishReason::ToolCalls)) {
        let message = "probe stream ended without a successful finish".to_owned();
        return failure(
            model,
            ProbeFailureClass::StreamError(message.clone()),
            message,
            ttft.map(seconds_round2),
            Some(protocol),
            started,
        );
    }
    // Catalog limits land WITHOUT any extra request: the caller-supplied
    // slice is the one cheap no-model-call source (design §6.2).
    let limits = catalog_entry(catalog, model)
        .map(ModelEntry::limits)
        .unwrap_or_default();
    let context_length = limits.window();
    ProbeOutcome::Measured(Box::new(CapabilityProfile {
        model: model.to_string(),
        ok: true,
        error: String::new(),
        ttft: ttft.map(seconds_round2),
        total_s: Some(seconds_round2(started.elapsed())),
        ts: Some(unix_now()),
        protocol: Some(protocol_name(protocol).to_string()),
        native_tools: Some(native_tools),
        py_repl: None,
        vision: None,
        context_length,
        max_output_tokens: limits.max_output_tokens,
        limits_source: context_length
            .or(limits.max_output_tokens)
            .map(|_| "provider catalog".to_string()),
        calibration: None,
        suspected_ts: None,
    }))
}

fn catalog_entry<'a>(catalog: &'a [ModelEntry], model: &str) -> Option<&'a ModelEntry> {
    catalog.iter().find(|entry| entry.id == model)
}

#[allow(clippy::too_many_arguments)]
fn failure(
    model: &str,
    classification: ProbeFailureClass,
    error: String,
    ttft: Option<f64>,
    protocol: Option<ProviderProtocol>,
    started: Instant,
) -> ProbeOutcome {
    ProbeOutcome::Failed(ProbeFailure {
        model: model.to_string(),
        error,
        classification,
        ttft,
        total_s: seconds_round2(started.elapsed()),
        protocol: protocol.map(protocol_name).map(str::to_string),
    })
}

/// Python-parity rounding for ttft/total_s (`round(x, 2)`).
fn seconds_round2(elapsed: Duration) -> f64 {
    (elapsed.as_secs_f64() * 100.0).round() / 100.0
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::scripted_provider::ScriptedProvider;
    use crate::provider::{
        ChatMessage, FinishReason, ModelEntry, ProviderError, ProviderEvent, ProviderProtocol,
        ProviderStream, ToolCall, ToolSchema,
    };
    use futures_util::future::BoxFuture;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    const ECHO_TOOL: &str = "echo";

    fn text_event(text: &str) -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::Text(text.to_string()))
    }

    fn finish_event() -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::Finish(FinishReason::Stop))
    }

    fn echo_call(name: &str, arguments: serde_json::Value) -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::ToolCall(ToolCall {
            id: "call-1".to_string(),
            name: name.to_string(),
            arguments,
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        }))
    }

    fn http_error(status: u16) -> Result<ProviderEvent, ProviderError> {
        Err(ProviderError::Http {
            retry_after: None,
            status,
            body: "scripted upstream error".to_string(),
        })
    }

    /// Test-side transport: wraps the EXISTING scripted provider seam
    /// (`engine/scripted_provider.rs`, unedited) and additionally captures
    /// every RequestOptions the probe hands over, so the request-shape
    /// contract (tools / max_output / messages) is observable in tests.
    #[derive(Clone, Copy)]
    enum OpenFault {
        Http { status: u16, body: &'static str },
    }

    #[derive(Debug, Clone)]
    struct CapturedRequest {
        protocol: ProviderProtocol,
        model: String,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolSchema>,
        max_output_tokens: Option<u64>,
        has_reasoning: bool,
    }

    struct ScriptedProbeTransport {
        provider: ScriptedProvider,
        protocol: ProviderProtocol,
        seen: Arc<Mutex<Vec<CapturedRequest>>>,
        open_fault: Option<OpenFault>,
        /// (first-event delay, later-event delay) — the stall controller.
        envelope: Option<(Duration, Duration)>,
    }

    impl ScriptedProbeTransport {
        fn new(provider: ScriptedProvider, protocol: ProviderProtocol) -> Self {
            Self {
                provider,
                protocol,
                seen: Arc::new(Mutex::new(Vec::new())),
                open_fault: None,
                envelope: None,
            }
        }

        fn with_envelope(
            provider: ScriptedProvider,
            protocol: ProviderProtocol,
            first: Duration,
            rest: Duration,
        ) -> Self {
            let mut transport = Self::new(provider, protocol);
            transport.envelope = Some((first, rest));
            transport
        }

        fn with_open_fault(mut self, fault: OpenFault) -> Self {
            self.open_fault = Some(fault);
            self
        }

        fn captured(&self) -> Vec<CapturedRequest> {
            self.seen.lock().expect("capture lock poisoned").clone()
        }
    }

    impl ProbeTransport for ScriptedProbeTransport {
        fn resolved_protocol(&self, _model: &str) -> Result<ProviderProtocol, ProviderError> {
            Ok(self.protocol)
        }

        fn stream_chat<'a>(
            &'a self,
            protocol: ProviderProtocol,
            model: String,
            messages: Vec<ChatMessage>,
            options: &'a crate::provider::RequestOptions,
        ) -> BoxFuture<'a, Result<ProviderStream, ProviderError>> {
            Box::pin(async move {
                self.seen
                    .lock()
                    .expect("capture lock poisoned")
                    .push(CapturedRequest {
                        protocol,
                        model: model.clone(),
                        messages: messages.clone(),
                        tools: options.tools.clone(),
                        max_output_tokens: options.max_output_tokens,
                        has_reasoning: options.reasoning.is_some(),
                    });
                if let Some(fault) = self.open_fault {
                    return Err(match fault {
                        OpenFault::Http { status, body } => ProviderError::Http {
                            retry_after: None,
                            status,
                            body: body.to_string(),
                        },
                    });
                }
                let stream = self.provider.stream(model.clone(), messages.clone())?;
                match self.envelope {
                    None => Ok(stream),
                    Some((first, rest)) => {
                        let delayed = stream.enumerate().then(move |(index, item)| {
                            let wait = if index == 0 { first } else { rest };
                            async move {
                                tokio::time::sleep(wait).await;
                                item
                            }
                        });
                        Ok(Box::pin(delayed) as ProviderStream)
                    }
                }
            })
        }
    }

    fn marker_text() -> String {
        "Reply with exactly: KEPIK-OK".to_string()
    }

    async fn capture_ok(protocol: ProviderProtocol) -> (ScriptedProbeTransport, ProbeOutcome) {
        let provider =
            ScriptedProvider::new(protocol, [vec![text_event("KEPIK-OK"), finish_event()]]);
        let client = ScriptedProbeTransport::new(provider, protocol);
        let outcome = probe_once(&client, "test-model", &[]).await;
        (client, outcome)
    }

    #[tokio::test]
    async fn single_request_max_tokens_256_and_one_echo_tool() {
        let (client, outcome) = capture_ok(ProviderProtocol::OpenAiResponses).await;
        assert!(matches!(outcome, ProbeOutcome::Measured(_)));
        let captured = client.captured();
        assert_eq!(captured.len(), 1, "the probe must make exactly ONE request");
        let request = &captured[0];
        assert_eq!(request.protocol, ProviderProtocol::OpenAiResponses);
        assert_eq!(request.model, "test-model");
        assert_eq!(request.messages.len(), 1, "exactly one message");
        assert_eq!(request.messages[0].role, "user");
        assert_eq!(request.messages[0].content, marker_text());
        assert_eq!(request.tools.len(), 1, "exactly ONE tool: the echo tool");
        let echo = &request.tools[0];
        assert_eq!(echo.name, ECHO_TOOL);
        assert_eq!(echo.description, "Echo text back.");
        assert_eq!(
            echo.input_schema,
            json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            })
        );
        assert_eq!(
            request.max_output_tokens,
            Some(256),
            "the probe request must carry max_output 256"
        );
        assert!(!request.has_reasoning, "the probe sets no reasoning config");
        // The scripted provider sees the SAME single request.
        assert_eq!(client.provider.requests().len(), 1);
    }

    #[tokio::test]
    async fn marker_required_ok() {
        let (_, outcome) = capture_ok(ProviderProtocol::Anthropic).await;
        let ProbeOutcome::Measured(profile) = outcome else {
            panic!("a stream yielding exactly the marker must be ok");
        };
        assert!(profile.ok);
        assert_eq!(profile.error, "");
        assert_eq!(profile.native_tools, Some(false), "no tool call in script");
        assert_eq!(profile.protocol.as_deref(), Some("anthropic"));
        assert!(profile.ttft.is_some() && profile.total_s.is_some());
        assert!(profile.ts.is_some());
        assert_eq!(profile.suspected_ts, None);
    }

    #[tokio::test]
    async fn marker_mismatch_is_not_ok() {
        for reply in ["KEPIK-OK extra", "hello", "KEPIK-O"] {
            let provider = ScriptedProvider::new(
                ProviderProtocol::Anthropic,
                [vec![text_event(reply), finish_event()]],
            );
            let client = ScriptedProbeTransport::new(provider, ProviderProtocol::Anthropic);
            let outcome = probe_once(&client, "test-model", &[]).await;
            let ProbeOutcome::Failed(failure) = outcome else {
                panic!("reply {reply:?} must not pass the marker check");
            };
            assert_eq!(failure.classification, ProbeFailureClass::MarkerMismatch);
            assert_eq!(
                failure.error, "probe marker mismatch (expected KEPIK-OK)",
                "the exact error contract of design §6.2"
            );
        }
        // A stream ending with NO text at all is a degenerate mismatch, not a
        // success and not a panic.
        let provider = ScriptedProvider::new(ProviderProtocol::Anthropic, [vec![finish_event()]]);
        let client = ScriptedProbeTransport::new(provider, ProviderProtocol::Anthropic);
        let outcome = probe_once(&client, "test-model", &[]).await;
        let ProbeOutcome::Failed(failure) = outcome else {
            panic!("empty stream must be a mismatch");
        };
        assert_eq!(failure.classification, ProbeFailureClass::MarkerMismatch);
        assert_eq!(failure.ttft, None);
        assert_eq!(failure.protocol.as_deref(), Some("anthropic"));
    }

    #[tokio::test]
    async fn echo_toolcall_evidences_native_tools() {
        // A call with even a junk argument counts for CAPABILITY (the echo
        // evidence only proves the model can emit tool calls on this route).
        let script = vec![
            text_event("KEPIK-OK"),
            echo_call(ECHO_TOOL, json!({"nonsense": true})),
            finish_event(),
        ];
        let provider = ScriptedProvider::new(ProviderProtocol::OpenAiResponses, [script]);
        let client = ScriptedProbeTransport::new(provider, ProviderProtocol::OpenAiResponses);
        let outcome = probe_once(&client, "test-model", &[]).await;
        let ProbeOutcome::Measured(profile) = outcome else {
            panic!("marker stream with echo call must be ok");
        };
        assert_eq!(profile.native_tools, Some(true));
        // One request carried BOTH the marker and the tool evidence.
        assert_eq!(client.captured().len(), 1);
    }

    #[tokio::test]
    async fn catalog_limits_land_in_profile_without_extra_requests() {
        let catalog = [
            ModelEntry {
                id: "test-model".to_string(),
                context_length: Some(128000),
                max_input_tokens: None,
                max_output_tokens: Some(16384),
            },
            ModelEntry {
                id: "unrelated".to_string(),
                context_length: Some(1),
                max_input_tokens: None,
                max_output_tokens: Some(2),
            },
        ];
        let provider = ScriptedProvider::new(
            ProviderProtocol::OpenAiResponses,
            [vec![text_event("KEPIK-OK"), finish_event()]],
        );
        let client = ScriptedProbeTransport::new(provider, ProviderProtocol::OpenAiResponses);
        let outcome = probe_once(&client, "test-model", &catalog).await;
        let ProbeOutcome::Measured(profile) = outcome else {
            panic!("expected measured");
        };
        assert_eq!(profile.context_length, Some(128000));
        assert_eq!(profile.max_output_tokens, Some(16384));
        assert_eq!(
            profile.limits_source.as_deref(),
            Some("provider catalog"),
            "limits come from the catalog, not from an extra probe request"
        );
        assert_eq!(
            client.captured().len(),
            1,
            "context limits must land with ZERO extra requests (the catalog slice is caller-supplied)"
        );
    }

    #[tokio::test]
    async fn transport_error_classifies_and_feeds_probe_failure() {
        for status in [429u16, 500u16] {
            let provider = ScriptedProvider::new(
                ProviderProtocol::OpenAiResponses,
                [vec![http_error(status)]],
            );
            let client = ScriptedProbeTransport::new(provider, ProviderProtocol::OpenAiResponses);
            let outcome = probe_once(&client, "test-model", &[]).await;
            let ProbeOutcome::Failed(failure) = outcome else {
                panic!("HTTP {status} must fail the probe");
            };
            assert_eq!(failure.classification, ProbeFailureClass::Http { status });
            assert!(
                failure.classification.feeds_probe_failure(),
                "rate-limit and server errors feed the probe-failure counter"
            );
            assert_eq!(client.captured().len(), 1, "one attempt, no retry");
        }
        // A provider-reported stall is a transport fault too.
        let stalled = ScriptedProvider::new(
            ProviderProtocol::OpenAiResponses,
            [vec![Err(ProviderError::Stall {
                phase: "first content",
                seconds: 15,
            })]],
        );
        let stalled_client =
            ScriptedProbeTransport::new(stalled, ProviderProtocol::OpenAiResponses);
        let ProbeOutcome::Failed(stall_failure) =
            probe_once(&stalled_client, "test-model", &[]).await
        else {
            panic!("scripted stall must fail the probe");
        };
        assert_eq!(
            stall_failure.classification,
            ProbeFailureClass::Stall {
                phase: "first content",
                seconds: 15
            }
        );
        assert!(
            stall_failure.classification.feeds_probe_failure(),
            "stalls feed the probe-failure counter"
        );
        // A marker mismatch is a capability verdict, not a transport fault:
        // it must NOT feed the breaker's probe_failure counter.
        let mismatched = ScriptedProvider::new(
            ProviderProtocol::Anthropic,
            [vec![text_event("nope"), finish_event()]],
        );
        let mismatched_client =
            ScriptedProbeTransport::new(mismatched, ProviderProtocol::Anthropic);
        let ProbeOutcome::Failed(mismatch) =
            probe_once(&mismatched_client, "test-model", &[]).await
        else {
            panic!("expected mismatch");
        };
        assert!(!mismatch.classification.feeds_probe_failure());
        // A transport fault at stream-open (no stream at all) classifies the
        // same way: it is a probe failure, not a panic.
        let faulted = ScriptedProvider::new(
            ProviderProtocol::OpenAiResponses,
            [Vec::<Result<ProviderEvent, ProviderError>>::new()],
        );
        let faulted_client =
            ScriptedProbeTransport::new(faulted, ProviderProtocol::OpenAiResponses)
                .with_open_fault(OpenFault::Http {
                    status: 503,
                    body: "unreachable",
                });
        let ProbeOutcome::Failed(open_failure) =
            probe_once(&faulted_client, "test-model", &[]).await
        else {
            panic!("open fault must fail the probe");
        };
        assert_eq!(
            open_failure.classification,
            ProbeFailureClass::Http { status: 503 }
        );
        assert!(open_failure.classification.feeds_probe_failure());
        assert_eq!(faulted_client.captured().len(), 1);
    }

    #[tokio::test]
    async fn total_deadline_30s_first_content_15s() {
        // The shipped defaults are the design §4.3 contract values.
        let defaults = ProbeConfig::default();
        assert_eq!(defaults.total_deadline, Duration::from_secs(30));
        assert_eq!(defaults.first_content_stall, Duration::from_secs(15));
        // Behavioral proof with fast injected clocks (same wrapper code):
        // (a) the TOTAL deadline terminates a probe that receives nothing.
        let silent = ScriptedProvider::new(
            ProviderProtocol::OpenAiResponses,
            [vec![text_event("KEPIK-OK"), finish_event()]],
        );
        let stalled_client = ScriptedProbeTransport::with_envelope(
            silent,
            ProviderProtocol::OpenAiResponses,
            Duration::from_secs(5),
            Duration::from_secs(0),
        );
        let clock = Instant::now();
        let outcome = probe_once_with_config(
            &stalled_client,
            "test-model",
            &[],
            &ProbeConfig {
                total_deadline: Duration::from_secs(1),
                first_content_stall: Duration::from_secs(10),
                max_output_tokens: 256,
            },
        )
        .await;
        let elapsed = clock.elapsed();
        let ProbeOutcome::Failed(total_failure) = outcome else {
            panic!("a provider that never answers must fail the probe");
        };
        assert_eq!(total_failure.classification, ProbeFailureClass::Timeout);
        assert!(
            elapsed < Duration::from_secs(3),
            "the total deadline must fire, not the 5 s scripted silence"
        );
        // (b) the first-content stall clock: content arrived, then silence —
        // the probe bails instead of hanging on a dead stream.
        let trailing = ScriptedProvider::new(
            ProviderProtocol::OpenAiResponses,
            [vec![text_event("KEPIK-OK"), finish_event()]],
        );
        let trailing_client = ScriptedProbeTransport::with_envelope(
            trailing,
            ProviderProtocol::OpenAiResponses,
            Duration::from_secs(0),
            Duration::from_secs(5),
        );
        let clock = Instant::now();
        let outcome = probe_once_with_config(
            &trailing_client,
            "test-model",
            &[],
            &ProbeConfig {
                total_deadline: Duration::from_secs(10),
                first_content_stall: Duration::from_millis(300),
                max_output_tokens: 256,
            },
        )
        .await;
        let elapsed = clock.elapsed();
        let ProbeOutcome::Failed(stall_failure) = outcome else {
            panic!("a stream that goes silent after first content must fail the probe");
        };
        assert_eq!(
            stall_failure.classification,
            ProbeFailureClass::Stall {
                phase: "next content",
                // The stall clock sponsors the classification; 300 ms maps to
                // a 1 s floor (the same floor as the provider's own stall
                // error seconds).
                seconds: 1
            }
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "the stall clock must fire, not the 5 s scripted silence"
        );
    }

    #[tokio::test]
    async fn no_retry_inside_probe() {
        let provider = ScriptedProvider::new(
            ProviderProtocol::Anthropic,
            [
                vec![http_error(500)],
                vec![text_event("KEPIK-OK"), finish_event()],
            ],
        );
        let client = ScriptedProbeTransport::new(provider, ProviderProtocol::Anthropic);
        let outcome = probe_once(&client, "test-model", &[]).await;
        assert!(matches!(outcome, ProbeOutcome::Failed(_)));
        // A probe that retried would consume the second scripted response and
        // succeed. It must NOT: one attempt, one classification.
        assert_eq!(client.provider.requests().len(), 1);
        assert_eq!(client.captured().len(), 1);
    }
}
