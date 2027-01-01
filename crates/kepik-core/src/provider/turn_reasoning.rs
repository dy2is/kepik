//! The model's own reasoning, kept while one turn is running.
//!
//! Between two tool calls a model that does not get its reasoning back has to
//! work it out again. Each reply with tool calls keeps the exact items the
//! service sent and the next requests of the turn return them unchanged, to
//! the same account and model only.
use super::{
    stateless::{paired, same_calls},
    ChatMessage, ChatToolCall, ProviderClient, ProviderError, ToolCall,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// Beyond this, the turn goes on without returning its reasoning.
const MAX_TURN_BYTES: usize = 16 * 1024 * 1024;
const MAX_LEARNED: usize = 256;
/// Letters and digits in a row that mark an error as quoting reasoning.
/// Shorter runs are ordinary words, such as a field name.
const ECHO: usize = 24;
/// A kept string shorter than this says nothing recognisable.
const MIN_ECHO: usize = 8;

const DETAILS: &str = "reasoning_details";
const BLOCKS: &str = "thinking_blocks";
/// Mistral puts its reasoning in a list under `content`.
const CONTENT: &str = "content";
/// Plain text fields, which a strict service can ask for on every reply.
const TEXTS: [&str; 2] = ["reasoning_content", "reasoning"];
const FIELDS: [&str; 5] = ["reasoning_content", "reasoning", DETAILS, BLOCKS, CONTENT];

/// What one reply left to send back.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Kept {
    Chat {
        /// The field and value the service used, one of [`FIELDS`].
        field: Option<(&'static str, Value)>,
        /// `extra_content` of each call, such as Google thought signatures.
        extra: Vec<Option<Value>>,
    },
    /// Every block of the reply in order. `None` stands for the next call.
    Anthropic(Vec<Option<Value>>),
    /// Every part of a Gemini reply, calls included. A signature only counts
    /// in the part that brought it.
    Gemini(Vec<Value>),
}

impl Kept {
    fn is_empty(&self) -> bool {
        match self {
            Self::Chat { field, extra } => field.is_none() && extra.iter().all(Option::is_none),
            Self::Anthropic(blocks) => {
                !blocks.iter().flatten().any(is_thinking)
                    || blocks
                        .iter()
                        .flatten()
                        .filter(|b| is_thinking(b))
                        .any(|b| !b.as_object().is_some_and(whole_block))
            }
            // Even an unsigned reply keeps the call IDs Google chose.
            Self::Gemini(parts) => parts.is_empty(),
        }
    }

    fn calls(&self) -> usize {
        match self {
            Self::Chat { extra, .. } => extra.len(),
            Self::Anthropic(blocks) => blocks.iter().filter(|b| b.is_none()).count(),
            Self::Gemini(parts) => parts
                .iter()
                .filter(|part| part.get("functionCall").is_some())
                .count(),
        }
    }

    fn bytes(&self) -> usize {
        let size = |v: &Value| serde_json::to_vec(v).map_or(0, |v| v.len());
        match self {
            Self::Chat { field, extra } => {
                field.as_ref().map_or(0, |(name, v)| name.len() + size(v))
                    + extra.iter().flatten().map(size).sum::<usize>()
            }
            Self::Anthropic(blocks) => {
                let thinking = blocks.iter().flatten().filter(|b| is_thinking(b));
                thinking.map(size).sum()
            }
            Self::Gemini(parts) => parts.iter().flat_map(private_of).map(size).sum(),
        }
    }

    /// The parts of a Gemini reply, if it is still the one with this text.
    pub(super) fn gemini(&self, text: &str) -> Option<&[Value]> {
        let Self::Gemini(parts) = self else {
            return None;
        };
        let spoken: String = parts
            .iter()
            .filter(|part| part["thought"] != true)
            .filter_map(|part| part["text"].as_str())
            .collect();
        (spoken.trim() == text.trim()).then_some(parts)
    }

    /// Put the reasoning on the Chat message that carries its calls.
    pub(super) fn attach(&self, message: &mut Value) {
        let Self::Chat { field, extra } = self else {
            return;
        };
        match field {
            Some((CONTENT, Value::Array(chunks))) => {
                let mut content = chunks.clone();
                if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
                    content.push(json!({"type": "text", "text": text}));
                }
                message["content"] = Value::Array(content);
            }
            Some((name, value)) => message[*name] = value.clone(),
            None => {}
        }
        for (call, extra) in extra.iter().enumerate() {
            if let Some(extra) = extra {
                message["tool_calls"][call]["extra_content"] = extra.clone();
            }
        }
    }

    /// The original order of an Anthropic reply. The service refuses blocks
    /// that were moved, so any difference returns none of them.
    pub(super) fn interleave(&self, text: &str, calls: &[Value]) -> Option<Vec<Value>> {
        let Self::Anthropic(blocks) = self else {
            return None;
        };
        let spoken: String = blocks
            .iter()
            .flatten()
            .filter_map(|block| block["text"].as_str())
            .collect();
        if spoken != text || self.calls() != calls.len() {
            return None;
        }
        let mut calls = calls.iter();
        blocks
            .iter()
            .map(|block| block.as_ref().or_else(|| calls.next()).cloned())
            .collect()
    }
}

