//! Wire projection: translating engine events into client-facing frames and
//! deriving per-session summaries from the journal.

use kepik_core::engine::ObservedUsageTotals;
use kepik_core::engine_event::PhaseObservation;
use kepik_core::journal::{Journal, JournalEvent};
use kepik_core::provider::ProviderEvent;
use kepik_core::{EngineEvent, TurnPhase};
use kepik_types::{
    SessionSnapshot, SessionSummary, SubagentProgressEvent, SubagentReportEnvelope,
    SubagentSpawnEvent, SubagentSteerEvent, TerritoryLease, WireEvent, EVENT_SUBAGENT_PROGRESS,
    EVENT_SUBAGENT_REPORT, EVENT_SUBAGENT_SPAWN, EVENT_SUBAGENT_STEER,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn next_event_n(sequence: &Mutex<BTreeMap<String, u64>>, session_id: &str) -> u64 {
    let mut sequences = sequence.lock().expect("event sequence lock poisoned");
    let next = sequences.entry(session_id.to_owned()).or_insert(0);
    *next = next.saturating_add(1);
    *next
}

pub(crate) fn summary_from_journal(
    session_id: &str,
    journal: &Journal,
    meta: &Map<String, Value>,
) -> SessionSummary {
    let last_event_n = journal
        .events()
        .last()
        .and_then(|event| event.n())
        .unwrap_or_default();
    let recorded_title = meta
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty() && *title != session_id);
    SessionSummary {
        session_id: session_id.into(),
        cwd: meta.get("cwd").and_then(Value::as_str).unwrap_or("").into(),
        title: recorded_title
            .map(str::to_owned)
            .or_else(|| derived_title(journal))
            .unwrap_or_else(|| session_id.into()),
        model: meta
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        owner: None,
        view_only: false,
        running: journal.turn_is_open(),
        last_event_n,
    }
}

/// A readable session title derived from the first user message.
///
/// Older sessions carry no `meta.title`, so `sessions` used to return the raw
/// session id. A client cannot tell two `s_<hex>` rows apart; the first user
/// line is the title a person recognises. One line, whitespace collapsed, at
/// most 72 characters; never a secret (the journal boundary already redacts).
fn derived_title(journal: &Journal) -> Option<String> {
    let text = journal.events().iter().find_map(|event| {
        if event.kind() != Some("user") {
            return None;
        }
        event
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    })?;
    let first_line = text.lines().next().unwrap_or(text);
    let collapsed = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = collapsed.chars().take(72).collect::<String>();
    let title = title.trim_end();
    (!title.is_empty()).then(|| title.to_owned())
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(crate) fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

/// Recover only an unexpired wait in the running turn. The replay cursor
/// can already be past this row. Never copy the service's free-form reason.
pub(crate) fn active_retry(events: &[JournalEvent]) -> Option<Value> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let start = events
        .iter()
        .rposition(|r| r.kind() == Some("turn_start"))?;
    let turn = events[start].get("turn_id")?.as_str()?;
    let row = events[start + 1..].iter().rev().find(|r| {
        matches!(
            r.kind(),
            Some("retry" | "provider_request" | "turn_end" | "error")
        )
    })?;
    if row.kind() != Some("retry") || row.get("turn_id")?.as_str()? != turn {
        return None;
    }
    let started = std::time::Duration::try_from_secs_f64(row.get("ts")?.as_f64()?).ok()?;
    let delay = row.get("delay_ms")?.as_u64()?;
    let left = delay.saturating_sub(u64::try_from(now.checked_sub(started)?.as_millis()).ok()?);
    if left < 1000 {
        return None;
    }
    let status = row
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok());
    let class = kepik_types::provider_retry_class(row.get("class")?.as_str()?, status);
    // The row names the attempt when it differs from the total of the turn.
    let attempt = row.get("attempt").or_else(|| row.get("retry"))?.as_u64()?;
    let mut payload = json!({"turn_id":turn,"class":class,"attempt":attempt,"delay_ms":left});
    if let Some(status) = status {
        payload["status"] = json!(status);
    }
    Some(payload)
}

pub(crate) fn session_id_from<'a>(params: &'a Value, method: &str) -> io::Result<&'a str> {
    params
        .get("session_id")
        .or_else(|| params.get("session"))
        .or_else(|| params.get("sid"))
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(format!("{method} requires session")))
}

pub(crate) fn event_to_wire(
    session_id: &str,
    event: EngineEvent,
    sequence: &Mutex<BTreeMap<String, u64>>,
    turn_id: Option<&str>,
) -> Option<WireEvent> {
    let mut retry_row = None;
    let mut error_row = None;
    let (kind, mut payload) = match event {
        EngineEvent::TurnStarted {
            turn_id,
            context_boundary_n,
        } => (
            "turn_start",
            json!({"turn_id": turn_id, "context_boundary_n": context_boundary_n}),
        ),
        EngineEvent::Phase(PhaseObservation {
            phase: TurnPhase::Complete | TurnPhase::Failed,
            ..
        }) => return None,
        // H1 (engine observation layer): the phase match grows exhaustively,
        // but the wire vocabulary stays frozen at the three legacy names the
        // shipped client understands. Journal_n/receipt_count and the richer
        // observation names are an engine-level contract (kepik-core) and are
        // not projected to the wire yet, so a frozen client never receives an
        // unknown phase string; adopting them in the UI is later M8 work.
        EngineEvent::Phase(observation) => (
            "phase",
            json!({"phase": match observation.phase {
                TurnPhase::Starting => "starting",
                TurnPhase::Streaming => "streaming",
                TurnPhase::Finalizing => "finalizing",
                TurnPhase::Idle
                | TurnPhase::Boundary
                | TurnPhase::Preparing
                | TurnPhase::ToolBatch
                | TurnPhase::Execute
                | TurnPhase::ReviewDeepThink
                | TurnPhase::Closing => return None,
                TurnPhase::Complete | TurnPhase::Failed => unreachable!(),
            }}),
        ),
        EngineEvent::UserAccepted { text, event_n } => {
            ("user", json!({"text": text, "accepted_event_n": event_n}))
        }
        EngineEvent::AssistantDelta { text } => ("text", json!({"text": text})),
        EngineEvent::AssistantCommitted { text } => ("assistant_committed", json!({"text": text})),
        // P4 (note-ownership): an engine-emitted announcement. The wire kind
        // is `"note"` with the bare `{"text": ...}` payload; the shipped TUI
        // has no render arm yet (unknown kinds are dropped), so rendering
        // rides M10 as a recorded deferral. `stream_spool_kind` stays
        // thinking/text/tool/result, so note frames never enter the spool.
        EngineEvent::PlanUpdated(snapshot) => ("todo", snapshot),
        EngineEvent::ProviderRetry {
            retry_n,
            class,
            status,
            attempt,
            delay_ms,
        } => {
            retry_row = Some(retry_n);
            let mut payload = json!({"class":class,"attempt":attempt,"delay_ms":delay_ms});
            if let Some(status) = status {
                payload["status"] = json!(status);
            }
            ("provider_retry", payload)
        }
        EngineEvent::Note { text } => ("note", json!({"text": text})),
        EngineEvent::ToolCall {
            call_id,
            name,
            arguments,
        } => (
            "tool",
            json!({"call_id": call_id, "tool": name, "arguments": arguments}),
        ),
        EngineEvent::ToolResult(result) => (
            "result",
            json!({
                "call_id": result.call_id,
                "tool": result.name,
                "status": result.status,
                "executed": result.executed,
                "text": result.text,
                "receipt_id": result.receipt_id,
                "error_kind": result.error_kind,
                "meta": result.meta,
            }),
        ),
        // B4(b4): the engine owns live children. Its durable `subagent_spawn` /
        // `subagent_finish` rows are projected onto the live wire under the
        // journal's own kind names, so a client can correlate the frame with
        // replay. The frame carries the ENGINE's facts (child session, mode,
        // resolved caps); the daemon's vNext RPC registry is not consulted.
        EngineEvent::SubagentSpawn {
            handle,
            call_id,
            name,
            group_id,
            child_session_id,
            task,
            objective,
            deliverable,
            model,
            mode,
            max_steps,
            timeout_s,
            max_tokens,
        } => (
            "subagent_spawn",
            json!({
                "session_id": child_session_id,
                "child_session_id": child_session_id,
                "call_id": call_id,
                "name": name,
                "group_id": group_id,
                "handle": handle,
                "task": task,
                "objective": objective,
                "deliverable": deliverable,
                "model": model,
                "mode": mode,
                "max_steps": max_steps,
                "timeout_s": timeout_s,
                "max_tokens": max_tokens,
                "source": "engine",
            }),
        ),
        EngineEvent::SubagentProgress {
            handle,
            child_session_id,
            step_n,
            tokens_used,
            status,
            active_tool,
        } => (
            "subagent_progress",
            json!({
                "session_id": child_session_id,
                "child_session_id": child_session_id,
                "handle": handle,
                "step_n": step_n,
                "tokens_used": tokens_used,
                "status": status,
                "active_tool": active_tool,
                "source": "engine",
            }),
        ),
        EngineEvent::SubagentFinish {
            handle,
            call_id,
            name,
            group_id,
            child_session_id,
            status,
            report_ok,
            error,
        } => (
            "subagent_finish",
            json!({
                "session_id": child_session_id,
                "child_session_id": child_session_id,
                "call_id": call_id,
                "name": name,
                "group_id": group_id,
                "handle": handle,
                "status": status,
                "report_ok": report_ok,
                "error": error,
                "source": "engine",
            }),
        ),
        EngineEvent::SubagentReports { ids, names } => (
            "subagent_message",
            json!({"source": "collected", "direction": "received", "ids": ids, "names": names}),
        ),
        EngineEvent::SubagentMessage {
            group_id,
            from_handle,
            to_handle,
            from_name,
            to_name,
            text,
        } => (
            "subagent_message",
            json!({
                "group_id": group_id,
                "from_handle": from_handle,
                "to_handle": to_handle,
                "from_name": from_name,
                "to_name": to_name,
                "text": text,
                "source": "engine",
            }),
        ),
        EngineEvent::SteeringInjected {
            qid,
            text,
            seam,
            event_n,
        } => (
            "user",
            json!({"text": text, "accepted_event_n":event_n, "steer":true,"steer_qid":qid,"seam":seam}),
        ),
        // F6a4 — the request-scoped context observation of the current attempt.
        // The frame keeps the journal's own kind name for its stage
        // (`provider_request` when the attempt starts, `provider_done` when its
        // observation is complete), so a client correlates the live copy with
        // the durable row that made it true. It travels as a LIVE frame with no
        // `journal_n`: the durable row is replayed on its own, and letting a
        // context frame move the client's replay cursor could skip transcript
        // rows the client has not seen.
        EngineEvent::ProviderContext {
            stage,
            request_id,
            turn_id,
            context_n,
            omitted_input_media_n,
            input_image_omission,
            model,
            context_window,
            context_usage,
        } => {
            let mut payload = json!({
                "request_id": request_id,
                "turn_id": turn_id,
                "context_n": context_n,
                "model": model,
            });
            // Fail closed: the live context frame is an observation, never
            // authority. A payload that is not an object, or an observation
            // that does not serialize, drops this frame instead of panicking
            // the task that serves the connection.
            let fields = payload.as_object_mut()?;
            if let Some(window) = context_window {
                fields.insert("context_window".into(), Value::from(window));
            }
            if let Some(n) = omitted_input_media_n {
                fields.insert("omitted_input_media_n".into(), Value::from(n));
                if let Some(counts) = input_image_omission {
                    fields.insert(
                        "input_image_omission".into(),
                        serde_json::to_value(counts).ok()?,
                    );
                }
            }
            if let Some(usage) = context_usage {
                let Ok(usage) = serde_json::to_value(usage) else {
                    return None;
                };
                fields.insert("context_usage".into(), usage);
            }
            (stage.as_str(), payload)
        }
        EngineEvent::Error {
            message,
            provider_code,
            http_status,
            stage,
            classification,
            journal_n,
        } => {
            error_row = journal_n;
            let mut payload = json!({"message": message, "terminal": true,
                "stage":stage.as_str(),"classification":classification.as_str()});
            if let Some(code) = provider_code {
                payload["provider_code"] = json!(code);
            }
            if let Some(status) = http_status {
                payload["http_status"] = json!(status);
            }
            ("error", payload)
        }
        EngineEvent::TurnEnded { reason, axis } => {
            let status = match reason.as_str() {
                "done" => "done",
                "interrupted" => "cancelled",
                "budget" => "budget",
                _ => "error",
            };
            let mut payload = json!({"reason": reason, "status": status});
            if let Some(axis) = axis {
                payload["axis"] = json!(axis);
            }
            ("turn_end", payload)
        }
        EngineEvent::ReasoningDelta {
            request_id,
            text,
            summary,
            elapsed_ms,
        } => {
            if request_id.is_empty() || text.is_empty() {
                return None;
            }
            (
                "thinking",
                thinking_payload(&text, &request_id, summary, Some(elapsed_ms)),
            )
        }
        // Opaque provider artifacts belong to session continuation only.
        EngineEvent::Provider(ProviderEvent::Artifact(_)) => return None,
        EngineEvent::Provider(ProviderEvent::FinishMetadata(value)) => (
            "finish_metadata",
            json!({"value": public_finish_metadata(&value)}),
        ),
        EngineEvent::Provider(ProviderEvent::Usage(usage)) => (
            "usage",
            json!({
                "prompt_tokens": usage.prompt_tokens,
                "completion_tokens": usage.completion_tokens,
                "total_tokens": usage.total_tokens,
            }),
        ),
        EngineEvent::Provider(ProviderEvent::Error(message)) => {
            ("error", json!({"message": message, "terminal": false}))
        }
        EngineEvent::Provider(_) => return None,
        EngineEvent::DeepThink(dt) => {
            if dt.kind == "thinking" {
                return None;
            }
            let mut payload = if dt.payload.is_object() {
                dt.payload.clone()
            } else {
                json!({ "value": dt.payload })
            };
            if let Some(object) = payload.as_object_mut() {
                object.remove("event");
                object
                    .entry("phase")
                    .or_insert_with(|| Value::String(dt.phase.clone()));
                object
                    .entry("run")
                    .or_insert_with(|| Value::String(dt.run.clone()));
                object
                    .entry("schema")
                    .or_insert_with(|| Value::String(dt.schema.to_owned()));
            }
            if let Some(turn_id) = turn_id {
                if let Some(object) = payload.as_object_mut() {
                    object
                        .entry("turn_id")
                        .or_insert_with(|| Value::String(turn_id.into()));
                }
            }
            let n = next_event_n(sequence, session_id);
            return Some(WireEvent::live(session_id, n, dt.kind.as_str(), payload));
        }
    };
    if let Some(turn_id) = turn_id {
        if let Some(object) = payload.as_object_mut() {
            object
                .entry("turn_id")
                .or_insert_with(|| Value::String(turn_id.into()));
        }
    }
    let n = next_event_n(sequence, session_id);
    if kind == "user" {
        // The accepted prompt's durable identity is its journal row, not this
        // socket's transport sequence. The replay path maps the same row with
        // `e_journal_{session}_{n}`; giving the live copy the same identity
        // lets a reconnect replay dedupe against the live bubble instead of
        // painting one accepted prompt twice (dossier r8).
        if let Some(accepted) = payload.get("accepted_event_n").and_then(Value::as_u64) {
            let mut wire = WireEvent::live(session_id, n, kind, payload);
            wire.journal_n = Some(accepted);
            wire.server_event_id = Some(format!("e_journal_{session_id}_{accepted}"));
            return Some(wire);
        }
    }
    let mut wire = WireEvent::live(session_id, n, kind, payload);
    // The socket strips this private fence before delivery. A live
    // wait must not advance the client's journal cursor.
    if let Some(row) = retry_row {
        wire.extra.insert("retry_n".into(), json!(row));
    }
    // A reconnect can replay the error before its delayed live broadcast.
    // Share its identity without advancing the live consumer's replay cursor.
    if let Some(row) = error_row {
        wire.server_event_id = Some(format!("e_journal_{session_id}_{row}"));
    }
    Some(wire)
}

