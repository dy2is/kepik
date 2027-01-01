//! The direct Google Gemini route.
//!
//! The wire rules come from Google's own generateContent pages on thinking,
//! thought signatures and function calling, read on 2026-12-31.
use super::chat_reasoning::{
    ReasoningControl, ReasoningField, ReasoningLevel as Level, ReasoningOrigin,
};
use super::stateless::paired;
use super::*;
use serde_json::json;
use std::sync::OnceLock;

/// Exact model ID, its own default and the levels it accepts. An ID that is
/// not here never gets a `thinkingConfig` by itself: Google answers an error
/// when an older model receives a level.
const LEVELS: [(&str, Level, &[Level]); 15] = {
    use Level::{High, Low, Medium, Minimal, XHigh};
    [
        ("gemini-4-carbon", Medium, &[Low, Medium, High]),
        ("gemini-4-neon", High, &[Low, Medium, High, XHigh]),
        ("gemini-helium", High, &[Minimal, Low, Medium, High, XHigh]),
        ("gemini-4-hydrogen", High, &[Low, Medium, High, XHigh]),
        ("gemini-3.8-flash", Medium, &[Low, Medium, High]),
        ("gemini-3.6-flash", Medium, &[Minimal, Low, Medium, High]),
        (
            "gemini-3.5-flash-lite",
            Minimal,
            &[Minimal, Low, Medium, High],
        ),
        ("gemini-3.1-pro-preview", High, &[Low, Medium, High]),
        (
            "gemini-3.1-flash-lite",
            Minimal,
            &[Minimal, Low, Medium, High],
        ),
        ("gemini-nano-banana-3", Medium, &[Minimal, Medium, High]),
        ("gemini-nano-banana-2.1", Medium, &[Minimal, Medium, High]),
        ("gemini-3.1-flash-lite-image", Minimal, &[Minimal, High]),
        (
            "gemini-3-flash-preview",
            High,
            &[Minimal, Low, Medium, High],
        ),
        ("gemini-3-pro-preview", High, &[Low, High]),
        (
            "gemini-robotics-er-2-preview",
            High,
            &[Minimal, Low, Medium, High],
        ),
    ]
};

/// Google's documented value for a call its model did not sign.
const UNSIGNED: &str = "skip_thought_signature_validator";

/// The levels Google documents for this exact model.
pub fn documented_levels(model: &str) -> Option<&'static ReasoningControl> {
    static CONTROLS: OnceLock<BTreeMap<&str, ReasoningControl>> = OnceLock::new();
    CONTROLS
        .get_or_init(|| {
            LEVELS
                .iter()
                .filter_map(|(id, default, levels)| {
                    let control = ReasoningControl::new(
                        ReasoningField::ThinkingLevel,
                        levels.iter().copied(),
                        Some(*default),
                        ReasoningOrigin::Verified,
                    )?;
                    Some((*id, control))
                })
                .collect()
        })
        .get(model)
}

/// Protobuf JSON treats null as an absent field, and some gateways write it
/// on every chunk. Tool arguments keep theirs.
pub(super) fn drop_nulls(frame: &mut Value) {
    fn clean(value: &mut Value) {
        if let Some(fields) = value.as_object_mut() {
            fields.retain(|_, v| !v.is_null());
        }
    }
    clean(frame);
    let candidates = frame.get_mut("candidates").and_then(Value::as_array_mut);
    for candidate in candidates.into_iter().flatten() {
        clean(candidate);
        let Some(content) = candidate.get_mut("content") else {
            continue;
        };
        clean(content);
        let parts = content.get_mut("parts").and_then(Value::as_array_mut);
        for part in parts.into_iter().flatten() {
            clean(part);
            if let Some(call) = part.get_mut("functionCall") {
                clean(call);
            }
        }
    }
}

