//! The completion review's billed-call seam (M8a).
//!
//! [`PolicyCaller`] makes ONE provider request for the review policy: no
//! tools, an explicit output budget, and a cancellation scope that aborts
//! only this call. It never touches the parent turn. The engine owns the
//! retry plan ([`super::review::plan_attempts`]) and the journal; this seam
//! only transports one attempt and types its failure.
//!
//! `PolicyCallError` is M8a's own taxonomy, built ON H2's closed
//! [`ErrorClassification`] via [`classify_provider_error`]. It does not
//! extend [`super::resilience::RetryClass`] (closed by design) and does not
//! reference `ErrorStage::ContextSpine` (F6a3's edit, not landed at this
//! base). The review's own attempt planner — not `RetryBudget` — decides
//! whether a failed attempt is retried.

use super::engine_error::{classify_provider_error, ErrorClassification};
use crate::cancellation::TurnCancellation;
use crate::provider::{
    ChatMessage, FinishReason, ProviderClient, ProviderError, ProviderEvent, ProviderProtocol,
    RequestOptions, Usage,
};
use futures_util::StreamExt;

/// One billed policy call's answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PolicyAnswer {
    /// Concatenated text deltas.
    pub text: String,
    /// The provider's reported usage, folded verbatim.
    pub usage: Option<Usage>,
    /// The terminal finish reason, when the stream carried one.
    pub finish: Option<FinishReason>,
}

/// Why one policy call produced no answer. Built on H2's classification so
/// the journaled review error and the engine's error terminal share one
/// vocabulary.
#[derive(Debug)]
pub(crate) struct PolicyCallError {
    /// H2's closed vocabulary, carried for the boundary that will surface
    /// review failures. The engine joins only `message` (Python joins
    /// `str(e)`), so this field is intentionally unread inside kepik-core.
    #[allow(dead_code)]
    pub classification: ErrorClassification,
    pub message: String,
    /// Set when the parent cancellation aborted THIS call. The parent turn
    /// is never cancelled by a policy error; the engine observes this flag
    /// and ends the turn through its own cancellation path.
    pub cancelled: bool,
    /// True once the attempt actually engaged the remote provider (stream
    /// creation was attempted). A cancellation observed before any send
    /// reports false, so coverage accounting never charges a phantom call.
    pub engaged: bool,
}

impl PolicyCallError {
    fn from_provider(error: &ProviderError) -> Self {
        Self {
            classification: classify_provider_error(error),
            message: error.to_string(),
            cancelled: false,
            engaged: true,
        }
    }

    fn cancelled() -> Self {
        Self {
            classification: ErrorClassification::Cancelled,
            message: "review call cancelled".into(),
            cancelled: true,
            engaged: false,
        }
    }

    fn cancelled_engaged() -> Self {
        Self {
            engaged: true,
            ..Self::cancelled()
        }
    }

    /// A stream-level failure the seam itself detects (a tool call it never
    /// advertised, or a truncated answer). These are failed attempts the
    /// engine retries, then folds into "unverified" — never a verdict.
    fn from_stream(message: &str) -> Self {
        Self {
            classification: ErrorClassification::Unknown,
            message: message.into(),
            cancelled: false,
            engaged: true,
        }
    }
}

impl std::fmt::Display for PolicyCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The bounded call seam over [`ProviderClient::stream_chat_with_options`].
///
/// One request, no tools, an explicit `max_output_tokens`. The route must
/// accept an explicit output budget (OpenAI Chat refuses one; the engine
/// selects the session protocol, which the review tests pin to a
/// budget-capable route).
pub(crate) struct PolicyCaller<'a> {
    client: &'a ProviderClient,
}

impl<'a> PolicyCaller<'a> {
    pub(crate) fn new(client: &'a ProviderClient) -> Self {
        Self { client }
    }