// A terminal Chat choice can still contain a delta and opaque artifacts.
fn public_finish_metadata(value: &Value) -> Value {
    let mut fields = Map::new();
    for key in ["finish_reason", "stop_reason", "finishReason", "status"] {
        if let Some(reason) = value[key].as_str() {
            fields.insert(key.into(), reason.into());
        }
    }
    Value::Object(fields)
}

fn thinking_payload(text: &str, request: &str, summary: bool, elapsed_ms: Option<u64>) -> Value {
    let mut payload = json!({"text":text,"response_id":request,"summary":summary});
    if !summary {
        payload["reasoning"] = "raw".into();
    }
    if let Some(ms) = elapsed_ms {
        payload["elapsed_ms"] = ms.into();
    }
    payload
}

// Old spools wrote false even when the provider never marked the delta.
// Validate before coalescing so an unmarked fragment cannot join a raw one.
fn display_reasoning(payload: &Value) -> Option<(&str, &str, bool, Option<u64>)> {
    let summary = payload["summary"].as_bool()?;
    if !summary && payload["reasoning"] != "raw" {
        return None;
    }
    Some((
        payload["text"].as_str().filter(|s| !s.is_empty())?,
        payload["response_id"].as_str().filter(|s| !s.is_empty())?,
        summary,
        payload["elapsed_ms"].as_u64(),
    ))
}

/// F6a4 — the provider attempt that is CURRENT at attach time, projected from
/// the same durable prefix the replay is built from.
///
/// The newest `provider_request` row names the attempt (its request, turn, and
/// model). A `provider_done` row that follows it and carries the SAME request
/// id is that attempt's completion; only then are its reported input and the
/// window frozen at dispatch projected. A completion that reports no input, a
/// request still in flight, or a completion whose limits were not attributable
/// leaves those fields absent, so a reconnecting client shows "no reported
/// input" instead of borrowing another attempt's numbers. A replay suffix that
/// starts below the request row still receives this identity, which is the
/// whole point of carrying it beside the replay.
pub(crate) fn current_context_projection(
    events: &[kepik_core::journal::JournalEvent],
) -> Option<Value> {
    let (position, request) = events
        .iter()
        .enumerate()
        .rev()
        .find(|(_, event)| event.kind() == Some("provider_request"))?;
    let request_id = request
        .get("request_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let request_model = request.get("model").and_then(Value::as_str);
    let request_turn = request.get("turn_id").and_then(Value::as_str);
    let context_n = request.n()?;

    // A request is no longer current once a newer turn or model boundary was
    // durably entered without a replacement request. This prevents a
    // completed A request from being resurrected after A -> B, A -> A, or a
    // cancelled turn that never reached provider dispatch. The boundary scan
    // is deliberately over the full journal, not the replay suffix.
    if events[position + 1..]
        .iter()
        .any(|event| match event.kind() {
            Some("turn_start") => true,
            Some("meta") if event.get("model").is_some() => true,
            _ => false,
        })
    {
        return None;
    }

    let mut context = json!({
        "request_id": request_id,
        "turn_id": request.get("turn_id").and_then(Value::as_str),
        "context_n": context_n,
        "model": request_model,
    });
    let completion = events[position + 1..].iter().find(|event| {
        event.kind() == Some("provider_done")
            && event.get("request_id").and_then(Value::as_str) == Some(request_id)
            && event.get("turn_id").and_then(Value::as_str) == request_turn
            && event.get("model").and_then(Value::as_str) == request_model
            && event.get("context_n").and_then(Value::as_u64) == Some(context_n)
    });
    if let Some(completion) = completion {
        // Fail closed: an unenriched projection is still a projection, but a
        // panic here would kill the connection that asked for it.
        let fields = context.as_object_mut()?;
        if let Some(usage) = completion.get("context_usage") {
            fields.insert("context_usage".into(), usage.clone());
        }
        if let Some(window) = completion.get("context_window") {
            fields.insert("context_window".into(), window.clone());
        }
    }
    Some(context)
}

// Live event name and the journal kind of its temporary transport copy.
const STREAM_SPOOL: &[(&str, &str)] = &[
    ("thinking", "stream_thinking"),
    ("text", "stream_text"),
    ("tool", "stream_tool"),
    ("result", "stream_result"),
];

pub(crate) fn stream_spool_kind(event: &str) -> Option<&'static str> {
    STREAM_SPOOL
        .iter()
        .find_map(|&(name, kind)| (name == event).then_some(kind))
}

const STREAM_SPOOL_COALESCE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(150);
const STREAM_SPOOL_COALESCE_BYTES: usize = 2048;

enum SpoolCommand {
    Event(Box<WireEvent>, Option<u64>),
    Flush(Option<std::sync::mpsc::SyncSender<()>>),
}

struct PendingStreamDelta {
    kind: &'static str,
    event: String,
    event_n: Option<u64>,
    turn_id: Option<String>,
    provider_request_n: Option<u64>,
    response_id: Option<String>,
    summary: bool,
    elapsed_ms: Option<u64>,
    text: String,
    first_at: std::time::Instant,
}

type SpoolSender = std::sync::mpsc::Sender<SpoolCommand>;

/// Spools of the running turns, by conversation. Weak: a finished turn must
/// still be able to close its channel.
#[derive(Clone, Default)]
pub(crate) struct RunningStreams(
    std::sync::Arc<Mutex<BTreeMap<String, std::sync::Weak<SpoolSender>>>>,
);

impl RunningStreams {
    /// Write the text already sent to clients before a new client reads the
    /// journal. Without this, the last words before it opened are in neither.
    pub(crate) fn flush(&self, session_id: &str) {
        let Some(tx) = self
            .0
            .lock()
            .expect("running stream lock poisoned")
            .get(session_id)
            .and_then(std::sync::Weak::upgrade)
        else {
            return;
        };
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
        if tx.send(SpoolCommand::Flush(Some(done_tx))).is_ok() {
            drop(tx);
            // A stuck disk must not block opening the conversation.
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(1));
        }
    }
}

/// Newest text or reasoning a snapshot holds. The same words still waiting in
/// the live channel must not be sent again. Other events carry exact ids.
pub(crate) fn streamed_through(result: Option<&Value>) -> u64 {
    result
        .and_then(|result| result["live_tail"].as_array())
        .into_iter()
        .flatten()
        .filter(|row| matches!(row["event"].as_str(), Some("text" | "thinking")))
        .filter_map(|row| row["event_n"].as_u64())
        .max()
        .unwrap_or_default()
}

/// Per-turn non-blocking stream-spool coalescer.
///
/// Holds one lazily-opened `Journal` handle on a dedicated `spawn_blocking`
/// worker, coalescing consecutive `stream_text` / `stream_thinking` deltas
/// over ~150ms or >= 2 KiB via `Journal::emit_volatile` (no `fsync` per delta),
/// and flushing immediately on stream-kind switches, non-delta/tool/terminal
/// events, and at turn end.
pub(crate) struct StreamSpooler {
    kepik_home: std::path::PathBuf,
    session_id: String,
    running: RunningStreams,
    tx: Option<std::sync::Arc<SpoolSender>>,
    worker: Option<tokio::task::JoinHandle<()>>,
    provider_request_n: Option<u64>,
}

impl StreamSpooler {
    pub(crate) fn new(
        kepik_home: impl Into<std::path::PathBuf>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            kepik_home: kepik_home.into(),
            session_id: session_id.into(),
            running: RunningStreams::default(),
            tx: None,
            worker: None,
            provider_request_n: None,
        }
    }

    pub(crate) fn listed_in(mut self, running: &RunningStreams) -> Self {
        self.running = running.clone();
        self
    }

    fn ensure_worker(&mut self) -> &SpoolSender {
        if self.tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let kepik_home = self.kepik_home.clone();
            let session_id = self.session_id.clone();
            let worker = tokio::task::spawn_blocking(move || {
                run_stream_spool_worker(&kepik_home, &session_id, rx);
            });
            let tx = std::sync::Arc::new(tx);
            self.running
                .0
                .lock()
                .expect("running stream lock poisoned")
                .insert(self.session_id.clone(), std::sync::Arc::downgrade(&tx));
            self.tx = Some(tx);
            self.worker = Some(worker);
        }
        self.tx
            .as_ref()
            .expect("stream spool worker sender initialized")
    }

    pub(crate) fn record(&mut self, wire: &WireEvent) {
        if wire.event == "provider_request" {
            self.provider_request_n = wire.payload.get("context_n").and_then(Value::as_u64);
        } else if stream_spool_kind(&wire.event).is_some() {
            let attempt = self.provider_request_n;
            let _ = self
                .ensure_worker()
                .send(SpoolCommand::Event(Box::new(wire.clone()), attempt));
        } else if matches!(
            wire.event.as_str(),
            "assistant_committed" | "turn_start" | "turn_end" | "error"
        ) {
            self.provider_request_n = None;
            self.flush_hint();
        }
    }

    pub(crate) fn flush_hint(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(SpoolCommand::Flush(None));
        }
    }

    pub(crate) fn flush_sync(&self) {
        if let Some(tx) = &self.tx {
            let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
            if tx.send(SpoolCommand::Flush(Some(done_tx))).is_ok() {
                let _ = done_rx.recv();
            }
        }
    }

    pub(crate) async fn finish(mut self) {
        if let Some(tx) = self.tx.take() {
            let mut running = self.running.0.lock().expect("running stream lock poisoned");
            if running
                .get(&self.session_id)
                .is_some_and(|listed| std::ptr::eq(listed.as_ptr(), std::sync::Arc::as_ptr(&tx)))
            {
                running.remove(&self.session_id);
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.await;
        }
    }
}