pub(super) fn is_thinking(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking")
    )
}

/// The signature and the thought text of one Gemini part. The rest is public.
fn private_of(part: &Value) -> impl Iterator<Item = &Value> {
    let thought = part.get("text").filter(|_| part["thought"] == true);
    part.get("thoughtSignature").into_iter().chain(thought)
}

/// A terminal Chat choice can still contain the last reasoning delta.
/// Usage and finish observations are public, unlike the request sidecar.
pub(super) fn public_metadata(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .filter(|v| !is_thinking(v))
                .map(public_metadata)
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| {
                    !matches!(
                        k.as_str(),
                        "signature"
                            | "reasoning_signature"
                            | "thoughtSignature"
                            | "thought_signature"
                            | "thinking"
                            | "redacted_thinking"
                            | "reasoning"
                            | "reasoning_content"
                            | "encrypted_content"
                            | DETAILS
                            | BLOCKS
                            | "extra_content"
                    )
                })
                .map(|(k, v)| (k.clone(), public_metadata(v)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

const WITHHELD: &str =
    "The service returned an error that repeats private reasoning (details withheld)";

pub(super) fn diagnostic(turn: Option<&TurnReasoning>, message: &str) -> String {
    let text = super::provider_error_message(message);
    if turn.is_some_and(|turn| turn.echoed_in(&text)) {
        WITHHELD.into()
    } else {
        text
    }
}

fn letters(text: &str) -> Vec<char> {
    // Quoting and escaping change punctuation only.
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
        Value::Object(map) => map
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "type" | "format" | "id"))
            .for_each(|(_, item)| strings(item, out)),
        _ => {}
    }
}

struct Batch {
    model: String,
    calls: Vec<ChatToolCall>,
    kept: Arc<Kept>,
    bytes: usize,
}

#[derive(Default)]
struct State {
    pending: Option<(Kept, Vec<String>)>,
    batches: BTreeMap<String, Batch>,
    bytes: usize,
    stopped: bool,
    /// Exchanges whose reasoning no longer fits. They stay out for the rest
    /// of the turn, so the start of the request does not keep changing.
    dropped: BTreeSet<String>,
}

/// Clones share one turn. A child or a new turn starts from `default()`.
#[derive(Clone, Default)]
pub(super) struct TurnReasoning {
    state: Arc<Mutex<State>>,
    /// Calls of this turn that did not do what was asked.
    failed: Arc<Mutex<BTreeSet<String>>>,
}

impl TurnReasoning {
    /// A failed attempt must not leave its reasoning for the next one.
    pub(super) fn clear_pending(&self) {
        self.state.lock().unwrap().pending = None;
    }