    /// Run one review attempt.
    ///
    /// `cancellation` aborts the call only: a parent stop observed before or
    /// during the call returns [`PolicyCallError::cancelled`] and never
    /// cancels anything else. Usage seen before the abort is still folded
    /// into the error path by the caller (the stream yields it first).
    pub(crate) async fn policy_call(
        &self,
        model: &str,
        system: &str,
        payload: &str,
        max_tokens: u64,
        cancellation: &TurnCancellation,
    ) -> Result<PolicyAnswer, PolicyCallError> {
        if cancellation.is_now() {
            return Err(PolicyCallError::cancelled());
        }
        let messages = vec![
            ChatMessage {
                role: "system".into(),
                content: system.into(),
                ..Default::default()
            },
            ChatMessage {
                role: "user".into(),
                content: payload.into(),
                ..Default::default()
            },
        ];
        // A review is a separate dispatch. Honor sign-out and renewal, but
        // never change the account or the model to obtain an optional review.
        let mut client = self.client.child_client();
        client
            .resolve_account(model, &[], None, false)
            .map_err(|error| PolicyCallError::from_provider(&error))?;
        let protocol = client.resolved_protocol(model).ok();
        // Gemini counts its thinking against the limit, so a small one can
        // end the review with no verdict.
        let max_output_tokens = if matches!(
            protocol,
            Some(ProviderProtocol::OpenAi | ProviderProtocol::Gemini)
        ) || (protocol == Some(ProviderProtocol::OpenAiResponses)
            && client.uses_stateless_responses())
        {
            None
        } else {
            Some(max_tokens)
        };
        let options = RequestOptions {
            tools: Vec::new(),
            max_output_tokens,
            reasoning: None,
        };
        // Cancellation racing stream creation: the request may already
        // be in flight, so this counts as engaged (the pre-send check
        // above is the only unengaged cancellation).
        let stream = tokio::select! {
            _ = cancellation.now_cancelled() => return Err(PolicyCallError::cancelled_engaged()),
            stream = client.stream_chat_with_options(model.to_string(), messages, options) => {
                stream.map_err(|error| PolicyCallError::from_provider(&error))?
            }
        };
        collect(stream, cancellation).await
    }
}

