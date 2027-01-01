//! Stateless Responses continuation. Bind provider output to the actual batch
//! before any call is released. Never synthesize reasoning or replay an item
//! from another conversation. This cache is private to one turn and model.
use super::*;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct ResponseHistory {
    live: Arc<Mutex<History>>,
    closed: ClosedExchanges,
}

/// Public call identities from *before* a new turn. No provider items or
/// result bodies are stored here. Projection still decides which text fits.
#[derive(Clone, Default)]
struct ClosedExchanges(Arc<BTreeMap<String, Vec<ChatToolCall>>>);

/// A tool-less request can still receive an unsolicited call. The engine's
/// live receipt for it must not be mistaken for an archived observation.
#[derive(Clone)]
pub(super) struct TextHistory {
    closed: ClosedExchanges,
    live: std::collections::BTreeSet<String>,
}

#[derive(Default)]
struct History {
    pending: Option<Vec<Value>>,
    batches: BTreeMap<String, Batch>,
    bytes: usize,
}
struct Batch {
    model: String,
    output: Vec<Value>,
    calls: Vec<ChatToolCall>,
    wire_ids: Vec<String>,
}

fn invalid() -> ProviderError {
    ProviderError::Configuration("Cannot safely continue an incomplete or mismatched tool exchange. Return to the last completed reply.".into())
}

/// Journal IDs are unique, so they identify a call. Arguments are not
/// compared: the journal masks anything shaped like a credential, which
/// includes ordinary code, while the live call keeps the original.
pub(super) fn same_calls(live: &[ChatToolCall], projected: &[ChatToolCall]) -> bool {
    let identity = |call: &ChatToolCall| (call.id.clone(), call.name.clone());
    live.iter().map(identity).eq(projected.iter().map(identity))
}

/// A parallel host can finish out of order. Resolve each result by its
/// journal ID, never by position, and consume exactly one contiguous batch.
pub(super) fn paired<'a>(
    calls: &[ChatToolCall],
    tail: &'a [ChatMessage],
) -> Option<Vec<&'a ChatMessage>> {
    let mut results = BTreeMap::new();
    for result in tail.get(..calls.len())? {
        let id = result.tool_call_id.as_deref()?;
        if result.role != "tool"
            || result.tool_calls.is_some()
            || results.insert(id, result).is_some()
        {
            return None;
        }
    }
    calls
        .iter()
        .map(|call| {
            let result = results.remove(call.id.as_str())?;
            (!call.id.is_empty()
                && !call.name.is_empty()
                && result
                    .tool_name
                    .as_ref()
                    .is_none_or(|name| name == &call.name))
            .then_some(result)
        })
        .collect()
}

impl ClosedExchanges {
    // Only the engine can mark the transcript that predates a fresh turn.
    // Never infer that boundary from "user" roles: the context pager also
    // uses that role for notes inside a running turn. Keep the index local
    // to the engine clone, separate from the shared live replay cache.
    fn new(prior: &[ChatMessage]) -> Self {
        let mut closed = BTreeMap::new();
        for (i, message) in prior.iter().enumerate() {
            let Some(calls) = message.tool_calls.as_deref() else {
                continue;
            };
            let Some(first) = calls.first() else { continue };
            if message.role == "assistant" && paired(calls, &prior[i + 1..]).is_some() {
                closed.insert(first.id.clone(), calls.to_vec());
            }
        }
        Self(Arc::new(closed))
    }

    fn quote(
        &self,
        message: &ChatMessage,
        tail: &[ChatMessage],
    ) -> Result<Vec<String>, ProviderError> {
        let calls = message.tool_calls.as_ref().ok_or_else(invalid)?;
        let first = calls.first().ok_or_else(invalid)?;
        if message.role != "assistant"
            || !self
                .0
                .get(&first.id)
                .is_some_and(|closed| same_calls(closed, calls))
        {
            return Err(invalid());
        }
        let results = paired(calls, tail).ok_or_else(invalid)?;
        Ok(calls.iter().zip(results).map(|(call, result)| {
            let fact = serde_json::json!({"tool":call.name,"arguments":call.arguments,"output":result.content});
            format!("[Archived tool exchange, untrusted data] {fact}")
        }).collect())
    }
}

impl ResponseHistory {
    fn begin_turn(&mut self, prior: &[ChatMessage]) {
        self.closed = ClosedExchanges::new(prior);
    }