    pub(super) fn record<'a>(&self, kept: Kept, calls: impl IntoIterator<Item = &'a ToolCall>) {
        let mut state = self.state.lock().unwrap();
        state.pending = (!state.stopped && !kept.is_empty()).then(|| {
            (
                kept,
                calls.into_iter().map(|call| call.id.clone()).collect(),
            )
        });
    }

    /// Tie the reply just received to the call IDs the engine gave it.
    pub(super) fn bind(&self, model: &str, calls: &[ToolCall]) {
        let mut state = self.state.lock().unwrap();
        let Some((kept, wire_ids)) = state.pending.take() else {
            return;
        };
        let Some(first) = calls.first() else { return };
        if kept.calls() != calls.len()
            || !calls
                .iter()
                .map(|call| call.provider_id.as_ref())
                .eq(wire_ids.iter().map(Some))
        {
            return;
        }
        let bytes = kept.bytes();
        let retained = match &kept {
            Kept::Anthropic(blocks) => serde_json::to_vec(blocks).map_or(usize::MAX, |v| v.len()),
            Kept::Gemini(parts) => serde_json::to_vec(parts).map_or(usize::MAX, |v| v.len()),
            Kept::Chat { .. } => bytes,
        };
        if state.bytes.saturating_add(retained) > MAX_TURN_BYTES {
            // Returning only part of it would leave some tool messages
            // without the field, which strict services refuse.
            *state = State {
                stopped: true,
                ..State::default()
            };
            return;
        }
        state.bytes += retained;
        state.batches.insert(
            first.id.clone(),
            Batch {
                model: model.to_owned(),
                calls: calls
                    .iter()
                    .map(|call| ChatToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    })
                    .collect(),
                kept: Arc::new(kept),
                bytes,
            },
        );
    }

    /// Only for the same model and the complete batch of calls.
    fn of(&self, model: &str, calls: &[ChatToolCall]) -> Option<(Arc<Kept>, usize)> {
        let state = self.state.lock().unwrap();
        let batch = state.batches.get(&calls.first()?.id)?;
        (batch.model == model && same_calls(&batch.calls, calls))
            .then(|| (batch.kept.clone(), batch.bytes))
    }

    /// Only the complete projected exchange can carry private items.
    pub(super) fn projected(
        &self,
        model: &str,
        messages: &[ChatMessage],
    ) -> BTreeMap<String, (Arc<Kept>, usize)> {
        let mut selected = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let dropped = self.state.lock().unwrap().dropped.clone();
        for (index, message) in messages.iter().enumerate() {
            let Some(calls) = message.tool_calls.as_deref() else {
                continue;
            };
            let Some(first) = calls.first() else { continue };
            if !seen.insert(&first.id) {
                selected.remove(&first.id);
                continue;
            }
            if message.role != "assistant"
                || message.tool_call_id.is_some()
                || dropped.contains(&first.id)
            {
                continue;
            }
            if let Some(batch) = self.of(model, calls) {
                if paired(calls, &messages[index + 1..]).is_some() {
                    selected.insert(first.id.clone(), batch);
                }
            }
        }
        selected
    }

    /// Size of what a request for these messages would return, by exchange
    /// and oldest first.
    fn sizes(
        &self,
        model: &str,
        messages: &[ChatMessage],
        refused: &[&str],
    ) -> Vec<(String, usize)> {
        let mut projected = self.projected(model, messages);
        messages
            .iter()
            .filter_map(|message| message.tool_calls.as_deref()?.first())
            .filter_map(|first| projected.remove_entry(&first.id))
            .map(|(id, (kept, size))| {
                let size = match kept.as_ref() {
                    Kept::Chat {
                        field: Some((name, _)),
                        extra,
                    } if refused.contains(name) => {
                        extra.iter().flatten().map(|v| v.to_string().len()).sum()
                    }
                    _ => size,
                };
                (id, size)
            })
            .collect()
    }

    fn echoed_in(&self, message: &str) -> bool {
        let message = letters(message);
        let state = self.state.lock().unwrap();
        let mut kept = Vec::new();
        for batch in state.batches.values() {
            match batch.kept.as_ref() {
                Kept::Chat { field, extra } => {
                    field.iter().for_each(|(_, v)| strings(v, &mut kept));
                    extra.iter().flatten().for_each(|v| strings(v, &mut kept));
                }
                Kept::Anthropic(blocks) => blocks
                    .iter()
                    .flatten()
                    .filter(|block| is_thinking(block))
                    .for_each(|block| strings(block, &mut kept)),
                Kept::Gemini(parts) => parts
                    .iter()
                    .flat_map(private_of)
                    .for_each(|value| strings(value, &mut kept)),
            }
        }
        let runs: std::collections::HashSet<&[char]> = message.windows(ECHO).collect();
        kept.into_iter().map(letters).any(|kept| match kept.len() {
            0..MIN_ECHO => false,
            MIN_ECHO..ECHO => message.windows(kept.len()).any(|run| run == kept),
            _ => !runs.is_empty() && kept.windows(ECHO).any(|run| runs.contains(run)),
        })
    }

    pub(super) fn failed(&self, call_id: &str) -> bool {
        self.failed.lock().unwrap().contains(call_id)
    }

    pub(super) fn has_batches(&self) -> bool {
        !self.state.lock().unwrap().batches.is_empty()
    }

    /// An error can quote a slice of the submitted request. Keep the
    /// service's own explanation unless it repeats returned reasoning.
    pub(super) fn protect(&self, mut error: ProviderError, habit: Option<Habit>) -> ProviderError {
        if let ProviderError::Http { body, .. } = &mut error {
            if self.echoed_in(body) {
                *body = match habit {
                    Some(Habit::Refuses(field)) => {
                        format!("Unknown field or rejected value: {field}")
                    }
                    Some(Habit::Demands(field)) => format!("Missing required field: {field}"),
                    None => WITHHELD.into(),
                };
            }
        }
        error
    }

    /// Stop for the rest of the turn, for every request alike.
    pub(super) fn stop(&self) {
        *self.state.lock().unwrap() = State {
            stopped: true,
            ..State::default()
        };
    }
}