async fn collect(
    mut stream: crate::provider::ProviderStream,
    cancellation: &TurnCancellation,
) -> Result<PolicyAnswer, PolicyCallError> {
    let mut text = String::new();
    let mut usage = None;
    let mut finish = None;
    loop {
        let event = tokio::select! {
            _ = cancellation.now_cancelled() => return Err(PolicyCallError::cancelled_engaged()),
            event = stream.next() => event,
        };
        match event {
            Some(Ok(ProviderEvent::Text(delta))) => text.push_str(&delta),
            Some(Ok(ProviderEvent::Usage(seen))) => usage = Some(seen),
            Some(Ok(ProviderEvent::Finish(reason))) => finish = Some(reason),
            Some(Ok(ProviderEvent::Error(error))) => {
                return Err(PolicyCallError::from_stream(&error));
            }
            Some(Ok(ProviderEvent::Done)) => break,
            // The review advertises zero tools, so a tool call in the stream
            // is a protocol violation. Dropping it would let the seam report a
            // verdict while the provider tried to act — refuse it instead.
            Some(Ok(ProviderEvent::ToolCall(_))) => {
                return Err(PolicyCallError::from_stream(
                    "review stream carried an unexpected tool call",
                ));
            }
            Some(Ok(
                ProviderEvent::Thinking { .. }
                | ProviderEvent::Artifact(_)
                | ProviderEvent::FinishMetadata(_),
            )) => {}
            Some(Err(error)) => return Err(PolicyCallError::from_provider(&error)),
            None => break,
        }
    }
    // A provider must explicitly finish the review with an ordinary stop.
    // Missing/abnormal terminals are failed attempts, even if their text
    // happens to contain parseable JSON.
    match finish {
        Some(FinishReason::Stop) => {}
        Some(FinishReason::Length) => {
            return Err(PolicyCallError::from_stream(
                "review stream was truncated before the verdict completed",
            ));
        }
        Some(FinishReason::ToolCalls) => {
            return Err(PolicyCallError::from_stream(
                "review stream ended as a tool continuation",
            ));
        }
        Some(FinishReason::Other(reason)) => {
            return Err(PolicyCallError::from_stream(&format!(
                "review stream ended with unsupported finish reason: {reason}"
            )));
        }
        None => {
            return Err(PolicyCallError::from_stream(
                "review stream ended without a finish reason",
            ));
        }
    }
    // An empty answer carries no verdict. The engine's parser would reject it
    // anyway, but refusing here keeps the seam's contract explicit: one
    // review attempt either produces a verdict or fails.
    if text.trim().is_empty() {
        return Err(PolicyCallError::from_stream(
            "review stream produced no answer",
        ));
    }
    Ok(PolicyAnswer {
        text,
        usage,
        finish,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    const DEADLINE: Duration = Duration::from_secs(5);

    fn sse(body: String) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// Read one HTTP request from the socket and return its JSON body.
    async fn read_request(socket: &mut tokio::net::TcpStream) -> Value {
        let mut bytes = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = socket.read(&mut chunk).await.unwrap();
            assert_ne!(read, 0, "closed before a complete request");
            bytes.extend_from_slice(&chunk[..read]);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let end = end + 4;
                let headers = std::str::from_utf8(&bytes[..end]).unwrap();
                let length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .expect("Content-Length required");
                if bytes.len() >= end + length {
                    return serde_json::from_slice(&bytes[end..end + length]).unwrap();
                }
            }
        }
    }

    /// A one-shot loopback provider: answers the first request with `body`
    /// and hands back the request body it received.
    async fn one_shot(body: String) -> (String, tokio::task::JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            request
        });
        (url, task)
    }

    fn responses_stream(text: &str, reason: &str) -> String {
        format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"type": "response.output_text.delta", "delta": text}),
            json!({"type": "response.incomplete", "response": {
                "incomplete_details": {"reason": reason},
            }})
        )
    }

    fn completed_stream(text: &str) -> String {
        format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"type": "response.output_text.delta", "delta": text}),
            json!({"type": "response.completed", "response": {
                "status": "completed",
                "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5},
            }})
        )
    }

    async fn call(url: &str) -> Result<PolicyAnswer, PolicyCallError> {
        let client = ProviderClient::with_protocol(url, "", ProviderProtocol::OpenAiResponses);
        let caller = PolicyCaller::new(&client);
        caller
            .policy_call(
                "review-model",
                "system",
                "payload",
                4096,
                &TurnCancellation::default(),
            )
            .await
    }

    /// Drive the collector directly with a scripted event stream, so the
    /// seam's own terminal guards are exercised independent of any adapter's
    /// framing rules.
    async fn collect_events(
        events: Vec<Result<ProviderEvent, ProviderError>>,
    ) -> Result<PolicyAnswer, PolicyCallError> {
        collect(
            Box::pin(futures_util::stream::iter(events)),
            &TurnCancellation::default(),
        )
        .await
    }

    fn tool_call() -> crate::provider::ToolCall {
        crate::provider::ToolCall {
            id: "call-1".into(),
            name: "read".into(),
            arguments: json!({"path": "a.txt"}),
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        }
    }

    #[tokio::test]
    async fn advertises_no_tools_and_an_explicit_output_budget() {
        let (url, task) = one_shot(sse(completed_stream("{\"verdict\":\"complete\"}"))).await;
        let answer = call(&url).await.expect("a completed review answers");
        assert_eq!(answer.text, "{\"verdict\":\"complete\"}");
        assert_eq!(answer.finish, Some(FinishReason::Stop));

        let request = timeout(DEADLINE, task).await.unwrap().unwrap();
        assert!(
            request.get("tools").is_none(),
            "the review must advertise zero tools: {request}"
        );
        assert_eq!(request.get("max_output_tokens"), Some(&json!(4096)));
    }

    #[tokio::test]
    async fn a_truncated_answer_is_a_failed_attempt_not_a_verdict() {
        let error = collect_events(vec![
            Ok(ProviderEvent::Text("{\"verdict\":\"complete\"}".into())),
            Ok(ProviderEvent::Finish(FinishReason::Length)),
            Ok(ProviderEvent::Done),
        ])
        .await
        .expect_err("a truncated review fails");
        assert!(!error.cancelled);
        assert!(
            error.message.contains("truncated"),
            "unexpected failure text: {}",
            error.message
        );
    }

    #[tokio::test]
    async fn a_tool_call_in_a_review_stream_is_refused() {
        let error = collect_events(vec![
            Ok(ProviderEvent::Text("{\"verdict\":\"complete\"}".into())),
            Ok(ProviderEvent::ToolCall(tool_call())),
            Ok(ProviderEvent::Finish(FinishReason::ToolCalls)),
            Ok(ProviderEvent::Done),
        ])
        .await
        .expect_err("a tool-calling review fails");
        assert!(!error.cancelled);
        assert!(
            error.message.contains("tool call"),
            "unexpected failure text: {}",
            error.message
        );
    }

    #[tokio::test]
    async fn an_empty_answer_is_a_failed_attempt_not_a_verdict() {
        let error = collect_events(vec![
            Ok(ProviderEvent::Text("   ".into())),
            Ok(ProviderEvent::Finish(FinishReason::Stop)),
            Ok(ProviderEvent::Done),
        ])
        .await
        .expect_err("an empty review fails");
        assert!(!error.cancelled);
        assert!(
            error.message.contains("no answer"),
            "unexpected failure text: {}",
            error.message
        );
    }

    #[tokio::test]
    async fn a_stream_without_a_finish_reason_is_a_failed_attempt() {
        let error = collect_events(vec![
            Ok(ProviderEvent::Text("{\"verdict\":\"complete\"}".into())),
            Ok(ProviderEvent::Done),
        ])
        .await
        .expect_err("an unfinished review fails");
        assert!(
            error.message.contains("without a finish reason"),
            "unexpected failure text: {}",
            error.message
        );
    }

    #[tokio::test]
    async fn an_unsupported_finish_reason_is_a_failed_attempt() {
        let error = collect_events(vec![
            Ok(ProviderEvent::Text("{\"verdict\":\"complete\"}".into())),
            Ok(ProviderEvent::Finish(FinishReason::Other(
                "content_filter".into(),
            ))),
            Ok(ProviderEvent::Done),
        ])
        .await
        .expect_err("an abnormal finish fails");
        assert!(
            error.message.contains("content_filter"),
            "unexpected failure text: {}",
            error.message
        );
    }

    #[tokio::test]
    async fn a_provider_error_event_is_never_swallowed() {
        let error = collect_events(vec![
            Ok(ProviderEvent::Text("partial".into())),
            Ok(ProviderEvent::Error("gateway exploded".into())),
            Ok(ProviderEvent::Done),
        ])
        .await
        .expect_err("a provider error fails");
        assert!(!error.cancelled);
        assert!(
            error.message.contains("gateway exploded"),
            "unexpected failure text: {}",
            error.message
        );
    }

    #[tokio::test]
    async fn an_incomplete_responses_stream_fails_rather_than_answering() {
        let (url, task) = one_shot(sse(responses_stream(
            "{\"verdict\":\"complete\"}",
            "max_output_tokens",
        )))
        .await;
        let error = call(&url).await.expect_err("an incomplete review fails");
        assert!(!error.cancelled);
        assert!(
            error
                .message
                .contains("Responses response incomplete (max_output_tokens)"),
            "unexpected failure text: {}",
            error.message
        );
        timeout(DEADLINE, task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_cancelled_turn_aborts_the_call_without_billing_it() {
        let cancellation = TurnCancellation::default();
        cancellation.request_now();
        let client = ProviderClient::with_protocol(
            "http://127.0.0.1:1",
            "",
            ProviderProtocol::OpenAiResponses,
        );
        let caller = PolicyCaller::new(&client);
        let error = caller
            .policy_call("review-model", "system", "payload", 4096, &cancellation)
            .await
            .expect_err("a cancelled review fails");
        assert!(error.cancelled);
        assert!(
            !error.engaged,
            "a cancellation observed before any send is not an engagement"
        );
        assert_eq!(error.classification, ErrorClassification::Cancelled);
    }

    #[tokio::test]
    async fn policy_call_sends_gemini_no_limit_its_thinking_could_spend() {
        let reply = json!({"candidates": [{"finishReason": "STOP",
            "content": {"parts": [{"text": "{\"verdict\":\"complete\"}"}]}}]});
        let (url, task) = one_shot(sse(format!("data: {reply}\n\n"))).await;
        let client = ProviderClient::with_protocol(url, "", ProviderProtocol::Gemini);
        let answer = PolicyCaller::new(&client)
            .policy_call(
                "gemini-4-neon",
                "system",
                "payload",
                4096,
                &TurnCancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(answer.text, "{\"verdict\":\"complete\"}");
        let request = timeout(DEADLINE, task).await.unwrap().unwrap();
        assert_eq!(
            request["generationConfig"],
            json!({"thinkingConfig": {"includeThoughts": true}})
        );
    }

    #[tokio::test]
    async fn policy_call_omits_max_output_tokens_on_openai_chat_and_stateless_responses() {
        let chat_sse = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices": [{"delta": {"content": "{\"verdict\":\"complete\"}"}, "finish_reason": "stop"}]})
        );
        let (chat_url, chat_task) = one_shot(sse(chat_sse)).await;
        let chat_client = ProviderClient::with_protocol(chat_url, "", ProviderProtocol::OpenAi);
        let answer = PolicyCaller::new(&chat_client)
            .policy_call(
                "gpt-4o",
                "system",
                "payload",
                4096,
                &TurnCancellation::default(),
            )
            .await
            .expect("OpenAI Chat policy call must omit max_output_tokens");
        assert_eq!(answer.text, "{\"verdict\":\"complete\"}");
        let chat_req = timeout(DEADLINE, chat_task).await.unwrap().unwrap();
        assert!(chat_req.get("max_tokens").is_none());
        assert!(chat_req.get("max_completion_tokens").is_none());
        assert!(chat_req.get("max_output_tokens").is_none());

        let (resp_url, resp_task) =
            one_shot(sse(completed_stream("{\"verdict\":\"complete\"}"))).await;
        let stateless_client =
            ProviderClient::with_protocol(resp_url, "", ProviderProtocol::OpenAiResponses)
                .with_stateless_tools(crate::provider::ResponseHistory::default());
        let answer = PolicyCaller::new(&stateless_client)
            .policy_call(
                "gpt-5.3-codex",
                "system",
                "payload",
                4096,
                &TurnCancellation::default(),
            )
            .await
            .expect("stateless Responses policy call must omit max_output_tokens");
        assert_eq!(answer.text, "{\"verdict\":\"complete\"}");
        let resp_req = timeout(DEADLINE, resp_task).await.unwrap().unwrap();
        assert!(resp_req.get("max_output_tokens").is_none(), "{resp_req}");
    }
}