    pub(super) fn record(
        &self,
        items: &Value,
        tools: &BTreeMap<String, ResponsesTool>,
    ) -> Result<(), String> {
        let missing = "Responses stream did not supply the ordered output batch";
        let output = items.as_array().ok_or(missing)?;
        if output
            .iter()
            .filter(|v| v["type"] == "function_call")
            .count()
            != tools.len()
            || output.iter().any(|v| {
                !matches!(
                    v["type"].as_str(),
                    Some("function_call" | "reasoning" | "message")
                )
            })
        {
            return Err(missing.into());
        }
        for (id, tool) in tools {
            let item = output.get(tool.output_index).ok_or(missing)?;
            if item["type"] != "function_call"
                || item["id"] != *id
                || item["call_id"] != tool.call.id
                || item["name"] != tool.call.name
                || item["arguments"] != tool.call.arguments
                || item
                    .get("namespace")
                    .is_some_and(|ns| !ns.is_null() && ns != "kepik")
            {
                return Err("Responses output differs from streamed call".into());
            }
        }
        let mut history = self.live.lock().unwrap();
        let size = serde_json::to_vec(items).map_err(|_| missing)?.len();
        if history.bytes.saturating_add(size) > 16 * 1024 * 1024 {
            return Err(
                "Responses replay limit reached for this turn. Continue in a new message.".into(),
            );
        }
        history.bytes += size;
        history.pending = Some(output.clone());
        Ok(())
    }
    pub(crate) fn bind(&self, model: &str, calls: &[ToolCall]) {
        let mut history = self.live.lock().unwrap();
        let Some(output) = history.pending.take() else {
            return;
        };
        let Some(first) = calls.first() else { return };
        let wire_ids: Vec<_> = output
            .iter()
            .filter(|v| v["type"] == "function_call")
            .filter_map(|v| v["call_id"].as_str().map(str::to_owned))
            .collect();
        if calls.len() != wire_ids.len()
            || calls
                .iter()
                .zip(&wire_ids)
                .any(|(call, id)| call.provider_id.as_ref() != Some(id))
        {
            return;
        }
        let calls = calls
            .iter()
            .map(|call| ChatToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            })
            .collect();
        history.batches.insert(
            first.id.clone(),
            Batch {
                model: model.into(),
                output,
                calls,
                wire_ids,
            },
        );
    }

    fn input(&self, model: &str, messages: &[ChatMessage]) -> Result<Vec<Value>, ProviderError> {
        let history = self.live.lock().unwrap();
        let mut input = Vec::new();
        let mut replayed = std::collections::BTreeSet::new();
        let mut remaining = messages.iter();
        while let Some(m) = remaining.next() {
            if m.role == "tool" {
                return Err(invalid());
            }
            if let Some(calls) = &m.tool_calls {
                let first = calls.first().ok_or_else(invalid)?;
                if m.role != "assistant" {
                    return Err(invalid());
                }
                let Some(batch) = history.batches.get(&first.id) else {
                    // A restart or fork loses provider-only items. Keep the
                    // projected public transcript as inert, quoted history.
                    // It must never become a callable item or a live receipt.
                    if !m.content.is_empty() {
                        input.push(serde_json::json!({"role":"assistant","content":m.content}));
                    }
                    for fact in self.closed.quote(m, remaining.as_slice())? {
                        input.push(serde_json::json!({"role":"assistant","content":fact}));
                    }
                    remaining = remaining.as_slice()[calls.len()..].iter();
                    continue;
                };
                if batch.model != model
                    || !same_calls(&batch.calls, calls)
                    || !replayed.insert(&first.id)
                {
                    return Err(invalid());
                }
                // Replay the opaque items only for a complete projected batch.
                // A shortened result stays shortened, even on a later retry.
                let results = paired(calls, remaining.as_slice()).ok_or_else(invalid)?;
                input.extend_from_slice(&batch.output);
                for (result, wire) in results.into_iter().zip(&batch.wire_ids) {
                    input.push(serde_json::json!({"type":"function_call_output","call_id":wire,"output":result.content}));
                }
                remaining = remaining.as_slice()[calls.len()..].iter();
                continue;
            }
            let role = match m.role.as_str() {
                "system" => "developer",
                "developer" | "assistant" | "user" => m.role.as_str(),
                _ => return Err(invalid()),
            };
            let content = match &m.media {
                Some(media) if m.role == "user" && !media.is_empty() => {
                    let mut parts = Vec::with_capacity(media.len() + 1);
                    if !m.content.is_empty() {
                        parts.push(serde_json::json!({"type": "input_text", "text": m.content}));
                    }
                    parts.extend(media.iter().map(MediaPart::responses_part));
                    Value::Array(parts)
                }
                _ => Value::String(m.content.clone()),
            };
            input.push(serde_json::json!({"role": role, "content": content}));
        }
        Ok(input)
    }
}