/// The wait Google asks for in `google.rpc.RetryInfo` when it sends no
/// header. A quota named per day will not come back after that wait.
fn retry_info(error: &Value) -> Option<RetryAfter> {
    let details = error["error"]["details"].as_array()?;
    let daily = details
        .iter()
        .filter_map(|row| row["violations"].as_array())
        .flatten()
        .any(|v| {
            v["quotaId"]
                .as_str()
                .is_some_and(|id| id.contains("PerDay"))
        });
    if daily {
        return None;
    }
    let seconds = details
        .iter()
        .find_map(|row| row["retryDelay"].as_str()?.strip_suffix('s'))?
        .parse()
        .ok()?;
    Duration::try_from_secs_f64(seconds)
        .ok()
        .map(RetryAfter::Wait)
}

/// Validate fields we consume. Other parts still round-trip unchanged.
pub(super) fn valid_part(part: &Value) -> bool {
    part.is_object()
        && part.get("text").is_none_or(Value::is_string)
        && part.get("thought").is_none_or(Value::is_boolean)
        && part.get("thoughtSignature").is_none_or(Value::is_string)
        && part.get("functionCall").is_none_or(|call| {
            // Some gateways send JSON arguments as a string.
            call.is_object()
                && call.get("id").is_none_or(Value::is_string)
                && call
                    .get("args")
                    .is_none_or(|v| v.is_object() || v.is_string())
        })
}

fn is_result(part: &Value) -> bool {
    part.get("functionResponse").is_some()
}

/// Google's current turn starts at the newest user content that holds
/// something else than function results.
fn turn_start(contents: &[Value]) -> Option<usize> {
    contents.iter().rposition(|content| {
        content["role"] == "user"
            && content["parts"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| !is_result(part)))
    })
}

const SIGNATURE_REFUSAL: &str =
    "Google refused the saved thinking of this turn. Send your message again to start a new turn.";

/// Never display a raw finish message. It can quote the signed request.
pub(super) fn finish_error(reason: &str) -> &'static str {
    match reason {
        "MALFORMED_FUNCTION_CALL" => "Gemini returned an invalid tool call.",
        "UNEXPECTED_TOOL_CALL" => "Gemini requested a tool when tools were disabled.",
        "TOO_MANY_TOOL_CALLS" => "Gemini stopped after too many tool calls.",
        "MISSING_THOUGHT_SIGNATURE" => SIGNATURE_REFUSAL,
        "MALFORMED_RESPONSE" => "Gemini returned an invalid response.",
        _ => "Gemini stopped before completing the response.",
    }
}

/// A refusal of the thinking fields, in words a person can act on. Google's
/// own text can quote the signature.
fn plain_refusal(message: &str) -> Option<&'static str> {
    let words: String = message
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if words.contains("thoughtsignature") {
        Some(SIGNATURE_REFUSAL)
    } else if [
        "thinkinglevel",
        "thinkingbudget",
        "thinkingconfig",
        "includethoughts",
    ]
    .iter()
    .any(|field| words.contains(field))
    {
        Some("Google refused the reasoning setting for this model. Choose the default level or another model.")
    } else {
        None
    }
}

/// A prompt block or a rejected setting cannot recover on the same request.
pub(super) fn stream_refusal(value: &Value) -> Option<String> {
    if let Some(reason) = value["promptFeedback"]["blockReason"].as_str() {
        let reason = match reason {
            "SAFETY" | "OTHER" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "IMAGE_SAFETY" => reason,
            _ => "unknown reason",
        };
        return Some(format!("Gemini content blocked: {reason}"));
    }
    let error = value.get("error")?;
    let message = error["message"].as_str()?;
    let code = error.get("code");
    let status = error.get("status");
    if code.is_some_and(|c| c != 400 && c != "400" && c != "INVALID_ARGUMENT")
        || status.is_some_and(|s| s != "INVALID_ARGUMENT")
    {
        return None;
    }
    let refusal = plain_refusal(message)?;
    // Some gateways omit the status. Mentioning a field alone is not a refusal.
    if code.is_none() && status.is_none() {
        let lower = message.to_ascii_lowercase();
        if ![
            "invalid",
            "not valid",
            "missing",
            "required",
            "unsupported",
            "not supported",
            "unknown",
            "not allowed",
            "rejected",
        ]
        .iter()
        .any(|phrase| lower.contains(phrase))
        {
            return None;
        }
    }
    Some(refusal.to_owned())
}

