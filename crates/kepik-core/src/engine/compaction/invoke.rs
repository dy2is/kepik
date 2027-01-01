//! One private compression attempt on the active provider route.

use crate::cancellation::TurnCancellation;
use crate::engine::TokenTally;
use crate::provider::{
    verified_peak_reasoning, ChatMessage, FinishReason, ProviderClient, ProviderError,
    ProviderEvent, ProviderProtocol, ProviderStream, ReasoningConfig, ReasoningEffort,
    RequestContextUsage, RequestOptions,
};
use futures_util::StreamExt;
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

const MAX_TEXT_BYTES: usize = 12 * 1024;

pub(super) struct Outcome {
    /// Stream creation was attempted. The provider may already have billed it.
    pub(super) dispatched: bool,
    pub(super) result: Result<String, &'static str>,
    pub(super) usage: RequestContextUsage,
    pub(super) tokens: u64,
}

impl Outcome {
    fn skipped(reason: &'static str) -> Self {
        Self {
            dispatched: false,
            result: Err(reason),
            usage: RequestContextUsage::default(),
            tokens: 0,
        }
    }
}

/// Responses and Gemini count hidden reasoning against the output cap. A cap
/// sized for the visible JSON alone could end a paid review with no answer.
/// Gemini applies its model's own limit when none is sent.
fn options(protocol: ProviderProtocol, stateless: bool, model: &str) -> RequestOptions {
    let max_output_tokens = match protocol {
        ProviderProtocol::OpenAi | ProviderProtocol::Gemini => None,
        ProviderProtocol::OpenAiResponses if stateless => None,
        ProviderProtocol::OpenAiResponses => Some(4096),
        ProviderProtocol::Anthropic => Some(1200),
    };
    // Ranking excerpts needs little deliberation. Ask for less only on the
    // exact models whose effort field is verified.
    let reasoning = (protocol == ProviderProtocol::OpenAiResponses
        && verified_peak_reasoning(protocol, model).is_some())
    .then_some(ReasoningConfig::Effort(ReasoningEffort::Low));
    RequestOptions {
        tools: Vec::new(),
        max_output_tokens,
        reasoning,
    }
}

pub(super) async fn invoke(
    client: &ProviderClient,
    model: &str,
    system: &str,
    payload: &str,
    cancellation: &TurnCancellation,
    timeout: Duration,
) -> Outcome {
    if cancellation.message_stop_requested() {
        return Outcome::skipped("cancelled");
    }
    let Some(deadline) = Instant::now()
        .checked_add(timeout)
        .filter(|_| !timeout.is_zero())
    else {
        return Outcome::skipped("timeout");
    };

    // Preserve the route and same-account renewal, with independent replay state.
    let mut child = client.child_client();
    if child.resolve_account(model, &[], None, false).is_err() {
        return Outcome::skipped("account_unavailable");
    }
    let Ok(protocol) = child.resolved_protocol(model) else {
        return Outcome::skipped("unsupported_protocol");
    };
    let messages = [("system", system), ("user", payload)]
        .into_iter()
        .map(|(role, content)| ChatMessage {
            role: role.into(),
            content: content.into(),
            ..Default::default()
        })
        .collect();
    let options = options(protocol, child.uses_stateless_responses(), model);
    attempt(
        child.stream_for_purpose(
            protocol,
            model.into(),
            messages,
            &options,
            crate::provider::RequestPurpose::ContextReview,
        ),
        protocol,
        cancellation,
        deadline,
    )
    .await
}

fn provider_failure(error: ProviderError) -> &'static str {
    match error {
        ProviderError::UsageLimit { .. } => "usage_limit",
        ProviderError::Stall { .. } => "timeout",
        ProviderError::Incomplete(_) => "incomplete",
        ProviderError::Protocol(_) => "protocol_error",
        _ => "provider_error",
    }
}

