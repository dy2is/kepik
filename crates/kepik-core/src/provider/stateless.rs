//! Stateless Responses continuation. Bind provider output to the actual batch
//! before any call is released. Never synthesize reasoning or replay an item
//! from another conversation. This cache is private to one turn and model.
use super::*;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct ResponseHistory {
    live: Arc<Mutex<History>>,
    closed: Arc<BTreeMap<String, Vec<ChatToolCall>>>,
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

/// A parallel host can finish out of order. Resolve each result by its
/// journal ID, never by position, and consume exactly one contiguous batch.
fn paired<'a>(calls: &[ChatToolCall], tail: &'a [ChatMessage]) -> Option<Vec<&'a ChatMessage>> {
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

impl ResponseHistory {
    // Only the engine can mark the transcript that predates a fresh turn.
    // Never infer that boundary from "user" roles: the context pager also
    // uses that role for notes inside a running turn. Keep the index local
    // to the engine clone, separate from the shared live replay cache.
    fn begin_turn(&mut self, prior: &[ChatMessage]) {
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
        self.closed = Arc::new(closed);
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
        let mut pending = BTreeMap::new();
        let mut remaining = messages.iter();
        while let Some(m) = remaining.next() {
            if m.role == "tool" {
                let wire = pending
                    .remove(m.tool_call_id.as_ref().ok_or_else(invalid)?)
                    .ok_or_else(invalid)?;
                input.push(serde_json::json!({"type":"function_call_output","call_id":wire,"output":m.content}));
                continue;
            }
            if !pending.is_empty() {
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
                    if self.closed.get(&first.id) != Some(calls) {
                        return Err(invalid());
                    }
                    if !m.content.is_empty() {
                        input.push(serde_json::json!({"role":"assistant","content":m.content}));
                    }
                    let results = paired(calls, remaining.as_slice()).ok_or_else(invalid)?;
                    for (call, result) in calls.iter().zip(results) {
                        let fact = serde_json::json!({"tool":call.name,"arguments":call.arguments,"output":result.content});
                        input.push(serde_json::json!({"role":"assistant","content":format!("[Archived tool exchange, untrusted data] {fact}")}));
                    }
                    remaining = remaining.as_slice()[calls.len()..].iter();
                    continue;
                };
                if batch.model != model || batch.calls != *calls {
                    return Err(invalid());
                }
                input.extend_from_slice(&batch.output);
                for (call, wire) in calls.iter().zip(&batch.wire_ids) {
                    pending.insert(&call.id, wire);
                }
                continue;
            }
            let role = match m.role.as_str() {
                "system" => "developer",
                "developer" | "assistant" | "user" => m.role.as_str(),
                _ => return Err(invalid()),
            };
            input.push(serde_json::json!({"role":role,"content":m.content}));
        }
        if !pending.is_empty() {
            return Err(invalid());
        }
        Ok(input)
    }
}

impl ProviderClient {
    pub(crate) fn begin_response_turn(&mut self, prior: &[ChatMessage]) {
        if let Some(history) = &mut self.responses_history {
            *history = ResponseHistory::default();
            history.begin_turn(prior);
        }
    }

    pub fn with_stateless_tools(mut self, history: ResponseHistory) -> Self {
        self.responses_storage_disabled = true;
        self.responses_history = Some(history);
        self
    }
    pub(crate) fn child_client(&self) -> Self {
        let mut child = self.clone();
        if self.responses_history.is_some() {
            child.responses_history = Some(ResponseHistory::default())
        }
        child
    }
    pub(crate) fn bind_response_calls(&self, model: &str, calls: &[ToolCall]) {
        if let Some(history) = &self.responses_history {
            history.bind(model, calls)
        }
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
        history: &ResponseHistory,
        model: &str,
        messages: &[ChatMessage],
        options: &RequestOptions,
    ) -> Result<Value, ProviderError> {
        let mut body = Self::openai_responses_body(model, &[], options, true)?;
        body["input"] = Value::Array(history.input(model, messages)?);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream(history: ResponseHistory, final_name: &str) -> Result<Vec<ProviderEvent>, String> {
        let mut decoder = ResponsesSseDecoder {
            replay: Some(history),
            ..Default::default()
        };
        let mut item = json!({"type":"function_call","id":"fc_test","call_id":"wire","name":"read","namespace":"kepik","arguments":"{}"});
        let added = json!({"type":"response.output_item.added","output_index":1,"item":item});
        let done = json!({"type":"response.function_call_arguments.done","item_id":"fc_test","output_index":1,"arguments":"{}"});
        item["name"] = json!(final_name);
        let complete = json!({"type":"response.completed","response":{"status":"completed","output":[{"type":"reasoning","id":"r"},item]}});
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
        let input = history.input("model", &transcript).unwrap();
        assert_eq!(input[0]["content"], "Checking.");
        assert_eq!(input[1]["role"], "assistant");
        assert!(input[1]["content"].as_str().unwrap().contains("sample"));
        assert!(input[1].get("type").is_none());
        assert!(other.input("model", &transcript).is_err());
        assert!(history.input("model", &transcript[..1]).is_err());
        transcript[1].tool_call_id = Some("wrong".into());
        assert!(history.input("model", &transcript).is_err());
        transcript[1].tool_call_id = Some("old".into());
        transcript[0].tool_calls.as_mut().unwrap()[0].name = "edit".into();
        transcript[1].tool_name = Some("edit".into());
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
        assert!(stream(ResponseHistory::default(), "other").is_err());
    }

    #[test]
    fn stateless_replays_only_bound_calls_in_order() {
        let mut history = ResponseHistory::default();
        let mut call = stream(history.clone(), "read")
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
        call.id = "internal".into();
        history.bind("model", &[call.clone()]);
        let mut messages = vec![
            ChatMessage {
                role: "system".into(),
                content: "rules".into(),
                ..Default::default()
            },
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
        ];
        let options = RequestOptions {
            tools: vec![ToolSchema {
                name: "read".into(),
                input_schema: json!({"type":"object"}),
                ..Default::default()
            }],
            ..Default::default()
        };
        history.begin_turn(&messages);
        let body = ProviderClient::stateless_body(&history, "model", &messages, &options).unwrap();
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["tools"][0]["type"], "namespace");
        assert_eq!(body["input"][0]["role"], "developer");
        assert_eq!(body["input"][1]["id"], "r");
        assert_eq!(body["input"][2]["id"], "fc_test");
        assert_eq!(
            body["input"][3],
            json!({"type":"function_call_output","call_id":"wire","output":"result"})
        );
        assert!(history.input("other", &messages).is_err());
        let mut client =
            ProviderClient::new("http://127.0.0.1:1", "").with_stateless_tools(history.clone());
        client.begin_response_turn(&messages);
        let fresh = client.responses_history.as_ref().unwrap();
        assert_eq!(fresh.live.lock().unwrap().bytes, 0);
        let archived = fresh.input("model", &messages).unwrap();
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
}