fn flush_pending_stream_delta(
    kepik_home: &Path,
    session_id: &str,
    journal: &mut Option<Journal>,
    pending: &mut Option<PendingStreamDelta>,
) {
    let Some(delta) = pending.take() else {
        return;
    };
    let Some(journal) = open_spool_journal(kepik_home, session_id, journal) else {
        return;
    };
    let payload = if let Some(request) = &delta.response_id {
        thinking_payload(&delta.text, request, delta.summary, delta.elapsed_ms)
    } else {
        let mut object = json!({ "text": delta.text });
        if let Some(turn_id) = &delta.turn_id {
            object["turn_id"] = Value::String(turn_id.clone());
        }
        object
    };
    let mut fields = json!({
        "event": delta.event,
        "event_n": delta.event_n,
        "turn_id": delta.turn_id,
        "payload": payload,
    });
    if let Some(n) = delta
        .provider_request_n
        .filter(|_| delta.kind == "stream_text")
    {
        fields["provider_request_n"] = json!(n);
    }
    let _ = journal.emit_volatile(delta.kind, fields);
}

fn open_spool_journal<'a>(
    kepik_home: &Path,
    session_id: &str,
    slot: &'a mut Option<Journal>,
) -> Option<&'a mut Journal> {
    if slot.is_none() {
        *slot = Journal::open_existing(kepik_home, session_id).ok();
    }
    slot.as_mut()
}

fn run_stream_spool_worker(
    kepik_home: &Path,
    session_id: &str,
    rx: std::sync::mpsc::Receiver<SpoolCommand>,
) {
    let mut journal: Option<Journal> = None;
    let mut pending: Option<PendingStreamDelta> = None;

    loop {
        let msg = match pending.as_ref() {
            Some(current) => {
                let remaining =
                    STREAM_SPOOL_COALESCE_INTERVAL.saturating_sub(current.first_at.elapsed());
                match rx.recv_timeout(remaining) {
                    Ok(cmd) => cmd,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        flush_pending_stream_delta(
                            kepik_home,
                            session_id,
                            &mut journal,
                            &mut pending,
                        );
                        continue;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            },
        };

        match msg {
            SpoolCommand::Flush(ack) => {
                flush_pending_stream_delta(kepik_home, session_id, &mut journal, &mut pending);
                if let Some(ack) = ack {
                    let _ = ack.send(());
                }
            }
            SpoolCommand::Event(wire, provider_request_n) => {
                let Some(kind) = stream_spool_kind(&wire.event) else {
                    continue;
                };
                if matches!(kind, "stream_text" | "stream_thinking") {
                    let (text, response_id, summary, elapsed_ms) = if kind == "stream_thinking" {
                        let Some((text, request, summary, ms)) = display_reasoning(&wire.payload)
                        else {
                            continue;
                        };
                        (text, Some(request), summary, ms)
                    } else {
                        let Some(text) = wire.payload["text"].as_str() else {
                            continue;
                        };
                        (text, None, false, None)
                    };
                    let matches_pending = pending.as_ref().is_some_and(|current| {
                        current.kind == kind
                            && current.turn_id == wire.turn_id
                            && current.provider_request_n == provider_request_n
                            && current.response_id.as_deref() == response_id
                            && current.summary == summary
                    });
                    if !matches_pending {
                        flush_pending_stream_delta(
                            kepik_home,
                            session_id,
                            &mut journal,
                            &mut pending,
                        );
                    }
                    let flush_now = match pending.as_mut() {
                        Some(current) => {
                            current.text.push_str(text);
                            current.event_n = wire.event_n;
                            current.elapsed_ms = elapsed_ms.or(current.elapsed_ms);
                            current.text.len() >= STREAM_SPOOL_COALESCE_BYTES
                                || current.first_at.elapsed() >= STREAM_SPOOL_COALESCE_INTERVAL
                        }
                        None => {
                            let immediate = text.len() >= STREAM_SPOOL_COALESCE_BYTES;
                            pending = Some(PendingStreamDelta {
                                kind,
                                event: wire.event.clone(),
                                event_n: wire.event_n,
                                turn_id: wire.turn_id.clone(),
                                provider_request_n,
                                response_id: response_id.map(str::to_owned),
                                summary,
                                elapsed_ms,
                                text: text.to_owned(),
                                first_at: std::time::Instant::now(),
                            });
                            immediate
                        }
                    };
                    if flush_now {
                        flush_pending_stream_delta(
                            kepik_home,
                            session_id,
                            &mut journal,
                            &mut pending,
                        );
                    }
                    continue;
                }
                flush_pending_stream_delta(kepik_home, session_id, &mut journal, &mut pending);
                if let Some(j) = open_spool_journal(kepik_home, session_id, &mut journal) {
                    let _ = j.emit(
                        kind,
                        json!({
                            "event": wire.event,
                            "event_n": wire.event_n,
                            "turn_id": wire.turn_id,
                            "payload": wire.payload,
                        }),
                    );
                }
            }
        }
    }

    flush_pending_stream_delta(kepik_home, session_id, &mut journal, &mut pending);
}

pub(crate) fn set_unverified_outcome(payload: &mut Map<String, Value>) {
    payload.insert("status".into(), json!("uncertain"));
    payload.insert("error_kind".into(), json!("uncertain"));
    // Neither execution nor non-execution is established. Do not keep a
    // claimed diff or success text where the operator could read it as fact.
    for key in ["executed", "meta", "diff", "output_omitted_chars"] {
        payload.remove(key);
    }
    payload.insert(
        "text".into(),
        json!("Mutation outcome unverified: the recorded receipts do not establish what happened. Inspect the target before retrying."),
    );
}

fn project_spooled_outcome(payload: &mut Value, unverified: &BTreeSet<u64>) {
    let Some(payload) = payload.as_object_mut() else {
        return;
    };
    let receipt_n = payload
        .get("receipt_id")
        .and_then(Value::as_str)
        .and_then(|id| id.strip_prefix("ev:"))
        .and_then(|n| n.parse::<u64>().ok());
    if receipt_n.is_some_and(|n| unverified.contains(&n)) {
        set_unverified_outcome(payload);
    }
}

/// Keep one identity across broadcast, reconnect and history replay.
/// Never trust old untyped provider reasoning, signatures or opaque artifacts.
pub(crate) fn public_reasoning(session_id: &str, event: &JournalEvent) -> Option<WireEvent> {
    if event.get("event")?.as_str()? != "thinking" {
        return None;
    }
    let (text, request, summary, elapsed_ms) = display_reasoning(event.get("payload")?)?;
    let mut frame = WireEvent::live(
        session_id,
        event.get("event_n")?.as_u64()?,
        "thinking",
        thinking_payload(text, request, summary, elapsed_ms),
    );
    frame.journal_n = event.n();
    frame.turn_id = event
        .get("turn_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(frame)
}

// Assistant rows also carry private continuation data. Only the transcript,
// call identities and typed observations belong in a client replay.
pub(crate) fn project_assistant(payload: &mut Map<String, Value>) {
    // Plain transcript rows predate provider metadata and can carry string
    // annotations. Once a row has provider fields, project only known values.
    let plain = !payload.keys().any(|key| {
        let lower = key.to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "request_id" | "usage" | "finish_metadata" | "tool_calls" | "raw" | "data" | "analysis"
        ) || [
            "thinking",
            "thought",
            "reasoning",
            "signature",
            "encrypted",
            "opaque",
            "artifact",
            "redacted",
            "provider",
        ]
        .iter()
        .any(|field| lower.contains(field))
    });
    payload.retain(|key, value| match key.as_str() {
        "text" | "turn_id" | "request_id" => value.is_string(),
        "partial" | "interrupted" | "steer_boundary" | "honesty_qualified" => value.is_boolean(),
        "tool_calls" => {
            let Some(calls) = value.as_array_mut() else {
                return false;
            };
            calls.retain_mut(|call| {
                let Some(fields) = call.as_object_mut() else {
                    return false;
                };
                fields.retain(|k, v| matches!(k.as_str(), "id" | "name") && v.is_string());
                !fields.is_empty()
            });
            true
        }
        "usage" => {
            let Some(usage) = value.as_object_mut() else {
                return false;
            };
            usage.retain(|k, v| {
                matches!(
                    k.as_str(),
                    "prompt_tokens" | "completion_tokens" | "total_tokens"
                ) && v.is_u64()
            });
            true
        }
        "finish_metadata" => {
            *value = public_finish_metadata(value);
            true
        }
        "session" | "session_id" | "payload" | "event_id" | "summary" | "response_id" => false,
        _ => plain && value.is_string(),
    });
}

/// Produce transcript frames without altering the raw journal or history RPC.
/// `unverified` was computed against the entire prefix before applying `since`.
pub(crate) fn journal_replay(
    session_id: &str,
    events: impl IntoIterator<Item = JournalEvent>,
    since: Option<u64>,
    unverified: &BTreeSet<u64>,
    replayed: bool,
) -> Vec<WireEvent> {
    events
        .into_iter()
        .filter_map(|event| {
            let n = event.n()?;
            if since.is_some_and(|since| n <= since) {
                return None;
            }
            let kind = event.kind()?;
            if kind == "stream_thinking" {
                let mut frame = public_reasoning(session_id, &event)?;
                if replayed {
                    frame.payload["replayed"] = Value::Bool(true);
                }
                return Some(frame);
            }
            // Replay uses assistant/action/tool_result. Only the open tail
            // flattens transport copies. Forwarding a wrapper here would
            // expose its inner event name without the inner call identity.
            if kind == "artifact"
                || STREAM_SPOOL
                    .iter()
                    .any(|&(name, spool)| kind == spool || kind == name)
            {
                return None;
            }
            let kind = kind.to_owned();
            let mut payload = event.fields;
            // A flat payload cannot rename an ordinary row to "thinking".
            payload.retain(|key, _| !matches!(key.as_str(), "n" | "ts" | "kind" | "event"));
            if kind == "user" && payload.contains_key("attachments") {
                // Clients fetch bounded previews on demand. A reconnect must
                // not duplicate every original image and provider excerpt.
                payload.remove("media");
                payload.remove("provider_text");
            }
            if kind == "assistant" {
                project_assistant(&mut payload);
            }
            if kind == "subagent_message" && payload.get("source") == Some(&json!("collected")) {
                // The reports are model input. Clients get the same short
                // notice as live and open an agent to read its report.
                payload.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "source" | "direction" | "ids" | "names" | "turn_id"
                    )
                });
            }
            if kind == "tool_result" && unverified.contains(&n) {
                set_unverified_outcome(&mut payload);
            }
            if replayed {
                payload.insert("replayed".into(), Value::Bool(true));
            }
            Some(WireEvent::new(session_id, n, kind, Value::Object(payload)))
        })
        .collect()
}

/// Only retire a draft once its exact request failed and the same turn
/// started another attempt. The journal writer can flush late, so stream
/// position alone cannot identify the attempt. Preserve old untagged text,
/// previous successful tool steps and partial text while waiting for retry.
fn superseded_text_requests(events: &[JournalEvent], turn: &str) -> BTreeSet<u64> {
    let mut retired = BTreeSet::new();
    let mut active = None;
    let mut failed = false;
    for row in events {
        if row.get("turn_id").and_then(Value::as_str) != Some(turn) {
            continue;
        }
        let request = row
            .get("request_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        match row.kind() {
            Some("provider_request") => {
                if let (Some((prior, n)), Some(next)) = (active, request) {
                    if failed && prior != next {
                        retired.insert(n);
                    }
                }
                active = request.zip(row.n());
                failed = false;
            }
            Some("provider_error") if active.is_some_and(|(id, _)| Some(id) == request) => {
                failed = true;
            }
            Some("provider_done" | "assistant") => {
                active = None;
                failed = false;
            }
            _ => {}
        }
    }
    retired
}