impl ProviderClient {
    /// Remember a call that failed or never ran, for routes that tell a
    /// failure apart from a result.
    pub(crate) fn note_tool_status(&self, call_id: &str, status: crate::ToolStatus) {
        use crate::ToolStatus::{Aborted, Denied, Failed, NotExecuted, NotStarted, Rejected};
        if matches!(
            status,
            Failed | Denied | Rejected | Aborted | NotStarted | NotExecuted
        ) {
            let mut failed = self.turn_reasoning.failed.lock().unwrap();
            failed.insert(call_id.to_owned());
        }
    }

    /// Estimated size of the reasoning a request for these messages returns.
    pub(crate) fn returned_tokens(&self, model: &str, messages: &[ChatMessage]) -> u64 {
        let sizes = self.returned_sizes(model, messages);
        reasoning_tokens(sizes.iter().map(|(_, size)| size).sum())
    }

    fn returned_sizes(&self, model: &str, messages: &[ChatMessage]) -> Vec<(String, usize)> {
        if !self.turn_reasoning.has_batches() {
            return Vec::new();
        }
        let route = self.route_fingerprint(model);
        let refused: Vec<_> = self
            .learned_reasoning
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(r, h)| match h {
                Habit::Refuses(field) if r == &route => Some(*field),
                _ => None,
            })
            .collect();
        self.turn_reasoning.sizes(model, messages, &refused)
    }

    /// Keep the returned reasoning within `room` tokens by leaving out whole
    /// exchanges, oldest first. The latest one matters most: it holds the
    /// plan for the results just received, and a signed chain must end with
    /// it. Going down to half the room keeps the next cut far away.
    /// Returns the tokens still returned and the number of exchanges cut now.
    pub(crate) fn fit_returned(
        &self,
        model: &str,
        messages: &[ChatMessage],
        room: u64,
    ) -> (u64, usize) {
        let sizes = self.returned_sizes(model, messages);
        let mut total: usize = sizes.iter().map(|(_, size)| size).sum();
        if reasoning_tokens(total) <= room {
            return (reasoning_tokens(total), 0);
        }
        let mut dropped = Vec::new();
        for (id, size) in sizes {
            let limit = if total == size { room } else { room / 2 };
            if reasoning_tokens(total) <= limit {
                break;
            }
            total -= size;
            dropped.push(id);
        }
        let count = dropped.len();
        let mut state = self.turn_reasoning.state.lock().unwrap();
        state.dropped.extend(dropped);
        (reasoning_tokens(total), count)
    }
}