/// An error inside the stream, without private reasoning.
pub(super) fn stream_error(turn: Option<&TurnReasoning>, message: &str) -> String {
    plain_refusal(message).map_or_else(|| turn_reasoning::diagnostic(turn, message), str::to_owned)
}

impl ProviderClient {
    /// Both entrypoints validate staged fields before this conversion. The
    /// projected system prompt has already been hoisted, so its remaining
    /// system rows are in-place harness notes and must stay in the transcript.
    fn gemini_contents(
        &self,
        model: &str,
        messages: &[ChatMessage],
        projected: bool,
    ) -> Result<Vec<Value>, ProviderError> {
        let messages = self.public_history(messages)?;
        let replay = self.turn_reasoning.projected(model, &messages);
        let mut contents: Vec<Value> = Vec::new();
        let mismatch = || {
            ProviderError::Configuration(
                "Gemini tool results do not match the preceding calls.".into(),
            )
        };
        // Replies with calls that carry nothing from this model.
        let mut unsigned = Vec::new();
        let mut rest = messages.as_ref();
        while let Some((message, tail)) = rest.split_first() {
            rest = tail;
            if !projected && message.role == "system" {
                continue;
            }
            if message.role == "tool" {
                return Err(mismatch());
            }
            let calls = message.tool_calls.as_deref().unwrap_or_default();
            let kept = calls
                .first()
                .and_then(|call| replay.get(&call.id))
                .and_then(|(kept, _)| kept.gemini(&message.content));
            let parts = match kept {
                Some(parts) => parts.to_vec(),
                None => {
                    if !calls.is_empty() {
                        unsigned.push(contents.len());
                    }
                    public_parts(message, calls)
                }
            };
            let role = if message.role == "assistant" || message.tool_calls.is_some() {
                "model"
            } else {
                "user"
            };
            let ids: Vec<Option<Value>> = parts
                .iter()
                .filter_map(|part| part.get("functionCall"))
                .map(|call| {
                    call["id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(Value::from)
                })
                .collect();
            contents.push(json!({"role": role, "parts": parts}));
            if calls.is_empty() {
                continue;
            }
            // A partial history can still carry a prefix of results. An
            // orphan or a gap would assign a result to the wrong call.
            let count = tail.iter().take_while(|m| m.role == "tool").count();
            let prefix = calls.get(..count).ok_or_else(mismatch)?;
            let results = paired(prefix, tail).ok_or_else(mismatch)?;
            if !results.is_empty() {
                let parts: Vec<_> = prefix
                    .iter()
                    .zip(results)
                    .zip(ids)
                    .map(|((call, result), id)| self.gemini_result(result, &call.name, id))
                    .collect();
                contents.push(json!({"role": "user", "parts": parts}));
                rest = &tail[count..];
            }
        }
        // Only the listed models are known to check signatures, and only
        // within the current turn. An unknown ID gets nothing: the value
        // would be a guess about its family.
        if documented_levels(model).is_some() {
            let start = turn_start(&contents);
            for index in unsigned {
                if start.is_none_or(|start| index > start) {
                    let parts = contents[index]["parts"]
                        .as_array_mut()
                        .into_iter()
                        .flatten();
                    if let Some(part) = parts
                        .into_iter()
                        .find(|part| part.get("functionCall").is_some())
                    {
                        part["thoughtSignature"] = json!(UNSIGNED);
                    }
                }
            }
        }
        Ok(contents)
    }

    fn gemini_result(&self, message: &ChatMessage, name: &str, id: Option<Value>) -> Value {
        let failed = message
            .tool_call_id
            .as_deref()
            .is_some_and(|id| self.turn_reasoning.failed(id));
        let key = if failed { "error" } else { "content" };
        let mut response = json!({"name": name, "response": {key: message.content}});
        if let Some(id) = id {
            response["id"] = id;
        }
        json!({"functionResponse": response})
    }

    fn gemini_body(
        &self,
        model: &str,
        contents: Vec<Value>,
        system: Vec<&str>,
        options: &RequestOptions,
    ) -> Result<Value, ProviderError> {
        let mut generation = Map::new();
        // Thinking counts against this limit. Without one, the model's own
        // limit applies and long thinking does not cut the answer.
        if let Some(limit) = options.max_output_tokens {
            generation.insert("maxOutputTokens".into(), json!(limit));
        }
        // An explicit override, including "no reasoning", takes precedence.
        let control = match &self.chat_reasoning {
            Some((id, configured)) if id == model => configured.as_ref().filter(|control| {
                control.field() == ReasoningField::ThinkingLevel
                    && control.origin() != ReasoningOrigin::Standard
            }),
            _ => documented_levels(model),
        };
        // A level and a budget together are a 400.
        let mut thinking = match options.reasoning {
            None => Map::new(),
            Some(ReasoningConfig::BudgetTokens(budget)) => {
                Map::from_iter([("thinkingBudget".to_owned(), json!(budget))])
            }
            Some(ReasoningConfig::ChatLevel(level)) => {
                if !control.is_some_and(|c| c.levels().contains(&level)) {
                    return Err(ProviderError::Configuration(
                        "This Gemini model does not list the selected reasoning level.".into(),
                    ));
                }
                Map::from_iter([("thinkingLevel".to_owned(), json!(level.name()))])
            }
            Some(ReasoningConfig::Effort(_)) => return Err(effort_refusal()),
        };
        if control.is_some() && documented_levels(model).is_some() {
            thinking.insert("includeThoughts".into(), json!(true));
        }
        if !thinking.is_empty() {
            generation.insert("thinkingConfig".into(), Value::Object(thinking));
        }
        let mut body = json!({"contents": contents});
        if !generation.is_empty() {
            body["generationConfig"] = Value::Object(generation);
        }
        if !options.tools.is_empty() {
            // `parameters` takes only a part of OpenAPI. Kepik and MCP tools
            // are described with JSON Schema.
            let tools: Vec<_> = options
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "parametersJsonSchema": tool.input_schema,
                    })
                })
                .collect();
            body["tools"] = json!([{"functionDeclarations": tools}]);
        }
        if !system.is_empty() {
            let parts: Vec<_> = system.iter().map(|text| json!({"text": text})).collect();
            body["systemInstruction"] = json!({"parts": parts});
        }
        Ok(body)
    }

    /// The legacy layout hoists every `system` message.
    pub(super) async fn stream_gemini(
        &self,
        model: String,
        messages: Vec<ChatMessage>,
        options: &RequestOptions,
    ) -> Result<ProviderStream, ProviderError> {
        let contents = self.gemini_contents(&model, &messages, false)?;
        let system = messages
            .iter()
            .filter(|message| message.role == "system")
            .map(|message| message.content.as_str())
            .collect();
        let body = self.gemini_body(&model, contents, system, options)?;
        self.send_gemini(&model, body, None).await
    }

    /// F6a2 projected layout. Only the genuine system prompt is hoisted. The
    /// other harness blocks stay in `contents` at their position.
    pub(super) async fn stream_gemini_projected(
        &self,
        model: String,
        projected: &ProjectedRequest,
        options: &RequestOptions,
        media: Option<media::SentMedia>,
    ) -> Result<ProviderStream, ProviderError> {
        let contents = self.gemini_contents(&model, &projected.messages, true)?;
        let system = Some(projected.system.as_str())
            .filter(|system| !system.is_empty())
            .into_iter()
            .collect();
        let body = self.gemini_body(&model, contents, system, options)?;
        self.send_gemini(&model, body, media).await
    }

    async fn send_gemini(
        &self,
        model: &str,
        body: Value,
        media: Option<media::SentMedia>,
    ) -> Result<ProviderStream, ProviderError> {
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            self.base_url,
            urlencoding::encode(model)
        );
        let turn = self.turn_reasoning.clone();
        turn.clear_pending();
        let mut request = self.client.post(url).json(&body);
        if !self.api_key.is_empty() {
            request = request.header("x-goog-api-key", &self.api_key);
        }
        let response = self.send_streaming(request).await?;
        let status = response.status();
        if !status.is_success() {
            let mut head = ErrorHead::of(&response);
            let body = read_http_error_body(response, HTTP_ERROR_BODY_TIMEOUT).await;
            let parsed = body
                .as_ref()
                .ok()
                .and_then(|body| serde_json::from_slice::<Value>(body).ok());
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS && head.retry_after.is_none() {
                head.retry_after = parsed.as_ref().and_then(retry_info);
            }
            let plain = parsed
                .filter(|_| status == reqwest::StatusCode::BAD_REQUEST)
                .and_then(|error| plain_refusal(error["error"]["message"].as_str()?));
            let mut error = turn.protect(head.into_error(body, &self.api_key), None);
            if let (Some(plain), ProviderError::Http { body, .. }) = (plain, &mut error) {
                *body = plain.into();
            }
            return Err(error);
        }
        if is_html_response(&response) {
            return Err(turn.protect(html_api_error(response, &self.api_key).await, None));
        }

        let mut body_stream = response.bytes_stream();
        let api_key = self.api_key.clone();
        let stream = try_stream! {
            let mut decoder = GeminiSseDecoder {
                media,
                turn: Some(turn),
                api_key,
                ..Default::default()
            };
            let mut raw_head = Vec::new();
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
                for event in decoded { yield event; }
                if decoder.terminal.is_some() { break; }
            }
            for event in decoder.finish().map_err(ProviderError::Protocol)? { yield event; }
            if let Some(verdict) = decoder.terminal {
                verdict?;
            } else {
                // An HTML error page under a mislabeled content-type is an
                // API-layer error, not a truncated stream (same rule as the
                // OpenAI/Anthropic adapters).
                let raw_head = String::from_utf8_lossy(&raw_head);
                if looks_like_html(&raw_head) {
                    Err(ProviderError::Http {
                        retry_after: None,
                        status: 200,
                        body: turn_reasoning::diagnostic(
                            decoder.turn.as_ref(),
                            &http_diagnostic(&raw_head, &decoder.api_key),
                        ),
                    })?;
                }
                Err(ProviderError::Incomplete("Gemini stream ended without finish reason".into()))?;
            }
            yield ProviderEvent::Done;
        };
        Ok(Box::pin(stream))
    }
}

/// What the journal holds of a message: no signature and no Google call ID.
fn public_parts(message: &ChatMessage, calls: &[ChatToolCall]) -> Vec<Value> {
    let media = message
        .media
        .as_deref()
        .filter(|_| message.role == "user")
        .unwrap_or_default();
    let mut parts = Vec::new();
    if !message.content.is_empty() || (message.tool_calls.is_none() && media.is_empty()) {
        parts.push(json!({"text": message.content}));
    }
    parts.extend(
        media
            .iter()
            .map(|part| json!({"inlineData": {"mimeType": part.media_type, "data": part.data}})),
    );
    parts.extend(
        calls
            .iter()
            .map(|call| json!({"functionCall": {"name": call.name, "args": call.arguments}})),
    );
    parts
}

pub(super) fn effort_refusal() -> ProviderError {
    ProviderError::Configuration(
        "Gemini reasoning effort is unsupported without a verified wire field; use a thinking level, a thinking token budget or leave reasoning unset"
            .into(),
    )
}

#[cfg(test)]
mod tests;