pub(crate) fn durable_live_tail(
    session_id: &str,
    events: &[JournalEvent],
    unverified: &BTreeSet<u64>,
) -> Vec<WireEvent> {
    let last_turn_start = events
        .iter()
        .rposition(|event| event.kind() == Some("turn_start"));
    let Some(last_turn_start) = last_turn_start else {
        return Vec::new();
    };
    if events[last_turn_start + 1..]
        .iter()
        .any(|event| event.kind() == Some("turn_end"))
    {
        return Vec::new();
    }
    let turn = events[last_turn_start]
        .get("turn_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let open = &events[last_turn_start + 1..];
    let retired = turn
        .map(|id| superseded_text_requests(open, id))
        .unwrap_or_default();
    open.iter()
        .filter_map(|event| {
            let kind = event.kind()?;
            if kind == "stream_text"
                && event.get("turn_id").and_then(Value::as_str) == turn
                && event
                    .get("provider_request_n")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| retired.contains(&n))
            {
                return None;
            }
            if kind == "stream_thinking" {
                return public_reasoning(session_id, event);
            }
            let event_name = event.get("event")?.as_str()?;
            if stream_spool_kind(event_name)? != kind {
                return None;
            }
            let n = event.n()?;
            let mut payload = event.get("payload")?.clone();
            payload.as_object_mut()?.remove("event");
            if kind == "stream_result" {
                project_spooled_outcome(&mut payload, unverified);
            }
            let event_n = event.get("event_n").and_then(Value::as_u64);
            let mut wire = WireEvent::new(session_id, n, event_name, payload);
            wire.event_n = event_n;
            wire.server_event_id = event_n.map(|event_n| format!("e_{session_id}_{event_n}"));
            wire.turn_id = event
                .get("turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(wire)
        })
        .collect()
}

/// Passive composer facts scoped to one durable model selection. Posture
/// describes daemon policy, not this session's permission to mutate.
#[derive(Serialize)]
pub(crate) struct ComposerMetadata<'a> {
    pub model: &'a str,
    pub model_revision: u64,
    pub effects_posture: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planned_effort: Option<&'static str>,
}

pub(crate) fn with_composer(mut payload: Value, composer: Option<&ComposerMetadata<'_>>) -> Value {
    if let Some(composer) = composer {
        payload["composer"] = json!(composer);
    }
    payload
}

/// A session total replaces any earlier snapshot, including after Play.
/// Preserve partial coverage even when no token count was reported.
pub(crate) fn set_session_usage(payload: &mut Value, usage: ObservedUsageTotals) {
    if usage.attempts > 0 || usage.requests > 0 {
        payload["session_usage"] = json!(usage);
    }
}

pub(crate) fn attach_result(
    snapshot: SessionSnapshot,
    composer: Option<&ComposerMetadata<'_>>,
) -> Value {
    // Keep the wire order, but move the large arrays into the response.
    // json! would serialize their contents into a second owned tree.
    let mut result = json!({
        "attached": true,
        "running": snapshot.session.running,
        "recovery_required": snapshot.recovery_required,
        "recovery": snapshot.recovery,
        "model": snapshot.session.model,
        "view_only": snapshot.session.view_only,
        "owner": snapshot.session.owner,
        "session": snapshot.session,
        "replay": null,
        "live_tail": null,
        "queue": null,
        "pending_gates": null,
        "attached_clients": snapshot.attached_clients,
        "attach_revision": snapshot.attach_revision,
        "context": snapshot.context,
    });
    let events =
        |rows: Vec<WireEvent>| Value::Array(rows.into_iter().map(WireEvent::into_value).collect());
    result["replay"] = events(snapshot.replay);
    result["live_tail"] = events(snapshot.live_tail);
    result["queue"] = Value::Array(snapshot.queue);
    result["pending_gates"] = Value::Array(snapshot.pending_gates);
    with_composer(result, composer)
}

/// Canonical wire event name emitted when a sub-agent territory lease is
/// released or revoked.
pub(crate) const EVENT_SUBAGENT_LEASE_RELEASED: &str = "subagent_lease_released";

/// Canonical wire event name emitted when a sub-agent terminates (completed,
/// cancelled, shutdown, or failed) so clients observe a truthful terminal
/// state and lease cleanup.
pub(crate) const EVENT_SUBAGENT_TERMINAL: &str = "subagent_terminal";

/// Typed wire projection of all Sub-Agents vNext telemetry envelopes.
///
/// Decoding is strictly additive and unknown-field tolerant: unknown JSON
/// fields survive inside each envelope's `extra` map.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SubagentWireEvent {
    Spawn(SubagentSpawnEvent),
    Progress(SubagentProgressEvent),
    Steer(SubagentSteerEvent),
    Report(SubagentReportEnvelope),
    LeaseReleased {
        session_id: String,
        handle: String,
        lease: TerritoryLease,
        reason: String,
    },
    Terminal {
        session_id: String,
        handle: String,
        status: String,
        reason: Option<String>,
        leases_released: usize,
    },
}

impl SubagentWireEvent {
    pub(crate) fn session_id(&self) -> &str {
        match self {
            Self::Spawn(event) => &event.session_id,
            Self::Progress(event) => &event.session_id,
            Self::Steer(event) => &event.session_id,
            Self::Report(event) => &event.session_id,
            Self::LeaseReleased { session_id, .. } | Self::Terminal { session_id, .. } => {
                session_id
            }
        }
    }

    pub(crate) fn handle(&self) -> &str {
        match self {
            Self::Spawn(event) => &event.handle,
            Self::Progress(event) => &event.handle,
            Self::Steer(event) => &event.handle,
            Self::Report(event) => &event.handle,
            Self::LeaseReleased { handle, .. } | Self::Terminal { handle, .. } => handle,
        }
    }

    pub(crate) fn event_name(&self) -> &'static str {
        match self {
            Self::Spawn(_) => EVENT_SUBAGENT_SPAWN,
            Self::Progress(_) => EVENT_SUBAGENT_PROGRESS,
            Self::Steer(_) => EVENT_SUBAGENT_STEER,
            Self::Report(_) => EVENT_SUBAGENT_REPORT,
            Self::LeaseReleased { .. } => EVENT_SUBAGENT_LEASE_RELEASED,
            Self::Terminal { .. } => EVENT_SUBAGENT_TERMINAL,
        }
    }
}

/// Encode a Sub-Agents vNext domain event into an ordered live [`WireEvent`].
///
/// The resulting frame carries the child `handle`, optional `turn_id`, and
/// monotonic per-session sequence `event_n`.
pub(crate) fn subagent_event_to_wire(
    event: &SubagentWireEvent,
    sequence: &Mutex<BTreeMap<String, u64>>,
    turn_id: Option<&str>,
) -> io::Result<WireEvent> {
    let session_id = event.session_id();
    let handle = event.handle();
    let kind = event.event_name();
    let mut payload = match event {
        SubagentWireEvent::Spawn(spawn) => {
            serde_json::to_value(spawn).map_err(|error| io::Error::other(error.to_string()))?
        }
        SubagentWireEvent::Progress(progress) => {
            serde_json::to_value(progress).map_err(|error| io::Error::other(error.to_string()))?
        }
        SubagentWireEvent::Steer(steer) => {
            serde_json::to_value(steer).map_err(|error| io::Error::other(error.to_string()))?
        }
        SubagentWireEvent::Report(report) => {
            serde_json::to_value(report).map_err(|error| io::Error::other(error.to_string()))?
        }
        SubagentWireEvent::LeaseReleased {
            session_id,
            handle,
            lease,
            reason,
        } => json!({
            "session_id": session_id,
            "handle": handle,
            "lease": lease,
            "reason": reason,
        }),
        SubagentWireEvent::Terminal {
            session_id,
            handle,
            status,
            reason,
            leases_released,
        } => json!({
            "session_id": session_id,
            "handle": handle,
            "status": status,
            "reason": reason,
            "leases_released": leases_released,
        }),
    };
    if let Some(turn_id) = turn_id {
        if let Some(object) = payload.as_object_mut() {
            object
                .entry("turn_id")
                .or_insert_with(|| Value::String(turn_id.into()));
        }
    }
    let n = next_event_n(sequence, session_id);
    let mut wire = WireEvent::live(session_id, n, kind, payload);
    wire.handle = Some(handle.to_owned());
    wire.turn_id = turn_id.map(str::to_owned);
    Ok(wire)
}

/// Re-hydrate flat [`WireEvent`] envelope fields (`session_id`, `handle`) that
/// `WireEvent::deserialize` hoists out of flat JSON frames so the typed
/// Sub-Agents vNext payload structs decode losslessly after a full WebSocket
/// `ServerFrame` round-trip.
#[allow(dead_code)]
fn hydrated_subagent_payload(wire: &WireEvent) -> Value {
    let mut payload = wire.payload.clone();
    if let Some(object) = payload.as_object_mut() {
        object
            .entry("session_id")
            .or_insert_with(|| Value::String(wire.session_id.clone()));
        if let Some(handle) = &wire.handle {
            object
                .entry("handle")
                .or_insert_with(|| Value::String(handle.clone()));
        }
    }
    payload
}

/// Decode a Sub-Agents vNext [`WireEvent`] back into its typed envelope.
///
/// Unknown event kinds return `Ok(None)` so unrelated frames pass through
/// untouched. Unknown payload fields are preserved inside each envelope's
/// `extra` map.
#[allow(dead_code)]
pub(crate) fn wire_to_subagent_event(wire: &WireEvent) -> io::Result<Option<SubagentWireEvent>> {
    let hydrated = hydrated_subagent_payload(wire);
    match wire.event.as_str() {
        EVENT_SUBAGENT_SPAWN => {
            let spawn: SubagentSpawnEvent = serde_json::from_value(hydrated).map_err(|error| {
                invalid(format!("invalid {EVENT_SUBAGENT_SPAWN} payload: {error}"))
            })?;
            spawn.validate().map_err(|error| {
                invalid(format!("invalid {EVENT_SUBAGENT_SPAWN} budget: {error}"))
            })?;
            Ok(Some(SubagentWireEvent::Spawn(spawn)))
        }
        EVENT_SUBAGENT_PROGRESS => {
            let progress: SubagentProgressEvent =
                serde_json::from_value(hydrated).map_err(|error| {
                    invalid(format!(
                        "invalid {EVENT_SUBAGENT_PROGRESS} payload: {error}"
                    ))
                })?;
            Ok(Some(SubagentWireEvent::Progress(progress)))
        }
        EVENT_SUBAGENT_STEER => {
            let steer: SubagentSteerEvent = serde_json::from_value(hydrated).map_err(|error| {
                invalid(format!("invalid {EVENT_SUBAGENT_STEER} payload: {error}"))
            })?;
            Ok(Some(SubagentWireEvent::Steer(steer)))
        }
        EVENT_SUBAGENT_REPORT => {
            let report: SubagentReportEnvelope =
                serde_json::from_value(hydrated).map_err(|error| {
                    invalid(format!("invalid {EVENT_SUBAGENT_REPORT} payload: {error}"))
                })?;
            Ok(Some(SubagentWireEvent::Report(report)))
        }
        EVENT_SUBAGENT_LEASE_RELEASED => {
            let session_id = wire
                .payload
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or(&wire.session_id)
                .to_owned();
            let handle = wire
                .payload
                .get("handle")
                .and_then(Value::as_str)
                .or(wire.handle.as_deref())
                .ok_or_else(|| invalid(format!("{EVENT_SUBAGENT_LEASE_RELEASED} requires handle")))?
                .to_owned();
            let lease: TerritoryLease =
                serde_json::from_value(wire.payload.get("lease").cloned().ok_or_else(|| {
                    invalid(format!("{EVENT_SUBAGENT_LEASE_RELEASED} requires lease"))
                })?)
                .map_err(|error| {
                    invalid(format!(
                        "invalid {EVENT_SUBAGENT_LEASE_RELEASED} lease: {error}"
                    ))
                })?;
            let reason = wire
                .payload
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("released")
                .to_owned();
            Ok(Some(SubagentWireEvent::LeaseReleased {
                session_id,
                handle,
                lease,
                reason,
            }))
        }
        EVENT_SUBAGENT_TERMINAL => {
            let session_id = wire
                .payload
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or(&wire.session_id)
                .to_owned();
            let handle = wire
                .payload
                .get("handle")
                .and_then(Value::as_str)
                .or(wire.handle.as_deref())
                .ok_or_else(|| invalid(format!("{EVENT_SUBAGENT_TERMINAL} requires handle")))?
                .to_owned();
            let status = wire
                .payload
                .get("status")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid(format!("{EVENT_SUBAGENT_TERMINAL} requires status")))?
                .to_owned();
            let reason = wire
                .payload
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let leases_released = wire
                .payload
                .get("leases_released")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            Ok(Some(SubagentWireEvent::Terminal {
                session_id,
                handle,
                status,
                reason,
                leases_released,
            }))
        }
        _ => Ok(None),
    }
}

/// Parse an incoming `subagent_steer` wire/RPC payload into a validated
/// [`SubagentSteerEvent`], tolerating unknown fields in `extra`.
#[allow(dead_code)]
pub(crate) fn parse_subagent_steer_payload(payload: &Value) -> io::Result<SubagentSteerEvent> {
    let steer: SubagentSteerEvent = serde_json::from_value(payload.clone())
        .map_err(|error| invalid(format!("invalid {EVENT_SUBAGENT_STEER} payload: {error}")))?;
    if steer.handle.trim().is_empty() {
        return Err(invalid("subagent_steer requires a non-empty handle"));
    }
    if steer.steering_id.trim().is_empty() {
        return Err(invalid("subagent_steer requires a non-empty steering_id"));
    }
    Ok(steer)
}