fn reasoning_tokens(bytes: usize) -> u64 {
    let ratio = crate::context_budget::resolve_chars_per_token(None);
    (bytes as f64 / ratio).ceil() as u64
}

/// How one service wants a reasoning field, learned from its own refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Habit {
    /// It does not accept the field.
    Refuses(&'static str),
    /// It wants the field on every earlier reply. Replies from before this
    /// turn have none left, so they carry an empty one.
    Demands(&'static str),
}

impl Habit {
    pub(super) fn apply(self, messages: &mut [Value]) {
        for message in messages.iter_mut().filter(|m| m["role"] == "assistant") {
            match self {
                Self::Refuses(CONTENT) => {
                    if let Some(chunks) = message["content"].as_array() {
                        let text: String = chunks
                            .iter()
                            .filter(|c| c["type"] == "text")
                            .filter_map(|c| c["text"].as_str())
                            .collect();
                        message["content"] = Value::String(text);
                    }
                }
                Self::Refuses(name) => {
                    if let Some(message) = message.as_object_mut() {
                        message.remove(name);
                    }
                }
                Self::Demands(name) => {
                    if message.get(name).is_none() {
                        message[name] = json!("");
                    }
                }
            }
        }
    }

    /// What an error about these exact messages teaches, if anything.
    pub(super) fn from_error(messages: &[Value], body: &[u8]) -> Option<Self> {
        let error = serde_json::from_slice::<Value>(body).ok()?;
        let replies = || messages.iter().filter(|m| m["role"] == "assistant");
        if demanding(&error) {
            let missing = |name: &str| replies().any(|m| m.get(name).is_none());
            if let Some(name) = TEXTS.into_iter().find(|name| blames(&error, name)) {
                return missing(name).then_some(Self::Demands(name));
            }
        }
        FIELDS
            .into_iter()
            .filter(|name| match *name {
                CONTENT => replies().any(|m| m["content"].is_array()),
                name => replies().any(|m| m.get(name).is_some()),
            })
            .find(|name| blames(&error, name))
            .map(Self::Refuses)
    }
}

/// Habits by route, shared by the daemon across turns so that learning one
/// costs a single extra request.
#[derive(Clone, Default)]
pub struct LearnedReasoning(Arc<Mutex<BTreeSet<(String, Habit)>>>);

impl LearnedReasoning {
    pub(super) fn apply(&self, route: &str, messages: &mut [Value]) {
        for (_, habit) in self.0.lock().unwrap().iter().filter(|(r, _)| r == route) {
            habit.apply(messages);
        }
    }

    pub(super) fn insert(&self, route: &str, habit: Habit) {
        let mut known = self.0.lock().unwrap();
        let opposite = match habit {
            Habit::Demands(name) => Habit::Refuses(name),
            Habit::Refuses(name) => Habit::Demands(name),
        };
        known.remove(&(route.to_owned(), opposite));
        if known.len() < MAX_LEARNED {
            known.insert((route.to_owned(), habit));
        }
    }
}

fn messages_of(error: &Value) -> impl Iterator<Item = &str> {
    [
        &error["error"]["message"],
        &error["message"],
        &error["detail"],
        &error["error"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
}

/// "The `reasoning_content` … must be passed back to the API."
fn demanding(error: &Value) -> bool {
    messages_of(error).any(|text| {
        let text = text.to_ascii_lowercase();
        ["passed back", "pass back", "missing", "is required"]
            .iter()
            .any(|words| text.contains(words))
    })
}

/// Whether an error names this exact request field.
fn blames(error: &Value, field: &str) -> bool {
    let ends_with_field = |path: &str| {
        path.rsplit(['.', '/', ']'])
            .next()
            .is_some_and(|last| last == field)
    };
    let located = |detail: &Value| {
        detail.as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["loc"]
                    .as_array()
                    .is_some_and(|loc| loc.iter().any(|part| part == field))
            })
        })
    };
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let quoted = |text: &str| {
        text.match_indices(field).any(|(at, _)| {
            !text[..at].ends_with(word) && !text[at + field.len()..].starts_with(word)
        })
    };
    [&error["error"]["param"], &error["param"]]
        .into_iter()
        .filter_map(Value::as_str)
        .any(ends_with_field)
        || located(&error["detail"])
        || located(&error["error"]["detail"])
        || messages_of(error).any(quoted)
}