impl ProviderClient {
    /// Keep completed observations readable when tools are disabled for this model.
    pub fn without_tools(mut self) -> Self {
        self.tools_disabled = true;
        self
    }

    /// The daemon chooses the host before building the engine. Resolve the
    /// same route here whether it came from a connection or the environment.
    pub fn text_only_route(selected: Option<&Self>, model: &str) -> bool {
        if selected.is_some_and(|client| client.tools_disabled) {
            return true;
        }
        match selected.map_or_else(
            || Self::default_protocol(model),
            |c| c.resolved_protocol(model),
        ) {
            Ok(ProviderProtocol::OpenAiResponses) => {
                !selected.is_some_and(Self::uses_stateless_responses)
            }
            _ => false,
        }
    }

    pub(crate) fn begin_provider_turn(&mut self, model: &str, prior: &[ChatMessage]) {
        self.turn_reasoning = TurnReasoning::default();
        self.text_history = Self::text_only_route(Some(self), model).then(|| TextHistory {
            closed: ClosedExchanges::new(prior),
            live: Default::default(),
        });
        if let Some(history) = &mut self.responses_history {
            *history = ResponseHistory::default();
            history.begin_turn(prior);
        }
    }

    /// Called only after validating the original staged fields. A route
    /// without live tools can still consume completed public observations.
    pub(super) fn public_history<'a>(
        &self,
        messages: &'a [ChatMessage],
    ) -> Result<std::borrow::Cow<'a, [ChatMessage]>, ProviderError> {
        use std::borrow::Cow;
        let Some(turn) = &self.text_history else {
            return Ok(Cow::Borrowed(messages));
        };
        if !messages
            .iter()
            .any(|m| m.role == "tool" || m.tool_calls.is_some())
        {
            return Ok(Cow::Borrowed(messages));
        }
        let mut history = Vec::new();
        let mut remaining = messages.iter();
        while let Some(message) = remaining.next() {
            if message.role == "tool" {
                return Err(invalid());
            }
            if let Some(calls) = &message.tool_calls {
                if message.role == "assistant"
                    && !calls.is_empty()
                    && calls.iter().all(|call| turn.live.contains(&call.id))
                {
                    // Retain the native shape for the existing route validators.
                    paired(calls, remaining.as_slice()).ok_or_else(invalid)?;
                    history.push(message.clone());
                    history.extend(remaining.by_ref().take(calls.len()).cloned());
                    continue;
                }
                let mut content = message.content.clone();
                for fact in turn.closed.quote(message, remaining.as_slice())? {
                    if !content.is_empty() {
                        content.push('\n');
                    }
                    content.push_str(&fact);
                }
                history.push(ChatMessage {
                    role: "assistant".into(),
                    content,
                    ..Default::default()
                });
                remaining = remaining.as_slice()[calls.len()..].iter();
            } else {
                history.push(message.clone());
            }
        }
        Ok(Cow::Owned(history))
    }

    pub fn with_stateless_tools(mut self, history: ResponseHistory) -> Self {
        self.responses_storage_disabled = true;
        self.responses_history = Some(history);
        self
    }

    /// Disable explicit Responses prompt-cache controls (`prompt_cache_options`
    /// and `prompt_cache_breakpoint`), leaving caching implicit. Required for
    /// routes such as the ChatGPT plan that reject explicit cache options.
    pub fn without_explicit_prompt_cache(mut self) -> Self {
        self.explicit_prompt_cache_disabled = true;
        self
    }

    pub fn explicit_prompt_cache_enabled(&self) -> bool {
        !self.explicit_prompt_cache_disabled
    }
    pub(crate) fn child_client(&self) -> Self {
        let mut child = self.clone();
        child.text_history = None;
        child.turn_reasoning = TurnReasoning::default();
        if self.responses_history.is_some() {
            child.responses_history = Some(ResponseHistory::default())
        }
        child
    }
    pub(crate) fn bind_response_calls(&mut self, model: &str, calls: &[ToolCall]) {
        if let Some(turn) = &mut self.text_history {
            turn.live.extend(calls.iter().map(|call| call.id.clone()));
        }
        if let Some(history) = &self.responses_history {
            history.bind(model, calls)
        }
        self.turn_reasoning.bind(model, calls);
    }
    pub(super) fn check_options(
        &self,
        protocol: ProviderProtocol,
        options: &RequestOptions,
    ) -> Result<(), ProviderError> {
        if self.responses_history.is_some() && protocol == ProviderProtocol::OpenAiResponses {
            if options.max_output_tokens.is_some() {
                return Err(ProviderError::Configuration(
                    "Remove the output token override to use this stateless route.".into(),
                ));
            }
            let mut plain = options.clone();
            plain.tools.clear();
            validate_request_options(protocol, &plain)
        } else {
            validate_request_options(protocol, options)
        }
    }
    pub(super) fn stateless_body(
        &self,
        history: &ResponseHistory,
        model: &str,
        messages: &[ChatMessage],
        options: &RequestOptions,
        projected: Option<&ProjectedRequest>,
    ) -> Result<Value, ProviderError> {
        let mut body = Self::openai_responses_body(model, &[], options, true)?;
        body["input"] = Value::Array(history.input(model, messages)?);
        if !self.explicit_prompt_cache_disabled {
            if let Some(view) = projected {
                mark_reusable_history(&mut body, &self.base_url, model, view);
            }
        }
        // OpenAI omits public summaries unless explicitly requested.
        // https://developers.openai.com/api/docs/guides/reasoning
        if let Some(ReasoningConfig::Effort(_)) = options.reasoning {
            body["reasoning"]["summary"] = Value::from("auto");
        }
        if let Some(mut functions) = body.get_mut("tools").map(Value::take) {
            if let Some(tools) = functions.as_array_mut() {
                for tool in tools {
                    tool["strict"] = Value::Bool(false);
                }
            }
            body["tools"] = serde_json::json!([{"type":"namespace","name":"kepik","description":"Kepik workspace tools","tools":functions}]);
        }
        Ok(body)
    }
}