// ===========================================================================
// DeepThink vNext wire telemetry projection (Lane 3)
//
// Additive, unknown-field-tolerant envelopes for the DeepThink vNext
// telemetry event kinds consumed by `kepik-tui` Lane 4 (`dt_route`, `dt_phase`,
// `dt_candidate`, `dt_probe`, `dt_critique`, `dt_score`, `dt_scratch`,
// `dt_nullspace`, `dt_budget`) plus the CRAF audit result (`dt_falsifier`,
// w30-dt-craf-loop) and the banked-lemma ledger fact (`dt_lemma`), which are
// explicitly typed here instead of riding the generic pass-through.
// ===========================================================================

pub(crate) const EVENT_DT_ROUTE: &str = "dt_route";
pub(crate) const EVENT_DT_PHASE: &str = "dt_phase";
pub(crate) const EVENT_DT_CANDIDATE: &str = "dt_candidate";
pub(crate) const EVENT_DT_PROBE: &str = "dt_probe";
pub(crate) const EVENT_DT_CRITIQUE: &str = "dt_critique";
pub(crate) const EVENT_DT_SCORE: &str = "dt_score";
pub(crate) const EVENT_DT_SCRATCH: &str = "dt_scratch";
pub(crate) const EVENT_DT_NULLSPACE: &str = "dt_nullspace";
pub(crate) const EVENT_DT_BUDGET: &str = "dt_budget";
pub(crate) const EVENT_DT_FALSIFIER: &str = "dt_falsifier";
pub(crate) const EVENT_DT_LEMMA: &str = "dt_lemma";

/// All DeepThink vNext wire event kinds typed by this projection.
///
/// `dt_falsifier` carries the CRAF/MPIPP audit verdict for a claim and is
/// client-facing epistemic telemetry. `dt_lemma` is the banked/recalled
/// knowledge-claim ledger fact; the shipped TUI reducer already parses it as
/// an auxiliary frame, so it is forwarded (typed) rather than ignored. Any
/// other `dt_*` kind the engine may add keeps riding the generic
/// `event_to_wire` pass-through, which never advances a transcript cursor.
#[allow(dead_code)]
pub(crate) const DEEPTHINK_WIRE_KINDS: [&str; 11] = [
    EVENT_DT_ROUTE,
    EVENT_DT_PHASE,
    EVENT_DT_CANDIDATE,
    EVENT_DT_PROBE,
    EVENT_DT_CRITIQUE,
    EVENT_DT_SCORE,
    EVENT_DT_SCRATCH,
    EVENT_DT_NULLSPACE,
    EVENT_DT_BUDGET,
    EVENT_DT_FALSIFIER,
    EVENT_DT_LEMMA,
];

/// DeepThink vNext 5-phase deterministic pipeline phase.
///
/// Exploration phases (`Frame`, `Research`, `Imagine`, `Falsify`) strictly
/// enforce `EffectsScope::None` (read-only + `SessionScratch` only). Only
/// `Synthesize` is post-exploration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DeepThinkPhase {
    Frame,
    Research,
    Imagine,
    Falsify,
    Synthesize,
}