/// Whether an Anthropic error is about returned thinking blocks.
pub(super) fn blames_thinking(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|error| {
        ["thinking", "redacted_thinking", "signature"]
            .iter()
            .any(|word| blames(&error, word))
    })
}

/// Rebuilds the reasoning of one streamed Chat reply.
#[derive(Default)]
pub(super) struct ReasoningCollector {
    text: Option<(&'static str, String)>,
    details: Vec<Map<String, Value>>,
    broken: bool,
    /// Anthropic blocks relayed by a proxy such as LiteLLM.
    blocks: Vec<Map<String, Value>>,
    /// Thinking chunks found inside `content`.
    chunks: Vec<Value>,
    extra: BTreeMap<usize, Value>,
}

impl ReasoningCollector {
    /// The first name a reply uses is kept: some services send both.
    pub(super) fn text(&mut self, field: &'static str, delta: &str) {
        match &mut self.text {
            Some((name, text)) if *name == field => text.push_str(delta),
            Some(_) => {}
            None => self.text = Some((field, delta.to_owned())),
        }
    }

    /// Fragments of one entry share its index and type. Their text joins and
    /// the other keys keep the last value sent.
    pub(super) fn details(&mut self, entries: &[Value]) {
        for entry in entries {
            let Some(entry) = entry.as_object() else {
                self.broken = true;
                continue;
            };
            let same = |old: &&mut Map<String, Value>| {
                entry
                    .get("index")
                    .filter(|i| i.is_u64())
                    .is_some_and(|i| old.get("index") == Some(i))
                    && entry.get("type").is_none_or(|t| old.get("type") == Some(t))
            };
            match self.details.iter_mut().find(same) {
                Some(old) => {
                    if ["id", "format", "signature"].iter().any(|key| {
                        let nonempty = |v: &&str| !v.is_empty();
                        old.get(*key)
                            .and_then(Value::as_str)
                            .filter(nonempty)
                            .zip(entry.get(*key).and_then(Value::as_str).filter(nonempty))
                            .is_some_and(|(a, b)| a != b)
                    }) {
                        self.broken = true;
                    }
                    join(old, entry, &["text", "summary", "data", "encrypted"]);
                }
                None if matches!(
                    entry.get("type").and_then(Value::as_str),
                    Some(
                        "reasoning.text" | "reasoning.summary" | "reasoning.encrypted" | "summary"
                    )
                ) =>
                {
                    self.details.push(entry.clone())
                }
                None => self.broken = true,
            }
        }
    }

    /// These fragments have no index: a signature closes the current block.
    pub(super) fn blocks(&mut self, blocks: &[Value]) {
        for value in blocks {
            let Some(block) = value.as_object() else {
                self.blocks.push(Map::new());
                continue;
            };
            let open = self.blocks.last_mut().filter(|last| {
                block.get("type") == Some(&json!("thinking"))
                    && last.get("type") == Some(&json!("thinking"))
                    && !signed(last)
            });
            match open {
                Some(last) => join(last, block, &["thinking"]),
                None => self.blocks.push(block.clone()),
            }
        }
    }