async fn attempt(
    open: impl Future<Output = Result<ProviderStream, ProviderError>>,
    protocol: ProviderProtocol,
    cancellation: &TurnCancellation,
    deadline: Instant,
) -> Outcome {
    let mut dispatched = false;
    let mut usage = RequestContextUsage::default();
    let mut tokens = 0;
    // A ready stream can yield many events within a single poll. Recheck
    // both guards even when the executor has not polled the timer again.
    let check = || {
        if cancellation.message_stop_requested() {
            Err("cancelled")
        } else if Instant::now() >= deadline {
            Err("timeout")
        } else {
            Ok(())
        }
    };
    let request = async {
        check()?;
        dispatched = true;
        let mut stream = open.await.map_err(provider_failure)?;
        let mut text = String::new();
        let mut tally = TokenTally::default();
        let mut stopped = false;
        let mut rejected = None;
        loop {
            check()?;
            let event = stream
                .next()
                .await
                .ok_or("missing_done")?
                .map_err(provider_failure)?;
            match event {
                ProviderEvent::Usage(sample) => {
                    usage.absorb(protocol, &sample);
                    tokens = tally.observe(&sample);
                }
                ProviderEvent::Text(delta) => {
                    // Chat may flush a final buffered text fragment at Done.
                    if delta.len() > MAX_TEXT_BYTES - text.len() {
                        return Err("output_too_large");
                    }
                    text.push_str(&delta);
                }
                ProviderEvent::Finish(FinishReason::Stop) if !stopped => stopped = true,
                // Usage can arrive after a finish or tool event. Preserve it
                // without allowing a later ordinary stop to undo a rejection.
                ProviderEvent::Finish(FinishReason::Length) => rejected = Some("truncated"),
                ProviderEvent::ToolCall(_) | ProviderEvent::Finish(FinishReason::ToolCalls) => {
                    rejected = Some("unexpected_tool");
                }
                ProviderEvent::Finish(_) => rejected = Some("invalid_finish"),
                ProviderEvent::Error(_) => return Err("provider_error"),
                ProviderEvent::Artifact(item) => {
                    if item["type"] == "refusal"
                        || item["content"]
                            .as_array()
                            .is_some_and(|parts| parts.iter().any(|part| part["type"] == "refusal"))
                    {
                        rejected = Some("refusal");
                    }
                }
                ProviderEvent::FinishMetadata(meta) => {
                    if !meta["delta"]["refusal"].is_null() {
                        rejected = Some("refusal");
                    }
                }
                ProviderEvent::Thinking { .. } => {}
                ProviderEvent::Done => {
                    check()?;
                    if let Some(reason) = rejected {
                        return Err(reason);
                    }
                    if !stopped {
                        return Err("missing_stop");
                    }
                    if text.trim().is_empty() {
                        return Err("empty_response");
                    }
                    return Ok(text);
                }
            }
        }
    };
    // This subrequest runs between user-visible messages. Either stop mode
    // ends it. Dropping the future also drops an in-flight response stream.
    let result = tokio::select! {
        biased;
        _ = cancellation.message_cancelled() => Err("cancelled"),
        _ = tokio::time::sleep_until(deadline) => Err("timeout"),
        result = request => result,
    };
    Outcome {
        dispatched,
        result,
        usage,
        tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{AccountChoice, AccountLimit, AccountSelector, ToolCall, Usage};
    use futures_util::stream;
    use serde_json::json;
    use std::future::{pending, ready};
    use std::sync::Arc;

    const LIMIT: Duration = Duration::from_secs(2);

    fn stop() -> ProviderEvent {
        ProviderEvent::Finish(FinishReason::Stop)
    }

    fn text(value: &str) -> ProviderEvent {
        ProviderEvent::Text(value.into())
    }

    fn sample(raw: serde_json::Value) -> ProviderEvent {
        ProviderEvent::Usage(Usage {
            prompt_tokens: raw["input_tokens"].as_u64(),
            completion_tokens: raw["output_tokens"].as_u64(),
            total_tokens: None,
            raw,
        })
    }

    async fn scripted(events: Vec<ProviderEvent>) -> Outcome {
        let stream: ProviderStream = Box::pin(stream::iter(events.into_iter().map(Ok)));
        attempt(
            ready(Ok(stream)),
            ProviderProtocol::Anthropic,
            &TurnCancellation::default(),
            Instant::now() + LIMIT,
        )
        .await
    }

    #[test]
    fn only_budget_capable_routes_receive_a_limit_and_none_receive_tools() {
        let low = Some(ReasoningConfig::Effort(ReasoningEffort::Low));
        for (protocol, stateless, model, cap, reasoning) in [
            (ProviderProtocol::OpenAi, false, "gpt-6-astra", None, None),
            (
                ProviderProtocol::OpenAiResponses,
                true,
                "gpt-6-astra",
                None,
                low,
            ),
            (
                ProviderProtocol::OpenAiResponses,
                false,
                "gpt-6-astra",
                Some(4096),
                low,
            ),
            (
                ProviderProtocol::OpenAiResponses,
                false,
                "unlisted",
                Some(4096),
                None,
            ),
            (ProviderProtocol::Gemini, false, "gemini-4-neon", None, None),
            (
                ProviderProtocol::Anthropic,
                false,
                "claude-sonnet-5",
                Some(1200),
                None,
            ),
        ] {
            let request = options(protocol, stateless, model);
            assert!(request.tools.is_empty());
            assert_eq!(request.reasoning, reasoning, "{protocol:?} {model}");
            assert_eq!(request.max_output_tokens, cap, "{protocol:?} {model}");
        }
    }

    struct SignedOut;

    impl AccountSelector for SignedOut {
        fn resolve(&self, _: u32, model: &str, limit: Option<AccountLimit>) -> AccountChoice {
            assert_eq!(model, "active");
            assert!(limit.is_none());
            AccountChoice::Stop
        }
    }

    #[tokio::test]
    async fn sign_out_cancellation_and_zero_time_prevent_dispatch() {
        let client = ProviderClient::with_protocol("", "", ProviderProtocol::OpenAi)
            .with_account_selector(1, Arc::new(SignedOut));
        let cancellation = TurnCancellation::default();
        for (timeout, expected) in [(LIMIT, "account_unavailable"), (Duration::ZERO, "timeout")] {
            let out = invoke(&client, "active", "policy", "input", &cancellation, timeout).await;
            assert_eq!(out.result, Err(expected));
            assert!(!out.dispatched);
        }
        cancellation.request_message();
        let out = invoke(&client, "active", "policy", "input", &cancellation, LIMIT).await;
        assert_eq!(out.result, Err("cancelled"));
        assert!(!out.dispatched);
        assert!(!cancellation.is_now());
    }

    #[tokio::test]
    async fn accepts_only_text_and_counts_split_and_repeated_usage_once() {
        let out = scripted(vec![
            sample(json!({"input_tokens":8, "cache_read_input_tokens":3})),
            ProviderEvent::Thinking {
                text: "private".into(),
                signature: None,
                summary: false,
            },
            text("{"),
            ProviderEvent::Artifact(json!({"type":"reasoning","text":"private"})),
            text("}"),
            stop(),
            sample(json!({"output_tokens":4})),
            sample(json!({"output_tokens":4})),
            ProviderEvent::Done,
        ])
        .await;
        assert!(out.dispatched);
        assert_eq!(out.result.as_deref(), Ok("{}"));
        assert_eq!(out.tokens, 12);
        let usage = out.usage.observation().unwrap();
        assert_eq!(usage.total_input_tokens(), 11);
        assert_eq!(usage.output_tokens, Some(4));
    }

    #[tokio::test]
    async fn partial_or_conflicting_terminals_never_accept_a_draft() {
        use ProviderEvent::{Done, Finish};
        for (events, error) in [
            (vec![text("{}"), stop()], "missing_done"),
            (vec![text("{}"), Done], "missing_stop"),
            (vec![text("  "), stop(), Done], "empty_response"),
            (vec![text("{}"), stop(), stop(), Done], "invalid_finish"),
            (
                vec![text("{}"), Finish(FinishReason::Length), stop(), Done],
                "truncated",
            ),
            (
                vec![text("{}"), Finish(FinishReason::ToolCalls), Done],
                "unexpected_tool",
            ),
            (
                vec![
                    text("{}"),
                    Finish(FinishReason::Other("blocked".into())),
                    Done,
                ],
                "invalid_finish",
            ),
            (
                vec![
                    text("{}"),
                    stop(),
                    ProviderEvent::Error("private".into()),
                    Done,
                ],
                "provider_error",
            ),
        ] {
            let out = scripted(events).await;
            assert_eq!(out.result, Err(error));
            assert!(out.dispatched);
            assert!(out.usage.observation().is_none());
        }
    }

    #[tokio::test]
    async fn tools_and_explicit_refusals_invalidate_text_and_preserve_usage() {
        let tool = ProviderEvent::ToolCall(ToolCall {
            id: "call".into(),
            name: "read".into(),
            arguments: json!({}),
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        });
        let artifact = ProviderEvent::Artifact(json!({"content":[{"type":"refusal"}]}));
        let metadata = ProviderEvent::FinishMetadata(json!({"delta":{"refusal":"private"}}));
        for (event, expected) in [
            (tool, "unexpected_tool"),
            (artifact, "refusal"),
            (metadata, "refusal"),
        ] {
            let out = scripted(vec![
                text("{}"),
                event,
                stop(),
                sample(json!({"input_tokens":4,"output_tokens":2})),
                ProviderEvent::Done,
            ])
            .await;
            assert_eq!(out.result, Err(expected));
            assert_eq!(out.tokens, 6);
        }
    }

    #[tokio::test]
    async fn text_limit_counts_utf8_bytes_across_fragments() {
        let prefix = "a".repeat(12 * 1024 - 2);
        let exact = scripted(vec![text(&prefix), text("é"), stop(), ProviderEvent::Done]).await;
        assert_eq!(exact.result.unwrap().len(), 12 * 1024);
        let over = scripted(vec![text(&prefix), text("€"), stop(), ProviderEvent::Done]).await;
        assert_eq!(over.result, Err("output_too_large"));
    }

    #[tokio::test]
    async fn one_deadline_covers_a_stalled_open_without_stopping_the_turn() {
        let cancellation = TurnCancellation::default();
        let out = attempt(
            pending(),
            ProviderProtocol::OpenAi,
            &cancellation,
            Instant::now() + Duration::from_millis(20),
        )
        .await;
        assert!(out.dispatched);
        assert_eq!(out.result, Err("timeout"));
        assert!(!cancellation.message_stop_requested());
    }

    #[tokio::test]
    async fn either_stop_drops_an_in_flight_stream_but_keeps_reported_usage() {
        for immediate in [false, true] {
            let cancellation = TurnCancellation::default();
            let signal = cancellation.clone();
            let stream: ProviderStream = Box::pin(async_stream::stream! {
                yield Ok(sample(json!({"input_tokens":7})));
                yield Ok(text("{}"));
                if immediate {
                    signal.request_now();
                } else {
                    signal.request_message();
                }
                pending::<()>().await;
            });
            let out = attempt(
                ready(Ok(stream)),
                ProviderProtocol::Anthropic,
                &cancellation,
                Instant::now() + LIMIT,
            )
            .await;
            assert!(out.dispatched);
            assert_eq!(out.result, Err("cancelled"));
            assert_eq!(out.tokens, 7);
            assert_eq!(out.usage.observation().unwrap().input_tokens, 7);
            assert_eq!(cancellation.is_now(), immediate);
        }
    }
}