#[allow(dead_code)]
impl DeepThinkPhase {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Research => "research",
            Self::Imagine => "imagine",
            Self::Falsify => "falsify",
            Self::Synthesize => "synthesize",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "frame" | "open" | "triage" | "route" => Some(Self::Frame),
            "research" | "verify" | "gather" | "explore" => Some(Self::Research),
            "imagine" | "diverge" | "deep_divergence" | "hypothesize" | "diversify" => {
                Some(Self::Imagine)
            }
            "falsify" | "adjudicate" | "probe" | "critique" | "craf" => Some(Self::Falsify),
            "synthesize" | "revise" | "score" | "close" => Some(Self::Synthesize),
            _ => None,
        }
    }

    /// True for all four DeepThink thinking / exploration phases where
    /// workspace mutations (`write`/`edit`/`exec`) are strictly forbidden
    /// (`EffectsScope::None`).
    pub(crate) const fn is_thinking_phase(self) -> bool {
        matches!(
            self,
            Self::Frame | Self::Research | Self::Imagine | Self::Falsify
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtRoutePayload {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stakes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes_allowed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_allowed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub criteria: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct DtPhasePayload {
    pub run: String,
    pub phase: DeepThinkPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes_allowed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_allowed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects_scope: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtCandidatePayload {
    pub run: String,
    pub cid: String,
    pub claim: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub falsifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtProbePayload {
    pub run: String,
    pub probe_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    pub verdict: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub independent_sources: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_sources: Option<u32>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtCritiquePayload {
    pub run: String,
    pub critique_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kills_branch: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtScorePayload {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converged: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub survivors: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killed_by_probe: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtScratchPayload {
    pub run: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtNullspacePayload {
    pub run: String,
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub reason: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtBudgetPayload {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes_allowed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_elapsed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_allowed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_cap: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub independent_sources: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_sources: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_note: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `dt_falsifier` — Cold-Room Amnesiac Falsifier (CRAF) audit result over a
/// claim/node (w30-dt-craf-loop). Mirrors the durable row the engine persists
/// before emitting [`kepik_core::EngineEvent::DeepThink`]: the verdict class,
/// whether the cited verbatim quote matched its evidence digest, and the
/// digests the audit was bound to. `origin` (`craf`/`mpipp`) and any future
/// field round-trip inside `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtFalsifierPayload {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub falsifier_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_matched: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_digests: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `dt_lemma` — a banked/recalled/propose/reverify knowledge-claim ledger fact
/// (`deepthink.py` `_absorb`). Forwarded, not ignored: the shipped TUI reducer
/// already parses `dt_lemma` as an auxiliary frame, and the durable row stays
/// the single source of truth either way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct DtLemmaPayload {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Absent on the controller's `reverify` lemma row, which only names the
    /// node it promotes.
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Typed wire projection of all DeepThink vNext telemetry envelopes.
///
/// Encoding and decoding are strictly additive and unknown-field tolerant:
/// unrecognized fields round-trip inside each payload's `extra` map.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub(crate) enum DeepThinkWireEvent {
    Route(DtRoutePayload),
    Phase(DtPhasePayload),
    Candidate(DtCandidatePayload),
    Probe(DtProbePayload),
    Critique(DtCritiquePayload),
    Score(DtScorePayload),
    Scratch(DtScratchPayload),
    Nullspace(DtNullspacePayload),
    Budget(DtBudgetPayload),
    Falsifier(DtFalsifierPayload),
    Lemma(DtLemmaPayload),
}

#[allow(dead_code)]
impl DeepThinkWireEvent {
    pub(crate) const fn event_name(&self) -> &'static str {
        match self {
            Self::Route(_) => EVENT_DT_ROUTE,
            Self::Phase(_) => EVENT_DT_PHASE,
            Self::Candidate(_) => EVENT_DT_CANDIDATE,
            Self::Probe(_) => EVENT_DT_PROBE,
            Self::Critique(_) => EVENT_DT_CRITIQUE,
            Self::Score(_) => EVENT_DT_SCORE,
            Self::Scratch(_) => EVENT_DT_SCRATCH,
            Self::Nullspace(_) => EVENT_DT_NULLSPACE,
            Self::Budget(_) => EVENT_DT_BUDGET,
            Self::Falsifier(_) => EVENT_DT_FALSIFIER,
            Self::Lemma(_) => EVENT_DT_LEMMA,
        }
    }

    pub(crate) fn run_id(&self) -> &str {
        match self {
            Self::Route(p) => &p.run,
            Self::Phase(p) => &p.run,
            Self::Candidate(p) => &p.run,
            Self::Probe(p) => &p.run,
            Self::Critique(p) => &p.run,
            Self::Score(p) => &p.run,
            Self::Scratch(p) => &p.run,
            Self::Nullspace(p) => &p.run,
            Self::Budget(p) => &p.run,
            Self::Falsifier(p) => &p.run,
            Self::Lemma(p) => &p.run,
        }
    }
}

/// Encode a DeepThink vNext telemetry event into an ordered live [`WireEvent`].
///
/// Validates minimal required identifiers (non-empty `run`, non-empty `path` on
/// `dt_scratch`, non-empty `reason` on `dt_nullspace`) so malformed frames
/// never reach the TUI projection reducer.
#[allow(dead_code)]
pub(crate) fn deepthink_event_to_wire(
    session_id: &str,
    event: &DeepThinkWireEvent,
    sequence: &Mutex<BTreeMap<String, u64>>,
    turn_id: Option<&str>,
) -> io::Result<WireEvent> {
    if event.run_id().trim().is_empty() {
        return Err(invalid(format!(
            "{} requires a non-empty run id",
            event.event_name()
        )));
    }
    match event {
        DeepThinkWireEvent::Scratch(p) if p.path.trim().is_empty() => {
            return Err(invalid("dt_scratch requires a non-empty path"));
        }
        DeepThinkWireEvent::Nullspace(p) if p.reason.trim().is_empty() => {
            return Err(invalid("dt_nullspace requires a non-empty reason"));
        }
        DeepThinkWireEvent::Candidate(p) if p.cid.trim().is_empty() => {
            return Err(invalid("dt_candidate requires a non-empty cid"));
        }
        DeepThinkWireEvent::Probe(p) if p.probe_id.trim().is_empty() => {
            return Err(invalid("dt_probe requires a non-empty probe_id"));
        }
        DeepThinkWireEvent::Critique(p) if p.critique_id.trim().is_empty() => {
            return Err(invalid("dt_critique requires a non-empty critique_id"));
        }
        DeepThinkWireEvent::Falsifier(p)
            if p.falsifier_id
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty() =>
        {
            return Err(invalid("dt_falsifier requires a non-empty falsifier_id"));
        }
        _ => {}
    }

    let kind = event.event_name();
    let mut payload = match event {
        DeepThinkWireEvent::Route(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Phase(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Candidate(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Probe(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Critique(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Score(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Scratch(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Nullspace(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Budget(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Falsifier(p) => serde_json::to_value(p),
        DeepThinkWireEvent::Lemma(p) => serde_json::to_value(p),
    }
    .map_err(|error| io::Error::other(error.to_string()))?;

    if let Some(turn_id) = turn_id {
        if let Some(object) = payload.as_object_mut() {
            object
                .entry("turn_id")
                .or_insert_with(|| Value::String(turn_id.into()));
        }
    }

    let n = next_event_n(sequence, session_id);
    let mut wire = WireEvent::live(session_id, n, kind, payload);
    wire.turn_id = turn_id.map(str::to_owned);
    Ok(wire)
}

/// Decode a DeepThink vNext [`WireEvent`] back into its typed envelope.
///
/// Unrelated event kinds return `Ok(None)` so non-DeepThink frames pass
/// through untouched. Unknown payload fields are preserved inside each
/// envelope's `extra` map.
#[allow(dead_code)]
pub(crate) fn wire_to_deepthink_event(wire: &WireEvent) -> io::Result<Option<DeepThinkWireEvent>> {
    let payload = wire.payload.clone();
    match wire.event.as_str() {
        EVENT_DT_ROUTE => {
            let parsed: DtRoutePayload = serde_json::from_value(payload)
                .map_err(|error| invalid(format!("invalid {EVENT_DT_ROUTE} payload: {error}")))?;
            Ok(Some(DeepThinkWireEvent::Route(parsed)))
        }
        EVENT_DT_PHASE => {
            let parsed: DtPhasePayload = serde_json::from_value(payload)
                .map_err(|error| invalid(format!("invalid {EVENT_DT_PHASE} payload: {error}")))?;
            Ok(Some(DeepThinkWireEvent::Phase(parsed)))
        }
        EVENT_DT_CANDIDATE => {
            let parsed: DtCandidatePayload = serde_json::from_value(payload).map_err(|error| {
                invalid(format!("invalid {EVENT_DT_CANDIDATE} payload: {error}"))
            })?;
            Ok(Some(DeepThinkWireEvent::Candidate(parsed)))
        }
        EVENT_DT_PROBE => {
            let parsed: DtProbePayload = serde_json::from_value(payload)
                .map_err(|error| invalid(format!("invalid {EVENT_DT_PROBE} payload: {error}")))?;
            Ok(Some(DeepThinkWireEvent::Probe(parsed)))
        }
        EVENT_DT_CRITIQUE => {
            let parsed: DtCritiquePayload = serde_json::from_value(payload).map_err(|error| {
                invalid(format!("invalid {EVENT_DT_CRITIQUE} payload: {error}"))
            })?;
            Ok(Some(DeepThinkWireEvent::Critique(parsed)))
        }
        EVENT_DT_SCORE => {
            let parsed: DtScorePayload = serde_json::from_value(payload)
                .map_err(|error| invalid(format!("invalid {EVENT_DT_SCORE} payload: {error}")))?;
            Ok(Some(DeepThinkWireEvent::Score(parsed)))
        }
        EVENT_DT_SCRATCH => {
            let parsed: DtScratchPayload = serde_json::from_value(payload)
                .map_err(|error| invalid(format!("invalid {EVENT_DT_SCRATCH} payload: {error}")))?;
            if parsed.path.trim().is_empty() {
                return Err(invalid("dt_scratch requires a non-empty path"));
            }
            Ok(Some(DeepThinkWireEvent::Scratch(parsed)))
        }
        EVENT_DT_NULLSPACE => {
            let parsed: DtNullspacePayload = serde_json::from_value(payload).map_err(|error| {
                invalid(format!("invalid {EVENT_DT_NULLSPACE} payload: {error}"))
            })?;
            if parsed.reason.trim().is_empty() {
                return Err(invalid("dt_nullspace requires a non-empty reason"));
            }
            Ok(Some(DeepThinkWireEvent::Nullspace(parsed)))
        }
        EVENT_DT_BUDGET => {
            let parsed: DtBudgetPayload = serde_json::from_value(payload)
                .map_err(|error| invalid(format!("invalid {EVENT_DT_BUDGET} payload: {error}")))?;
            Ok(Some(DeepThinkWireEvent::Budget(parsed)))
        }
        EVENT_DT_FALSIFIER => {
            let parsed: DtFalsifierPayload = serde_json::from_value(payload).map_err(|error| {
                invalid(format!("invalid {EVENT_DT_FALSIFIER} payload: {error}"))
            })?;
            if parsed
                .falsifier_id
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Err(invalid("dt_falsifier requires a non-empty falsifier_id"));
            }
            Ok(Some(DeepThinkWireEvent::Falsifier(parsed)))
        }
        EVENT_DT_LEMMA => {
            let parsed: DtLemmaPayload = serde_json::from_value(payload)
                .map_err(|error| invalid(format!("invalid {EVENT_DT_LEMMA} payload: {error}")))?;
            Ok(Some(DeepThinkWireEvent::Lemma(parsed)))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
#[path = "wire/reasoning_tests.rs"]
mod reasoning_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attach_moves_replay_bodies_without_changing_flat_wire_order() {
        let mut snapshot: SessionSnapshot = serde_json::from_value(json!({
            "session": {"session_id":"fixture", "cwd":"/sample", "title":"Test", "model":"offline",
                        "view_only":false, "running":false, "last_event_n":2},
            "replay":[], "queue":[1], "pending_gates":[2], "attach_revision":2,
        }))
        .unwrap();
        let event = JournalEvent {
            fields: json!({
                "n":1, "ts":4, "kind":"assistant", "turn_id":"turn",
                "text":"a".repeat(8192), "journal_n":99, "meta":{"mixed":[1,true]}
            })
            .as_object()
            .unwrap()
            .clone(),
        };
        let address = event.fields["text"].as_str().unwrap().as_ptr();
        let mut row = journal_replay("fixture", [event], None, &BTreeSet::new(), false)
            .pop()
            .unwrap();
        assert_eq!(row.payload["text"].as_str().unwrap().as_ptr(), address);
        assert!(row.payload.get("ts").is_none());
        assert!(row.payload.get("kind").is_none());
        assert!(row.payload.get("n").is_none());
        row.extra.insert("extra".into(), json!("field"));
        snapshot.replay.push(row);
        snapshot
            .live_tail
            .push(WireEvent::live("fixture", 2, "text", json!("tail")));
        let replay = serde_json::to_string(&snapshot.replay).unwrap();
        let tail = serde_json::to_string(&snapshot.live_tail).unwrap();
        let result = attach_result(snapshot, None);
        assert_eq!(
            result["replay"][0]["text"].as_str().unwrap().as_ptr(),
            address
        );
        assert_eq!(result["replay"].to_string(), replay);
        assert_eq!(result["live_tail"].to_string(), tail);
        assert_eq!(result["replay"][0]["journal_n"], 1);
        assert_eq!(result["queue"], json!([1]));
        assert_eq!(result["pending_gates"], json!([2]));
    }

    /// H1 (engine observation layer): `event_to_wire` grows the `TurnPhase`
    /// match exhaustively, and every variant either maps or drops explicitly.
    /// The wire vocabulary stays frozen at the three legacy names the shipped
    /// client understands (`starting`/`streaming`/`finalizing`); the richer H1
    /// observation vocabulary (`journal_n`, `receipt_count`, the new phases)
    /// is an engine-level contract and is not projected to the wire yet, so
    /// the frozen client never sees a phase string it rejects. `Complete` and
    /// `Failed` stay dropped exactly as before.
    #[test]
    fn wire_maps_every_phase_variant_or_drops_it_explicitly() {
        let sequence = Mutex::new(BTreeMap::new());
        let observation = |phase: TurnPhase| {
            EngineEvent::Phase(PhaseObservation {
                phase,
                journal_n: 7,
                receipt_count: 1,
            })
        };
        for (phase, expected) in [
            (TurnPhase::Starting, "starting"),
            (TurnPhase::Streaming, "streaming"),
            (TurnPhase::Finalizing, "finalizing"),
        ] {
            let wire = event_to_wire("s", observation(phase), &sequence, None)
                .expect("legacy phases select a frame");
            assert_eq!(wire.event, "phase");
            assert_eq!(wire.payload["phase"], expected);
        }
        for phase in [
            TurnPhase::Idle,
            TurnPhase::Boundary,
            TurnPhase::Preparing,
            TurnPhase::ToolBatch,
            TurnPhase::Execute,
            TurnPhase::ReviewDeepThink,
            TurnPhase::Closing,
            TurnPhase::Complete,
            TurnPhase::Failed,
        ] {
            assert!(
                event_to_wire("s", observation(phase), &sequence, None).is_none(),
                "{phase:?} selects no wire frame"
            );
        }
    }

    #[test]
    fn open_tail_retracts_only_the_confirmed_superseded_request() {
        let row = |fields: Value| JournalEvent {
            fields: fields.as_object().unwrap().clone(),
        };
        let mut rows = vec![
            row(json!({"n":0,"kind":"turn_start","turn_id":"t"})),
            row(json!({"n":1,"kind":"provider_request","turn_id":"t","request_id":"intro"})),
            row(
                json!({"n":2,"kind":"stream_text","turn_id":"t","provider_request_n":1,"event":"text","payload":{"text":"Intro."}}),
            ),
            row(json!({"n":3,"kind":"provider_done","turn_id":"t","request_id":"intro"})),
            row(json!({"n":4,"kind":"provider_request","turn_id":"t","request_id":"a"})),
            row(
                json!({"n":5,"kind":"stream_text","turn_id":"t","provider_request_n":4,"event":"text","payload":{"text":"Interrupted."}}),
            ),
            row(json!({"n":6,"kind":"provider_error","turn_id":"t","request_id":"a"})),
            row(json!({"n":7,"kind":"retry","turn_id":"t"})),
        ];
        let tail = |events: &[JournalEvent]| {
            durable_live_tail("s", events, &BTreeSet::new())
                .into_iter()
                .map(|wire| wire.payload["text"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(tail(&rows), ["Intro.", "Interrupted."]);
        rows.extend([
            row(json!({"n":8,"kind":"provider_request","turn_id":"t","request_id":"b"})),
            row(json!({"n":9,"kind":"stream_text","turn_id":"t","provider_request_n":4,"event":"text","payload":{"text":"Late."}})),
            row(json!({"n":10,"kind":"stream_text","turn_id":"t","event":"text","payload":{"text":"Legacy."}})),
            row(json!({"n":11,"kind":"stream_text","turn_id":"t","provider_request_n":8,"event":"text","payload":{"text":"New."}})),
        ]);
        assert_eq!(tail(&rows), ["Intro.", "Legacy.", "New."]);
        for (i, key, value) in [
            (6, "request_id", "unknown"),
            (6, "kind", "provider_done"),
            (8, "turn_id", "other"),
            (8, "request_id", "a"),
        ] {
            let mut unrelated = rows.clone();
            unrelated[i].fields.insert(key.into(), json!(value));
            assert_eq!(
                tail(&unrelated),
                ["Intro.", "Interrupted.", "Late.", "Legacy.", "New."]
            );
        }
    }

    #[test]
    fn tool_spools_only_reach_the_open_turn_tail() {
        let row = |fields: Value| JournalEvent {
            fields: fields.as_object().unwrap().clone(),
        };
        let mut rows = vec![
            row(json!({"n":0,"kind":"turn_start","turn_id":"t"})),
            row(
                json!({"n":1,"kind":"stream_tool","event":"tool","event_n":10,
                "payload":{"call_id":"c","tool":"read"}}),
            ),
            row(json!({"n":2,"kind":"action","call_id":"c","tool":"read"})),
            row(
                json!({"n":3,"kind":"tool_result","call_id":"c","tool":"read",
                "executed":true,"status":"failed","text":"file missing"}),
            ),
            row(
                json!({"n":4,"kind":"stream_result","event":"result","event_n":11,
                "payload":{"call_id":"c","tool":"read","status":"failed","text":"file missing"}}),
            ),
        ];
        let checked = BTreeSet::new();
        let tail = json!(durable_live_tail("s", &rows, &checked));
        assert_eq!(tail.as_array().unwrap().len(), 2);
        assert_eq!(tail[0]["event"], "tool");
        assert_eq!(tail[1]["event"], "result");
        assert_eq!(tail[1]["call_id"], "c");
        assert_eq!(tail[1]["event_id"], "e_s_11");
        let mut mismatched = rows.clone();
        mismatched[1].fields.insert("event".into(), json!("result"));
        let tail = durable_live_tail("s", &mismatched, &checked);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].journal_n, Some(4));
        for closed in [false, true] {
            if closed {
                rows.push(row(json!({"n":5,"kind":"turn_end","reason":"done"})));
                assert!(durable_live_tail("s", &rows, &checked).is_empty());
            }
            for replayed in [false, true] {
                // Assert on serialized frames. Nested spool fields can
                // otherwise overwrite the event name during serialization.
                let frames = json!(journal_replay("s", rows.clone(), None, &checked, replayed));
                let frames = frames.as_array().unwrap();
                assert_eq!(frames.len(), if closed { 4 } else { 3 });
                assert_eq!(frames[1]["event"], "action");
                assert_eq!(frames[1]["call_id"], "c");
                assert_eq!(frames[2]["event"], "tool_result");
                assert_eq!(frames[2]["status"], "failed");
                assert_eq!(frames[2]["text"], "file missing");
                let suffix = journal_replay("s", rows.clone(), Some(2), &checked, replayed);
                assert_eq!(json!(suffix), json!(&frames[2..]));
            }
        }
    }

    #[test]
    fn thinking_replay_is_public_and_shares_identity_with_live_tail() {
        let row = |value: Value| JournalEvent {
            fields: value.as_object().unwrap().clone(),
        };
        let rows = [
            row(json!({"n":0,"kind":"turn_start","turn_id":"t"})),
            row(
                json!({"n":1,"kind":"stream_thinking","event":"thinking","event_n":10,"turn_id":"t",
                "payload":{"text":"public","response_id":"r","summary":true,"signature":"hidden"}}),
            ),
            row(
                json!({"n":2,"kind":"stream_thinking","event":"thinking","event_n":11,"turn_id":"t",
                "payload":{"text":"hidden","response_id":"r","summary":false}}),
            ),
            row(
                json!({"n":3,"kind":"assistant","text":"answer","thinking":"hidden","thinking_signature":"hidden"}),
            ),
        ];
        let replay = journal_replay("s", rows.clone(), None, &Default::default(), false);
        let live = durable_live_tail("s", &rows, &Default::default());
        assert_eq!(live.len(), 1);
        assert_eq!(live[0], replay[1]);
        assert_eq!(live[0].server_event_id.as_deref(), Some("e_s_10"));
        assert_eq!(
            live[0].payload,
            json!({"summary":true,"response_id":"r","text":"public"})
        );
        assert!(!serde_json::to_string(&replay).unwrap().contains("hidden"));
        let private = EngineEvent::Provider(ProviderEvent::Artifact(
            json!({"encrypted_content":"hidden"}),
        ));
        assert!(event_to_wire("s", private, &Mutex::new(BTreeMap::new()), None).is_none());
    }

    #[test]
    fn thinking_wire_projects_only_request_bound_reasoning() {
        let sequence = Mutex::new(BTreeMap::new());
        let raw = EngineEvent::Provider(ProviderEvent::Thinking {
            text: "Unmarked provider reasoning".into(),
            signature: Some("opaque".into()),
            summary: false,
        });
        assert!(event_to_wire("s", raw, &sequence, Some("t1")).is_none());
        let summary = EngineEvent::ReasoningDelta {
            request_id: "r2".into(),
            text: "Provider summary".into(),
            summary: true,
            elapsed_ms: 1200,
        };
        let wire = event_to_wire("s", summary, &sequence, Some("t1")).unwrap();
        assert_eq!(wire.event, "thinking");
        assert_eq!(
            wire.payload,
            json!({"text":"Provider summary","summary":true,"response_id":"r2","turn_id":"t1","elapsed_ms":1200})
        );
        assert_eq!(stream_spool_kind(&wire.event), Some("stream_thinking"));
    }

    /// P4 (note-ownership) wire half of the A-A pin
    /// `fenced_note_emits_and_maps_to_wire` (kepik-core tests_notes): the
    /// engine-emitted announcement maps to wire kind `"note"` with the bare
    /// `{"text": text}` payload (plus the usual turn_id injection), and note
    /// frames never enter the stream spool (`stream_spool_kind` stays
    /// thinking/text/tool/result). TUI rendering of note frames is an M10
    /// deferral — unknown kinds are dropped until then.
    #[test]
    fn current_context_projection_uses_matching_request_turn_model_and_order() {
        use kepik_core::journal::JournalEvent;
        use serde_json::Map;

        fn row(kind: &str, n: u64, fields: Value) -> JournalEvent {
            let mut object = match fields {
                Value::Object(fields) => fields,
                _ => Map::new(),
            };
            object.insert("kind".into(), Value::String(kind.into()));
            object.insert("n".into(), Value::from(n));
            JournalEvent { fields: object }
        }

        let events = vec![
            row("turn_start", 1, json!({"turn_id":"t1","model":"m"})),
            row(
                "provider_request",
                3,
                json!({
                    "request_id":"r1","turn_id":"t1","model":"m"
                }),
            ),
            row(
                "provider_done",
                6,
                json!({
                    "request_id":"r1","turn_id":"wrong","model":"m","context_n":3,
                    "context_window":200,"context_usage":{"input_tokens":100}
                }),
            ),
        ];
        let projection = current_context_projection(&events).unwrap();
        assert_eq!(projection["request_id"], "r1");
        assert!(projection.get("context_usage").is_none());

        let valid = vec![
            row("turn_start", 1, json!({"turn_id":"t1","model":"m"})),
            row(
                "provider_request",
                3,
                json!({
                    "request_id":"r1","turn_id":"t1","model":"m"
                }),
            ),
            row(
                "provider_done",
                6,
                json!({
                    "request_id":"r1","turn_id":"t1","model":"m","context_n":3,
                    "context_window":200,"context_usage":{"input_tokens":100}
                }),
            ),
        ];
        let projection = current_context_projection(&valid).unwrap();
        assert_eq!(projection["context_usage"]["input_tokens"], 100);
    }

    #[test]
    fn turn_budget_axis_matches_replay_and_is_absent_for_normal_completion() {
        let sequence = Mutex::new(BTreeMap::new());
        for axis in ["steps", "requests", "wall_time", "tokens", "progress"] {
            let live = event_to_wire(
                "s",
                EngineEvent::TurnEnded {
                    reason: "budget".into(),
                    axis: Some(axis),
                },
                &sequence,
                Some("turn"),
            )
            .unwrap();
            let row = JournalEvent {
                fields:
                    json!({"n":5,"kind":"turn_end","turn_id":"turn","reason":"budget","axis":axis})
                        .as_object()
                        .unwrap()
                        .clone(),
            };
            let replay = journal_replay("s", [row], None, &BTreeSet::new(), true);
            assert_eq!(live.event, "turn_end");
            assert_eq!(live.payload["status"], "budget");
            assert_eq!(live.payload["axis"], axis);
            assert_eq!(live.payload["axis"], replay[0].payload["axis"]);
        }
        let done = event_to_wire(
            "s",
            EngineEvent::TurnEnded {
                reason: "done".into(),
                axis: None,
            },
            &sequence,
            Some("turn"),
        )
        .unwrap();
        assert!(done.payload.get("axis").is_none());
    }

    #[test]
    fn terminal_error_has_one_identity_across_live_and_replay() {
        use kepik_core::engine_error::{ErrorClassification, ErrorStage};

        let sequence = Mutex::new(BTreeMap::new());
        let live = event_to_wire(
            "s",
            EngineEvent::Error {
                message: "projection failed".into(),
                provider_code: None,
                http_status: None,
                stage: ErrorStage::ContextSpine,
                classification: ErrorClassification::Engine,
                journal_n: Some(57),
            },
            &sequence,
            Some("turn"),
        )
        .unwrap();
        let row = JournalEvent {
            fields: json!({"n":57,"kind":"error","text":"projection failed",
                "turn_id":"turn","stage":"context_spine","classification":"engine"})
            .as_object()
            .unwrap()
            .clone(),
        };
        let replay = journal_replay("s", [row], None, &BTreeSet::new(), true);
        assert_eq!(live.server_event_id, replay[0].server_event_id);
        assert!(
            live.journal_n.is_none(),
            "a live error cannot advance the replay cursor"
        );
        assert_eq!(replay[0].journal_n, Some(57));
        assert_eq!(live.payload["message"], replay[0].payload["text"]);
        for key in ["stage", "classification"] {
            assert_eq!(live.payload[key], replay[0].payload[key]);
        }
    }

    #[test]
    fn a_reattached_wait_shows_the_attempt_of_its_own_request() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        for (attempt, shown) in [(None, 3), (Some(1), 1)] {
            let mut retry = json!({"n":2,"kind":"retry","ts":ts,"turn_id":"t",
                "class":"transport","retry":3,"delay_ms":60_000});
            if let Some(attempt) = attempt {
                retry["attempt"] = json!(attempt);
            }
            let rows = [
                json!({"n":1,"kind":"turn_start","ts":ts,"turn_id":"t"}),
                retry,
            ]
            .map(|row| JournalEvent {
                fields: row.as_object().unwrap().clone(),
            });
            assert_eq!(active_retry(&rows).unwrap()["attempt"], shown);
        }
    }

    #[test]
    fn provider_retry_is_live_and_scoped_to_the_turn() {
        let sequence = Mutex::new(BTreeMap::new());
        let wire = event_to_wire(
            "s",
            EngineEvent::ProviderRetry {
                retry_n: 22,
                class: "timeout",
                status: Some(524),
                attempt: 9,
                delay_ms: 16000,
            },
            &sequence,
            Some("turn-7"),
        )
        .unwrap();
        assert_eq!(wire.event, "provider_retry");
        assert_eq!(
            wire.payload,
            json!({"status":524,"class":"timeout","attempt":9,"delay_ms":16000,"turn_id":"turn-7"})
        );
        assert!(wire.journal_n.is_none());
        assert_eq!(wire.extra["retry_n"], 22);
        assert_eq!(stream_spool_kind("provider_retry"), None);
        let offline = event_to_wire(
            "s",
            EngineEvent::ProviderRetry {
                retry_n: 23,
                class: "transport",
                status: None,
                attempt: 1,
                delay_ms: 1000,
            },
            &sequence,
            Some("turn-8"),
        )
        .unwrap();
        assert_eq!(
            offline.payload,
            json!({"class":"transport","attempt":1,"delay_ms":1000,"turn_id":"turn-8"})
        );
    }

    #[test]
    fn wire_note_kind_maps_text_payload() {
        let sequence = Mutex::new(BTreeMap::new());
        let wire = event_to_wire(
            "s",
            EngineEvent::Note {
                text: "probing m capabilities…".into(),
            },
            &sequence,
            Some("turn-7"),
        )
        .expect("note frames select a wire event");
        assert_eq!(wire.event, "note");
        assert_eq!(wire.payload["text"], "probing m capabilities…");
        assert_eq!(wire.payload["turn_id"], "turn-7");
        assert_eq!(
            wire.payload.as_object().map(serde_json::Map::len),
            Some(2),
            "the note payload is exactly text + turn_id"
        );
        assert_eq!(stream_spool_kind("note"), None, "notes never spool");
    }

    #[test]
    fn subagent_vnext_wire_events_round_trip_and_preserve_unknown_fields() {
        use kepik_types::{
            EvidenceKind, EvidenceRef, LineRange, ReportConfidence, SteeringSeam,
            SubagentReportSections, SubagentSteerAction, SwarmBudget, TerritoryAccessMode,
            SUBAGENT_VNEXT_SCHEMA_VERSION,
        };

        let sequence = Mutex::new(BTreeMap::new());
        let mut lease = TerritoryLease::new(
            "sub_1",
            "crates/kepik-daemon/src",
            TerritoryAccessMode::ReadWrite,
            10,
        );
        lease.extra.insert("lease_hint".into(), json!("vnext"));

        let mut spawn_extra = BTreeMap::new();
        spawn_extra.insert("future_spawn_field".into(), json!({"priority": 1}));
        let spawn = SubagentSpawnEvent {
            schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: "sess_1".into(),
            handle: "sub_1".into(),
            parent_handle: None,
            task: "Wire Sub-Agents vNext".into(),
            objective: Some("Wire telemetry".into()),
            deliverable: Some("wire.rs".into()),
            model: "gpt-6.2-sol".into(),
            depth: 1,
            lease: lease.clone(),
            budget: SwarmBudget::new(2, 4, 80_000, 40).unwrap(),
            started_at: Some(100.5),
            extra: spawn_extra,
        };
        let wire_spawn = subagent_event_to_wire(
            &SubagentWireEvent::Spawn(spawn.clone()),
            &sequence,
            Some("t1"),
        )
        .unwrap();
        assert_eq!(wire_spawn.event, EVENT_SUBAGENT_SPAWN);
        assert_eq!(wire_spawn.handle.as_deref(), Some("sub_1"));
        assert_eq!(wire_spawn.turn_id.as_deref(), Some("t1"));
        assert_eq!(wire_spawn.event_n, Some(1));
        assert_eq!(
            wire_spawn.payload["future_spawn_field"],
            json!({"priority": 1})
        );
        let decoded = wire_to_subagent_event(&wire_spawn).unwrap().unwrap();
        let SubagentWireEvent::Spawn(decoded_spawn) = decoded else {
            panic!("expected spawn");
        };
        assert_eq!(decoded_spawn.handle, spawn.handle);
        assert_eq!(decoded_spawn.lease, spawn.lease);
        assert_eq!(
            decoded_spawn.extra.get("future_spawn_field"),
            Some(&json!({"priority": 1}))
        );

        let mut progress = SubagentProgressEvent {
            schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: "sess_1".into(),
            handle: "sub_1".into(),
            step_n: 3,
            tokens_used: 4200,
            status: "running".into(),
            message: Some("Checking leases".into()),
            active_tool: Some("read".into()),
            blackboard_hits: Some(5),
            extra: BTreeMap::new(),
        };
        progress.extra.insert("future_metric".into(), json!("ok"));
        let wire_progress = subagent_event_to_wire(
            &SubagentWireEvent::Progress(progress.clone()),
            &sequence,
            None,
        )
        .unwrap();
        assert_eq!(wire_progress.event, EVENT_SUBAGENT_PROGRESS);
        assert_eq!(wire_progress.event_n, Some(2));
        assert_eq!(
            wire_to_subagent_event(&wire_progress).unwrap(),
            Some(SubagentWireEvent::Progress(progress))
        );

        let mut steer = SubagentSteerEvent {
            schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: "sess_1".into(),
            handle: "sub_1".into(),
            steering_id: "st_1".into(),
            action: SubagentSteerAction::Queue,
            seam: Some(SteeringSeam::SeamC),
            instruction: Some("Focus on lease release".into()),
            journal_seq: Some(12),
            extra: BTreeMap::new(),
        };
        steer.extra.insert("origin".into(), json!("operator"));
        let wire_steer =
            subagent_event_to_wire(&SubagentWireEvent::Steer(steer.clone()), &sequence, None)
                .unwrap();
        assert_eq!(wire_steer.event, EVENT_SUBAGENT_STEER);
        assert_eq!(wire_steer.event_n, Some(3));
        assert_eq!(
            wire_to_subagent_event(&wire_steer).unwrap(),
            Some(SubagentWireEvent::Steer(steer.clone()))
        );
        let parsed_steer = parse_subagent_steer_payload(&wire_steer.payload).unwrap();
        assert_eq!(parsed_steer, steer);

        let report = SubagentReportEnvelope {
            schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: "sess_1".into(),
            handle: "sub_1".into(),
            sections: SubagentReportSections {
                answer: "Done".into(),
                evidence_summary: Some("Verified".into()),
                artifacts: vec!["crates/kepik-daemon/src/wire.rs".into()],
                confidence: ReportConfidence::High,
                confidence_note: None,
                open_questions: vec![],
                extra: BTreeMap::new(),
            },
            evidence_refs: vec![EvidenceRef {
                kind: EvidenceKind::File,
                path_or_uri: "crates/kepik-daemon/src/wire.rs".into(),
                line_range: Some(LineRange::new(1, 20).unwrap()),
                sha256: "sha256:abcd1234".into(),
                journal_event_ref: Some("e_15".into()),
                verified: true,
                extra: BTreeMap::new(),
            }],
            report_path: Some("reports/sub_1.md".into()),
            verified_count: 1,
            unverified_count: 0,
            report_ok: true,
            error: None,
            extra: BTreeMap::new(),
        };
        let wire_report =
            subagent_event_to_wire(&SubagentWireEvent::Report(report.clone()), &sequence, None)
                .unwrap();
        assert_eq!(wire_report.event, EVENT_SUBAGENT_REPORT);
        assert_eq!(wire_report.event_n, Some(4));
        assert_eq!(
            wire_to_subagent_event(&wire_report).unwrap(),
            Some(SubagentWireEvent::Report(report))
        );

        let mut revoked = lease;
        revoked.revoked = true;
        let lease_released = SubagentWireEvent::LeaseReleased {
            session_id: "sess_1".into(),
            handle: "sub_1".into(),
            lease: revoked,
            reason: "completed".into(),
        };
        let wire_release = subagent_event_to_wire(&lease_released, &sequence, None).unwrap();
        assert_eq!(wire_release.event, EVENT_SUBAGENT_LEASE_RELEASED);
        assert_eq!(wire_release.event_n, Some(5));
        assert_eq!(
            wire_to_subagent_event(&wire_release).unwrap(),
            Some(lease_released)
        );

        let terminal = SubagentWireEvent::Terminal {
            session_id: "sess_1".into(),
            handle: "sub_1".into(),
            status: "completed".into(),
            reason: None,
            leases_released: 1,
        };
        let wire_terminal = subagent_event_to_wire(&terminal, &sequence, None).unwrap();
        assert_eq!(wire_terminal.event, EVENT_SUBAGENT_TERMINAL);
        assert_eq!(wire_terminal.event_n, Some(6));
        assert_eq!(
            wire_to_subagent_event(&wire_terminal).unwrap(),
            Some(terminal)
        );

        // Unrelated wire events return Ok(None) cleanly.
        let unrelated = WireEvent::live("sess_1", 99, "text", json!({"text": "hi"}));
        assert!(wire_to_subagent_event(&unrelated).unwrap().is_none());
    }

    /// w33 — every typed DeepThink envelope (the nine original kinds plus the
    /// CRAF audit result `dt_falsifier` and the ledger fact `dt_lemma`)
    /// round-trips through the typed helpers with unknown fields preserved.
    #[test]
    fn deepthink_typed_envelopes_round_trip_and_preserve_unknown_fields() {
        let sequence = Mutex::new(BTreeMap::new());
        let cases: Vec<(&str, Value)> = vec![
            (
                EVENT_DT_ROUTE,
                json!({
                    "run": "dt_1", "depth": "D2", "domain": "analysis", "effort": "D2",
                    "stakes": "0", "probes_allowed": 4, "seconds_allowed": 120,
                    "reason": "bounded", "criteria": ["a", "b"],
                }),
            ),
            (
                EVENT_DT_PHASE,
                json!({
                    "run": "dt_1", "phase": "research", "depth": "D2",
                    "probes_allowed": 4, "seconds_allowed": 120,
                    "quota_note": "bounded", "effects_scope": "none",
                }),
            ),
            (
                EVENT_DT_CANDIDATE,
                json!({
                    "run": "dt_1", "cid": "c1", "claim": "the count is two",
                    "status": "proposed", "falsifier": "other count", "dead": false,
                    "why": "evidence",
                }),
            ),
            (
                EVENT_DT_PROBE,
                json!({
                    "run": "dt_1", "probe_id": "craf-1", "cid": "c1", "verdict": "supported",
                    "summary": "matched", "code_digest": "abc", "independent_sources": 2,
                    "total_sources": 3,
                }),
            ),
            (
                EVENT_DT_CRITIQUE,
                json!({
                    "run": "dt_1", "critique_id": "craf-1", "cid": "c1", "severity": "low",
                    "note": "the quote matched", "kills_branch": false,
                }),
            ),
            (
                EVENT_DT_SCORE,
                json!({
                    "run": "dt_1", "converged": true, "survivors": 1, "killed_by_probe": 0,
                    "summary": "one survivor",
                }),
            ),
            (
                EVENT_DT_SCRATCH,
                json!({
                    "run": "dt_1", "path": "cas/ab", "digest": "ab", "bytes": 12, "note": "kept",
                }),
            ),
            (
                EVENT_DT_NULLSPACE,
                json!({
                    "run": "dt_1", "tag": "<nullspace>", "branch": "c2",
                    "reason": "no evidence",
                }),
            ),
            (
                EVENT_DT_BUDGET,
                json!({
                    "run": "dt_1", "probes_used": 1, "probes_allowed": 4,
                    "seconds_elapsed": 3, "seconds_allowed": 120, "tokens_used": 10,
                    "token_cap": 100, "independent_sources": 2, "total_sources": 3,
                    "quota_note": "bounded",
                }),
            ),
            (
                EVENT_DT_FALSIFIER,
                json!({
                    "run": "dt_1", "falsifier_id": "craf-1", "target_node": "c1", "cid": "c1",
                    "verdict": "supported", "quote_matched": true,
                    "evidence_digests": ["ab"], "reason": "the quote matched",
                }),
            ),
            (
                EVENT_DT_LEMMA,
                json!({
                    "run": "dt_1", "id": "c1", "action": "propose", "statement": "the count is two",
                    "node_type": "hypothesis", "status": "assumed", "depends_on": [],
                }),
            ),
        ];
        assert_eq!(cases.len(), DEEPTHINK_WIRE_KINDS.len());

        for (kind, payload) in cases {
            let wire = WireEvent::live("sess_1", 0, kind, payload.clone());
            let typed = wire_to_deepthink_event(&wire)
                .unwrap()
                .unwrap_or_else(|| panic!("{kind} decodes into a typed envelope"));
            assert_eq!(typed.event_name(), kind);
            assert_eq!(typed.run_id(), "dt_1");

            // An unknown field survives the typed round trip untouched.
            let mut with_future = payload.clone();
            with_future["future_field"] = json!({"priority": 7});
            let wire = WireEvent::live("sess_1", 0, kind, with_future.clone());
            let typed = wire_to_deepthink_event(&wire).unwrap().unwrap();
            let encoded = deepthink_event_to_wire("sess_1", &typed, &sequence, None).unwrap();
            assert_eq!(encoded.event, kind);
            assert_eq!(encoded.payload["future_field"], json!({"priority": 7}));
            for (field, value) in with_future.as_object().unwrap() {
                assert_eq!(
                    &encoded.payload[field], value,
                    "{kind} preserves its {field} field"
                );
            }
        }
    }

    /// w33 — a `dt_falsifier` audit result is identified by its falsifier id.
    /// A blank one is refused on both the encode and the decode side rather
    /// than reaching a client as an unidentified verdict.
    #[test]
    fn deepthink_falsifier_requires_a_non_empty_falsifier_id() {
        let sequence = Mutex::new(BTreeMap::new());
        let payload = json!({
            "run": "dt_1", "falsifier_id": "", "target_node": "c1", "verdict": "supported",
        });
        let wire = WireEvent::live("sess_1", 0, EVENT_DT_FALSIFIER, payload);
        let error = wire_to_deepthink_event(&wire).unwrap_err();
        assert!(
            error.to_string().contains("non-empty falsifier_id"),
            "{error}"
        );
        let typed = DeepThinkWireEvent::Falsifier(DtFalsifierPayload {
            run: "dt_1".into(),
            falsifier_id: None,
            target_node: Some("c1".into()),
            cid: None,
            verdict: Some("supported".into()),
            quote_matched: None,
            evidence_digests: None,
            reason: None,
            extra: BTreeMap::new(),
        });
        let error = deepthink_event_to_wire("sess_1", &typed, &sequence, None).unwrap_err();
        assert!(
            error.to_string().contains("non-empty falsifier_id"),
            "{error}"
        );
    }

    /// w33 — engine-originated DeepThink telemetry travels as an ordered LIVE
    /// frame. It never carries a transcript cursor, so a client cannot skip
    /// the transcript rows it has not replayed yet, and it is never persisted
    /// twice: the engine already wrote the durable `dt_*` row before emitting
    /// the event.
    #[test]
    fn deepthink_engine_event_maps_to_a_live_frame_without_a_transcript_cursor() {
        let sequence = Mutex::new(BTreeMap::new());
        let payload = json!({
            "kind": EVENT_DT_FALSIFIER, "run": "dt_1", "phase": "falsify",
            "falsifier_id": "craf-1", "verdict": "supported",
        });
        let wire = event_to_wire(
            "sess_1",
            EngineEvent::DeepThink(kepik_core::engine_event::DeepThinkEvent::from_payload(
                payload,
            )),
            &sequence,
            Some("turn-1"),
        )
        .expect("DeepThink telemetry selects a wire frame");
        assert_eq!(wire.event, EVENT_DT_FALSIFIER);
        assert_eq!(wire.event_n, Some(1));
        assert!(
            wire.journal_n.is_none(),
            "DeepThink telemetry is not a transcript cursor"
        );
        assert_eq!(wire.payload["run"], "dt_1");
        assert_eq!(wire.payload["phase"], "falsify");
        assert_eq!(wire.payload["schema"], "kepik.deepthink.v1");
        assert_eq!(wire.payload["turn_id"], "turn-1");
        assert_eq!(wire.payload["falsifier_id"], "craf-1");
        assert_eq!(stream_spool_kind(&wire.event), None);
    }

    #[tokio::test]
    async fn stream_spooler_keeps_coalescing_within_one_request() {
        let root = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut journal =
            Journal::create_session(root.path(), "spool", workspace.path(), None, "m").unwrap();
        journal.emit("turn_start", json!({"turn_id":"t"})).unwrap();
        let mut spooler = StreamSpooler::new(root.path(), "spool");
        for (n, part) in [(1, "Old."), (3, "New.")] {
            spooler.record(&WireEvent::live(
                "spool",
                n,
                "provider_request",
                json!({"turn_id":"t","context_n":n,"request_id":format!("r{n}")}),
            ));
            let mut text =
                WireEvent::live("spool", n + 1, "text", json!({"text":part,"turn_id":"t"}));
            text.turn_id = Some("t".into());
            spooler.record(&text);
        }
        spooler.finish().await;
        let reopened = Journal::open_existing(root.path(), "spool").unwrap();
        let chunks = reopened
            .events()
            .iter()
            .filter(|row| row.kind() == Some("stream_text"))
            .map(|row| {
                (
                    row.get("provider_request_n").and_then(Value::as_u64),
                    row.get("payload").unwrap()["text"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(chunks, [(Some(1), "Old."), (Some(3), "New.")]);
    }

    #[tokio::test]
    async fn stream_spooler_coalesces_deltas_and_flushes_on_kind_switch_and_finish() {
        let root = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut journal =
            Journal::create_session(root.path(), "spool", workspace.path(), None, "m").unwrap();
        journal
            .emit("turn_start", json!({"turn_id": "t1"}))
            .unwrap();

        let mut spooler = StreamSpooler::new(root.path(), "spool");
        for (idx, chunk) in ["hel", "lo ", "world"].iter().enumerate() {
            let mut w = WireEvent::live(
                "spool",
                (idx + 1) as u64,
                "text",
                json!({"text": chunk, "turn_id": "t1"}),
            );
            w.turn_id = Some("t1".into());
            spooler.record(&w);
        }
        let mut thinking = WireEvent::live(
            "spool",
            4,
            "thinking",
            json!({"text": "plan", "summary": true, "response_id": "r1", "turn_id": "t1"}),
        );
        thinking.turn_id = Some("t1".into());
        spooler.record(&thinking);
        let mut more = WireEvent::live("spool", 5, "text", json!({"text": "!", "turn_id": "t1"}));
        more.turn_id = Some("t1".into());
        spooler.record(&more);
        spooler.finish().await;

        let reopened = Journal::open_existing(root.path(), "spool").unwrap();
        let stream_rows: Vec<_> = reopened
            .events()
            .iter()
            .filter(|e| matches!(e.kind(), Some("stream_text" | "stream_thinking")))
            .collect();
        assert_eq!(
            stream_rows.len(),
            3,
            "expected 2 coalesced text rows + 1 thinking row: {stream_rows:?}"
        );
        assert_eq!(stream_rows[0].kind(), Some("stream_text"));
        assert_eq!(
            stream_rows[0].get("payload").unwrap()["text"],
            "hello world"
        );
        assert_eq!(stream_rows[1].kind(), Some("stream_thinking"));
        assert_eq!(stream_rows[1].get("payload").unwrap()["text"], "plan");
        assert_eq!(stream_rows[2].kind(), Some("stream_text"));
        assert_eq!(stream_rows[2].get("payload").unwrap()["text"], "!");

        let tail = durable_live_tail("spool", reopened.events(), &Default::default());
        assert_eq!(tail.len(), 3);
        assert_eq!(tail[0].payload["text"], "hello world");
        assert_eq!(tail[1].event, "thinking");
        assert_eq!(tail[2].payload["text"], "!");
    }
}