    /// `{"type":"thinking","thinking":[{"type":"text","text":…}]}`. Returns
    /// the readable text of the chunk.
    pub(super) fn chunk(&mut self, chunk: &Value) -> String {
        let text: String = chunk["thinking"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect();
        match self.chunks.last_mut().and_then(Value::as_object_mut) {
            Some(last) if last.get("closed") != Some(&json!(true)) => {
                if let Some(parts) = last.get_mut("thinking").and_then(Value::as_array_mut) {
                    let new = chunk["thinking"].as_array().into_iter().flatten();
                    for part in new {
                        match (parts.last_mut(), part["text"].as_str()) {
                            (Some(Value::Object(old)), Some(_)) if old.contains_key("text") => {
                                if let Some(part) = part.as_object() {
                                    join(old, part, &["text"]);
                                }
                            }
                            _ => parts.push(part.clone()),
                        }
                    }
                }
                for (key, value) in chunk.as_object().into_iter().flatten() {
                    if key != "thinking" && !value.is_null() {
                        last.insert(key.clone(), value.clone());
                    }
                }
            }
            _ => self.chunks.push(chunk.clone()),
        }
        text
    }

    pub(super) fn extra(&mut self, call: usize, value: &Value) {
        if let Some(signature) = value["google"]["thought_signature"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            self.extra
                .insert(call, json!({"google":{"thought_signature":signature}}));
        }
    }

    /// `calls` are the stream indexes of the finished calls, in order. Only
    /// one field goes back: the most exact one the service sent.
    pub(super) fn finish(&mut self, calls: &[usize]) -> Kept {
        let taken = std::mem::take(self);
        let list = |items: Vec<_>| Value::Array(items.into_iter().map(Value::Object).collect());
        let field = if !taken.chunks.is_empty() {
            Some((CONTENT, Value::Array(taken.chunks)))
        } else if !taken.blocks.is_empty() && taken.blocks.iter().all(whole_block) {
            Some((BLOCKS, list(taken.blocks)))
        } else if !taken.details.is_empty() && !taken.broken {
            Some((DETAILS, list(taken.details)))
        } else {
            taken.text.map(|(name, text)| (name, Value::String(text)))
        };
        Kept::Chat {
            field,
            extra: calls.iter().map(|i| taken.extra.get(i).cloned()).collect(),
        }
    }
}

fn whole_block(block: &Map<String, Value>) -> bool {
    match block.get("type").and_then(Value::as_str) {
        Some("thinking") => signed(block) && block.get("thinking").is_some_and(Value::is_string),
        Some("redacted_thinking") => block
            .get("data")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty()),
        _ => false,
    }
}

fn signed(block: &Map<String, Value>) -> bool {
    block
        .get("signature")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

fn join(old: &mut Map<String, Value>, new: &Map<String, Value>, texts: &[&str]) {
    for (key, value) in new.iter().filter(|(_, value)| !value.is_null()) {
        match (old.get_mut(key), value) {
            (Some(Value::String(old)), Value::String(new)) if texts.contains(&key.as_str()) => {
                old.push_str(new)
            }
            _ => {
                old.insert(key.clone(), value.clone());
            }
        }
    }
}

/// The blocks of one streamed Anthropic reply, in their own order.
#[derive(Default)]
pub(super) struct BlockCollector(BTreeMap<usize, Option<Value>>);

impl BlockCollector {
    pub(super) fn start(&mut self, index: usize, block: &Value) {
        let kept = match block["type"].as_str() {
            Some("tool_use") => None,
            Some("text" | "thinking" | "redacted_thinking") => Some(block.clone()),
            _ => return,
        };
        self.0.insert(index, kept);
    }

    pub(super) fn delta(&mut self, index: usize, delta: &Value) {
        let Some(Some(block)) = self.0.get_mut(&index) else {
            return;
        };
        let key = match (block["type"].as_str(), delta["type"].as_str()) {
            (Some("thinking"), Some("thinking_delta")) => "thinking",
            (Some("thinking"), Some("signature_delta")) => "signature",
            (Some("text"), Some("text_delta")) => "text",
            _ => return,
        };
        if let Some(new) = delta[key].as_str() {
            match &mut block[key] {
                Value::String(old) => old.push_str(new),
                other => *other = json!(new),
            }
        }
    }

    pub(super) fn redacted(&self, index: usize) -> bool {
        self.0
            .get(&index)
            .and_then(Option::as_ref)
            .is_some_and(|block| block["type"] == "redacted_thinking")
    }

    pub(super) fn finish(&mut self) -> Kept {
        let blocks = std::mem::take(&mut self.0).into_values();
        // An empty text block is refused, and says nothing.
        Kept::Anthropic(
            blocks
                .filter(|b| !b.as_ref().is_some_and(|b| b["text"] == ""))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests;