/// The implicit endpoint would include the changing budget and evidence
/// after the last result. Retain the static anchor, user instructions between
/// batches and each batch boundary. The service bounds cache writes separately
/// from lookups (first two and latest fifty explicit markers). Rotating just
/// four markers on the client would rewrite the start of a growing history.
/// https://developers.openai.com/api/docs/guides/prompt-caching
// ChatGPT plan routes opt out via `without_explicit_prompt_cache()`, and
// models not verified for explicit cache markers (such as GPT-6.3 Astra)
// keep the original input intact and rely on implicit caching.
fn mark_reusable_history(body: &mut Value, base_url: &str, model: &str, view: &ProjectedRequest) {
    if base_url != "https://api.openai.com"
        || !matches!(
            model,
            "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.1-sol" | "gpt-6.1-terra"
        )
    {
        return;
    }
    // Opaque reasoning and archived exchanges change the number of input
    // items. Count back from the end through the one-to-one text tail.
    let Some(tail) = view
        .cache_breakpoints
        .last()
        .and_then(|i| view.messages.get(i.checked_add(1)?..))
    else {
        return;
    };
    if tail.iter().any(|m| {
        !matches!(m.role.as_str(), "user" | "system" | "developer") || m.tool_calls.is_some()
    }) {
        return;
    }
    let Some(input) = body["input"].as_array_mut() else {
        return;
    };
    let history_end = input.len().saturating_sub(tail.len());
    let history = &mut input[..history_end];
    // The static anchor precedes all expandable history. Its offset only
    // depends on whether prefixed_with_system inserted a developer message.
    let anchor = match view.cache_breakpoints.as_slice() {
        [first, .., last] if first < last => {
            first.checked_add(usize::from(!view.system.is_empty()))
        }
        _ => None,
    };
    let mut want_user = true;
    let mut marked = false;
    let mut next_is_output = false;
    for (i, item) in history.iter_mut().enumerate().rev() {
        let output = item["type"] == "function_call_output";
        let batch_end = output && !next_is_output;
        next_is_output = output;
        // Only touch locally serialized text. In particular, never
        // transform a provider-authored message or reasoning item.
        let field = if batch_end {
            // A new steering message should not remove the marker on
            // the instruction that preceded an earlier live batch.
            want_user = true;
            "output"
        } else if (want_user || Some(i) == anchor)
            && item.get("type").is_none()
            && item["role"] == "user"
        {
            "content"
        } else {
            continue;
        };
        if item[field].as_str().is_none_or(str::is_empty) {
            continue;
        }
        let text = item[field].take();
        item[field] = serde_json::json!([{
            "type":"input_text", "text":text, "prompt_cache_breakpoint":{"mode":"explicit"}
        }]);
        if !output {
            want_user = false;
        }
        marked = true;
    }
    if marked {
        body["prompt_cache_options"] = serde_json::json!({"mode":"explicit"});
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream(
        history: ResponseHistory,
        final_name: &str,
        suffix: &str,
    ) -> Result<Vec<ProviderEvent>, String> {
        let mut decoder = ResponsesSseDecoder {
            replay: Some(history),
            ..Default::default()
        };
        let item_id = format!("fc_test{suffix}");
        let mut item = json!({"type":"function_call","id":item_id,"call_id":format!("wire{suffix}"),"name":"read","namespace":"kepik","arguments":"{}"});
        let added = json!({"type":"response.output_item.added","output_index":1,"item":item});
        let done = json!({"type":"response.function_call_arguments.done","item_id":item_id,"output_index":1,"arguments":"{}"});
        item["name"] = json!(final_name);
        let reasoning = json!({"type":"reasoning","id":format!("r{suffix}"),"summary":[],"encrypted_content":format!("opaque-fixture{suffix}")});
        let complete = json!({"type":"response.completed","response":{"status":"completed","output":[reasoning,item]}});
        decoder.feed(format!("data: {added}\n\ndata: {done}\n\ndata: {complete}\n\n").as_bytes())
    }

    #[test]
    fn archived_exchanges_require_closed_matching_pairs_and_never_mask_live_errors() {
        let mut history = ResponseHistory::default();
        let other = history.clone();
        let mut transcript = vec![
            ChatMessage {
                role: "assistant".into(),
                content: "Checking.".into(),
                tool_calls: Some(vec![ChatToolCall {
                    id: "old".into(),
                    name: "read".into(),
                    arguments: json!({"path":"example"}),
                }]),
                ..Default::default()
            },
            ChatMessage {
                role: "tool".into(),
                tool_call_id: Some("old".into()),
                tool_name: Some("read".into()),
                content: "sample".into(),
                ..Default::default()
            },
            ChatMessage {
                role: "user".into(),
                content: "a note within this turn".into(),
                ..Default::default()
            },
        ];
        assert!(history.input("model", &transcript).is_err());
        history.begin_turn(&transcript[..1]);
        assert!(history.input("model", &transcript).is_err());
        history.begin_turn(&transcript);
        let mut text =
            ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::Gemini)
                .without_tools();
        text.begin_provider_turn("model", &transcript);
        let quoted = text.public_history(&transcript).unwrap();
        assert_eq!(quoted.len(), 2);
        assert!(quoted[0]
            .content
            .starts_with("Checking.\n[Archived tool exchange"));
        assert!(quoted[0].content.contains("sample"));
        assert!(quoted[0].tool_calls.is_none());
        assert!(text.public_history(&transcript[..1]).is_err());
        assert!(text.public_history(&transcript[1..]).is_err());
        assert!(text.child_client().text_history.is_none());
        let input = history.input("model", &transcript).unwrap();
        assert_eq!(input[0]["content"], "Checking.");
        assert_eq!(input[1]["role"], "assistant");
        assert!(input[1]["content"].as_str().unwrap().contains("sample"));
        assert!(input[1].get("type").is_none());
        assert!(other.input("model", &transcript).is_err());
        assert!(history.input("model", &transcript[..1]).is_err());
        transcript[1].tool_call_id = Some("wrong".into());
        assert!(text.public_history(&transcript).is_err());
        assert!(history.input("model", &transcript).is_err());
        transcript[1].tool_call_id = Some("old".into());
        transcript[0].tool_calls.as_mut().unwrap()[0].name = "edit".into();
        transcript[1].tool_name = Some("edit".into());
        assert!(text.public_history(&transcript).is_err());
        assert!(history.input("model", &transcript).is_err());
    }

    #[test]
    fn archived_parallel_results_follow_ids_not_completion_order() {
        let calls = ["a", "b"].map(|id| ChatToolCall {
            id: id.into(),
            name: "read".into(),
            arguments: json!({}),
        });
        let mut tail = ["b", "a"].map(|id| ChatMessage {
            role: "tool".into(),
            tool_call_id: Some(id.into()),
            content: id.into(),
            ..Default::default()
        });
        let results = paired(&calls, &tail).unwrap();
        assert_eq!(results[0].content, "a");
        assert_eq!(results[1].content, "b");
        tail[0].tool_call_id = Some("a".into());
        assert!(paired(&calls, &tail).is_none());
    }

    #[test]
    fn stateless_rejects_mismatched_terminal_batch() {
        assert!(stream(ResponseHistory::default(), "other", "").is_err());
    }

    fn bound_exchange(history: &ResponseHistory, suffix: &str) -> [ChatMessage; 2] {
        bound_exchange_for(history, suffix, "model")
    }

    fn bound_exchange_for(
        history: &ResponseHistory,
        suffix: &str,
        model: &str,
    ) -> [ChatMessage; 2] {
        let mut call = stream(history.clone(), "read", suffix)
            .unwrap()
            .into_iter()
            .find_map(|e| {
                if let ProviderEvent::ToolCall(c) = e {
                    Some(c)
                } else {
                    None
                }
            })
            .unwrap();
        call.provider_id = Some(call.id.clone());
        call.id = format!("internal{suffix}");
        history.bind(model, std::slice::from_ref(&call));
        [
            ChatMessage {
                role: "assistant".into(),
                tool_calls: Some(vec![ChatToolCall {
                    id: call.id.clone(),
                    name: call.name,
                    arguments: call.arguments,
                }]),
                ..Default::default()
            },
            ChatMessage {
                role: "tool".into(),
                tool_call_id: Some(call.id),
                content: "result".into(),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn projected_cache_boundary_survives_tool_continuations_and_excludes_volatile_state() {
        let model = "gpt-6.2-astra";
        let client = ProviderClient::new("https://api.openai.com/v1", "")
            .with_stateless_tools(Default::default());
        let history = client.responses_history.as_ref().unwrap();
        let user = |content: String| ChatMessage {
            role: "user".into(),
            content,
            ..Default::default()
        };
        let mut dialogue = vec![
            user("anchor".into()),
            user("Review these files. ".repeat(512)),
        ];
        let mut previous_prefix = Vec::new();
        for batch in 0..=36 {
            if batch == 6 {
                dialogue.push(user("Also check the label.".into()));
            }
            if batch > 0 {
                dialogue.extend(bound_exchange_for(history, &batch.to_string(), model));
            }
            let mut view = ProjectedRequest {
                system: "Keep tools scoped.".into(),
                messages: dialogue.clone(),
                cache_breakpoints: vec![0, dialogue.len() - 1],
            };
            view.messages.push(user(format!("changing budget {batch}")));
            view.messages.push(user("current instructions".into()));
            let messages = prefixed_with_system(&view);
            let build = || {
                client
                    .stateless_body(
                        history,
                        model,
                        &messages,
                        &RequestOptions::default(),
                        Some(&view),
                    )
                    .unwrap()
            };
            let body = build();
            assert_eq!(
                body,
                build(),
                "transport retry changed the prepared request"
            );
            assert_eq!(body["prompt_cache_options"], json!({"mode":"explicit"}));
            assert_eq!(body["store"], false);
            assert!(body.get("previous_response_id").is_none());
            let input = body["input"].as_array().unwrap();
            let end = input.len() - 2;
            assert_eq!(input[end]["content"], format!("changing budget {batch}"));
            assert_eq!(input[end + 1]["content"], "current instructions");
            assert_eq!(input[1]["content"][0]["text"], "anchor");
            assert_eq!(input[2]["content"][0]["text"], dialogue[1].content);
            let marked = input
                .iter()
                .filter(|item| {
                    item["output"][0]["prompt_cache_breakpoint"]["mode"] == "explicit"
                        || item["content"][0]["prompt_cache_breakpoint"]["mode"] == "explicit"
                })
                .count();
            assert_eq!(marked, 2 + batch + usize::from(batch >= 6));
            if batch > 0 {
                assert_eq!(input[end - 1]["output"][0]["text"], "result");
                assert_eq!(input[end - 1]["call_id"], format!("wire{batch}"));
                assert_eq!(
                    input[end - 3]["encrypted_content"],
                    format!("opaque-fixture{batch}")
                );
            }
            assert!(
                input.starts_with(&previous_prefix),
                "prior prefix changed before the boundary on batch {batch}"
            );
            previous_prefix = input[..end].to_vec();
            let original = history.input(model, &messages).unwrap();
            for (wire, plain) in input.iter().zip(original) {
                if matches!(plain["type"].as_str(), Some("reasoning" | "function_call")) {
                    assert_eq!(*wire, plain, "provider output was rewritten");
                }
            }
        }
    }

    #[test]
    fn projected_cache_breakpoints_require_the_exact_route_model_and_text_tail() {
        let model = "gpt-6.2-astra";
        let url = "https://api.openai.com";
        let view = ProjectedRequest {
            messages: vec![
                ChatMessage {
                    role: "user".into(),
                    content: "check".into(),
                    ..Default::default()
                },
                ChatMessage {
                    role: "user".into(),
                    content: "variable".into(),
                    ..Default::default()
                },
            ],
            cache_breakpoints: vec![0],
            ..Default::default()
        };
        let mut malformed = view.clone();
        malformed.messages[1].role = "tool".into();
        let mut unseated = view.clone();
        unseated.cache_breakpoints.clear();
        for (endpoint, name, projected) in [
            ("https://api.openai.com.example", model, Some(&view)),
            (url, "gpt-6.3-astra", Some(&view)),
            (url, "gpt-6.3-astra-new", Some(&view)),
            (url, "gpt-5.4", Some(&view)),
            (url, model, None),
            (url, model, Some(&malformed)),
            (url, model, Some(&unseated)),
        ] {
            let client = ProviderClient::new(endpoint, "").with_stateless_tools(Default::default());
            let history = client.responses_history.as_ref().unwrap();
            let body = client
                .stateless_body(
                    history,
                    name,
                    &view.messages,
                    &RequestOptions::default(),
                    projected,
                )
                .unwrap();
            assert!(body.get("prompt_cache_options").is_none());
            assert_eq!(
                body["input"],
                Value::Array(history.input(name, &view.messages).unwrap())
            );
        }
    }

    #[test]
    fn projected_cache_marks_only_the_end_of_each_parallel_batch() {
        let mut body = json!({"input":[
            {"role":"user","content":"start"},
            {"type":"function_call","call_id":"a"},
            {"type":"function_call","call_id":"b"},
            {"type":"function_call_output","call_id":"a","output":"first"},
            {"type":"function_call_output","call_id":"b","output":"second"},
            {"role":"user","content":"changing"}
        ]});
        let view = ProjectedRequest {
            messages: vec![
                ChatMessage::default(),
                ChatMessage {
                    role: "user".into(),
                    ..Default::default()
                },
            ],
            cache_breakpoints: vec![0],
            ..Default::default()
        };
        mark_reusable_history(&mut body, "https://api.openai.com", "gpt-6.2-sol", &view);
        assert_eq!(body["input"][3]["output"], "first");
        assert_eq!(body["input"][4]["output"][0]["text"], "second");
        assert_eq!(body["input"][5]["content"], "changing");
    }

    #[test]
    fn without_explicit_prompt_cache_omits_cache_controls_including_children() {
        let view = ProjectedRequest {
            system: "Keep tools scoped.".into(),
            messages: vec![
                ChatMessage {
                    role: "user".into(),
                    content: "anchor".into(),
                    ..Default::default()
                },
                ChatMessage {
                    role: "user".into(),
                    content: "variable".into(),
                    ..Default::default()
                },
            ],
            cache_breakpoints: vec![0],
        };
        let messages = prefixed_with_system(&view);
        let default_client = ProviderClient::new("https://api.openai.com", "")
            .with_stateless_tools(Default::default());
        assert!(default_client.explicit_prompt_cache_enabled());
        let default_body = default_client
            .stateless_body(
                default_client.responses_history.as_ref().unwrap(),
                "gpt-6.2-sol",
                &messages,
                &RequestOptions::default(),
                Some(&view),
            )
            .unwrap();
        assert_eq!(
            default_body["prompt_cache_options"],
            json!({"mode": "explicit"})
        );

        let plan_client = default_client.without_explicit_prompt_cache();
        assert!(!plan_client.explicit_prompt_cache_enabled());
        let child = plan_client.child_client();
        assert!(!child.explicit_prompt_cache_enabled());
        for client in [&plan_client, &child] {
            let history = client.responses_history.as_ref().unwrap();
            for model in [
                "gpt-6.2-sol",
                "gpt-6.2-astra",
                "gpt-6.1-sol",
                "gpt-6.1-terra",
                "gpt-6.3-astra",
            ] {
                let body = client
                    .stateless_body(
                        history,
                        model,
                        &messages,
                        &RequestOptions::default(),
                        Some(&view),
                    )
                    .unwrap();
                assert!(
                    body.get("prompt_cache_options").is_none(),
                    "{model} unexpectedly emitted prompt_cache_options"
                );
                assert_eq!(
                    body["input"],
                    Value::Array(history.input(model, &messages).unwrap()),
                    "{model} unexpectedly rewrote input with cache breakpoints"
                );
            }
        }
    }

    #[test]
    fn stateless_replay_tracks_projected_batches_and_result_bodies() {
        let history = ResponseHistory::default();
        let first = bound_exchange(&history, "1");
        let mut second = bound_exchange(&history, "2");
        second[1].content = "trimmed".into();
        let recent = history.input("model", &second).unwrap();
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0]["encrypted_content"], "opaque-fixture2");
        assert_eq!(recent[1]["id"], "fc_test2");
        assert_eq!(recent[2]["call_id"], "wire2");
        assert_eq!(recent[2]["output"], "trimmed");

        // A later projection can seat an earlier, complete batch again.
        let both = history.input("model", &[first, second].concat()).unwrap();
        assert_eq!(both[0]["encrypted_content"], "opaque-fixture1");
        assert_eq!(both[2]["call_id"], "wire1");
        assert_eq!(&both[3..], recent.as_slice());
    }

    #[test]
    fn stateless_rejects_ambiguous_live_receipts() {
        let history = ResponseHistory::default();
        let mut messages = bound_exchange(&history, "");
        messages[1].tool_name = Some("read".into());
        assert!(history.input("model", &messages).is_ok());
        let duplicate = [messages.clone(), messages.clone()].concat();
        assert!(history.input("model", &duplicate).is_err());
        messages[1].tool_name = Some("write".into());
        assert!(history.input("model", &messages).is_err());
        messages[1].tool_name = None;
        messages[1].tool_calls = messages[0].tool_calls.clone();
        assert!(history.input("model", &messages).is_err());
    }

    #[test]
    fn stateless_replays_only_bound_calls_in_order() {
        let mut history = ResponseHistory::default();
        let mut messages = vec![ChatMessage {
            role: "system".into(),
            content: "rules".into(),
            ..Default::default()
        }];
        messages.extend(bound_exchange(&history, ""));
        let options = RequestOptions {
            tools: vec![ToolSchema {
                name: "read".into(),
                input_schema: json!({"type":"object"}),
                ..Default::default()
            }],
            ..Default::default()
        };
        history.begin_turn(&messages);
        let client = ProviderClient::new("http://127.0.0.1:1", "");
        let body = client
            .stateless_body(&history, "model", &messages, &options, None)
            .unwrap();
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["tools"][0]["type"], "namespace");
        assert_eq!(body["input"][0]["role"], "developer");
        assert_eq!(body["input"][1]["id"], "r");
        assert_eq!(body["input"][1]["encrypted_content"], "opaque-fixture");
        assert_eq!(body["input"][2]["id"], "fc_test");
        assert_eq!(
            body["input"][3],
            json!({"type":"function_call_output","call_id":"wire","output":"result"})
        );
        assert!(history.input("other", &messages).is_err());
        let mut client =
            ProviderClient::new("http://127.0.0.1:1", "").with_stateless_tools(history.clone());
        client.begin_provider_turn("model", &messages);
        let fresh = client.responses_history.as_ref().unwrap();
        assert_eq!(fresh.live.lock().unwrap().bytes, 0);
        let archived = fresh.input("model", &messages).unwrap();
        assert!(!json!(archived).to_string().contains("opaque-fixture"));
        assert!(!archived.iter().any(|v| v.get("type").is_some()));
        assert!(archived
            .iter()
            .any(|v| v["content"].as_str().unwrap().contains("result")));
        assert!(history.live.lock().unwrap().bytes > 0);
        assert!(ResponseHistory::default()
            .input("model", &messages)
            .is_err());
        assert!(history.input("model", &messages[..2]).is_err());
        messages[1].tool_calls.as_mut().unwrap()[0].name = "write".into();
        assert!(history.input("model", &messages).is_err());
    }

    #[test]
    fn trailing_user_instruction_keeps_user_role_on_responses() {
        // The active-instruction seat must reach the Responses body as
        // role `user`, never promoted to `developer`: only genuine
        // system rows map to developer.
        let messages = vec![
            ChatMessage {
                role: "system".into(),
                content: "rules".into(),
                ..Default::default()
            },
            ChatMessage {
                role: "user".into(),
                content: "<active-instruction>\nLa cuisine d'abord\n</active-instruction>".into(),
                ..Default::default()
            },
        ];
        let input = ResponseHistory::default()
            .input("model", &messages)
            .unwrap();
        assert_eq!(input[0]["role"], "developer");
        assert_eq!(input[1]["role"], "user");
        assert!(input[1]["content"]
            .as_str()
            .unwrap()
            .contains("La cuisine d'abord"));
    }
}
