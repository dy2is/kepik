//! SYN-08 native engine journal seam regressions (M2 substrate).
//!
//! Hermetic: disposable tempdir homes, loopback scripted-provider fixtures,
//! no daemon, no credentials, no live state. Native state exercised here is
//! staged/import-only; nothing in this module activates native runtime
//! authority or changes any default.
//!
//! The differential comparator reads `NativeEvent` records DIRECTLY (never
//! through the port's read view), so the view cannot self-confirm. Random
//! per-run identities (`turn_id`, `request_id`, claim ids) are canonicalized
//! by first appearance; `ts` (int vs float) and the native envelope
//! (`seq`/`event_id`/`schema`/`legacy`) are excluded by construction.
//!
//! Scope pins (deferred by design, NOT tested here): resume execution /
//! open-turn exactly-once (SYN-18/ER-02, N3/M7), native RuntimeToolHost
//! receipts/effects (M6), daemon native wiring (N4/M9). The native engine
//! path ships only with the quarantined `RejectingToolHost`.

use super::*;
use crate::journal::JournalEvent;
use crate::native_journal::{import_legacy, NativeEvent, NativeJournal};
use crate::steering::{
    ClaimGrant, PortFuture, SeamClaimRequest, SteeringClaimPort, SteeringDelivery, SteeringItem,
};
use crate::tools::{ToolCallEnvelope, ToolResult, ToolStatus};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::{tempdir, TempDir};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(10);
const SID: &str = "seam-test";

// ---- loopback scripted-provider fixture (pattern of engine/tests.rs) ------

#[derive(Clone)]
struct Response {
    status: u16,
    body: String,
    pause_after_first_event: Option<Duration>,
}

impl Response {
    fn sse(body: String) -> Self {
        Self {
            status: 200,
            body,
            pause_after_first_event: None,
        }
    }

    fn pause_after_first_event(mut self, duration: Duration) -> Self {
        self.pause_after_first_event = Some(duration);
        self
    }
}

struct ScriptedProvider {
    url: String,
    task: Option<JoinHandle<Vec<Value>>>,
}

impl ScriptedProvider {
    async fn start(responses: Vec<Response>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            'responses: for response in responses {
                let (mut socket, _) = timeout(DEADLINE, listener.accept())
                    .await
                    .expect("provider request deadline")
                    .unwrap();
                requests.push(
                    timeout(DEADLINE, read_request(&mut socket))
                        .await
                        .expect("request body deadline"),
                );
                let headers = format!(
                    "HTTP/1.1 {} Fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response.status, response.body.len()
                );
                if socket.write_all(headers.as_bytes()).await.is_err() {
                    continue;
                }
                if let Some(pause) = response.pause_after_first_event {
                    let Some(first_event_end) = response.body.find("\n\n") else {
                        panic!("paused SSE fixture has no complete first event");
                    };
                    let (first, rest) = response.body.split_at(first_event_end + 2);
                    if socket.write_all(first.as_bytes()).await.is_err() {
                        continue;
                    }
                    tokio::time::sleep(pause).await;
                    for chunk in rest.as_bytes().chunks(17) {
                        if socket.write_all(chunk).await.is_err() {
                            continue 'responses;
                        }
                    }
                } else {
                    for chunk in response.body.as_bytes().chunks(17) {
                        if socket.write_all(chunk).await.is_err() {
                            continue 'responses;
                        }
                    }
                }
                let _ = socket.shutdown().await;
            }
            requests
        });
        Self {
            url,
            task: Some(task),
        }
    }

    async fn finish(mut self) -> Vec<Value> {
        timeout(DEADLINE, self.task.as_mut().unwrap())
            .await
            .expect("fixture completion deadline")
            .expect("provider fixture failed")
    }
}

impl Drop for ScriptedProvider {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "closed before a complete request");
        bytes.extend_from_slice(&chunk[..read]);
        assert!(bytes.len() <= 1024 * 1024, "fixture request exceeded bound");
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let end = end + 4;
            let headers = std::str::from_utf8(&bytes[..end]).unwrap();
            assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .expect("Content-Length required by fixture");
            if bytes.len() >= end + length {
                return serde_json::from_slice(&bytes[end..end + length]).unwrap();
            }
        }
    }
}

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn tool(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id": id, "function": {"name": name, "arguments": arguments.to_string()}})
}

fn tool_stream(mut calls: Vec<Value>, reason: &str, done: bool) -> String {
    for (index, call) in calls.iter_mut().enumerate() {
        call["index"] = json!(index);
    }
    let mut body = frame(json!({"choices": [{"delta": {"tool_calls": calls}}]}));
    body += &frame(json!({"choices": [{"delta": {}, "finish_reason": reason}]}));
    if done {
        body += "data: [DONE]\n\n";
    }
    body
}

fn answer(text: &str) -> Response {
    Response::sse(format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": text}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    ))
}

// ---- harness helpers -------------------------------------------------------

fn meta_map(workspace: &std::path::Path) -> Map<String, Value> {
    let mut meta = Map::new();
    meta.insert(
        "cwd".into(),
        Value::String(workspace.to_string_lossy().into_owned()),
    );
    meta.insert("parent".into(), Value::Null);
    meta.insert("model".into(), Value::String("test-model".into()));
    meta
}

fn native_engine(home: &std::path::Path, workspace: &std::path::Path, url: &str) -> Engine {
    let journal = NativeJournal::open_session(home, SID).unwrap();
    Engine::new_native_with_workspace(journal, workspace, url, "", "test-model").unwrap()
}

fn steer_item() -> SteeringItem {
    SteeringItem {
        qid: "q-steer".into(),
        cqid: "cq-steer".into(),
        text: "steer now".into(),
        has_media: false,
        queued_ts: 1,
        queued_by: "test".into(),
        origin_client: None,
        origin_session: Some(SID.into()),
    }
}

async fn run_turn(engine: &mut Engine, prompt: &str) -> (Result<(), String>, Vec<EngineEvent>) {
    let mut output = Vec::new();
    let result = timeout(
        DEADLINE,
        engine.chat_events(prompt, |event| output.push(event)),
    )
    .await
    .expect("engine turn deadline")
    .map_err(|error| error.to_string());
    (result, output)
}

fn journal_path(home: &std::path::Path) -> std::path::PathBuf {
    home.join("sessions").join(SID).join("events.jsonl")
}

// ---- differential normalization -------------------------------------------

/// Random per-run identities are replaced by first-appearance placeholders so
/// two independent runs can be compared without discarding cross-references.
#[derive(Default)]
struct IdCanon(HashMap<String, String>);

impl IdCanon {
    fn map(&mut self, map: &Map<String, Value>) -> Map<String, Value> {
        const ID_KEYS: [&str; 4] = ["turn_id", "request_id", "steer_claim_id", "claim_id"];
        map.iter()
            .map(|(key, value)| {
                let canonical = if ID_KEYS.contains(&key.as_str()) {
                    match value.as_str() {
                        Some(text) => {
                            let next = format!("id_{}", self.0.len());
                            Value::String(self.0.entry(text.to_owned()).or_insert(next).clone())
                        }
                        None => value.clone(),
                    }
                } else {
                    value.clone()
                };
                (key.clone(), canonical)
            })
            .collect()
    }
}

type NormalizedRow = (u64, String, Map<String, Value>);

fn normalize_flat(events: &[JournalEvent]) -> Vec<NormalizedRow> {
    let mut canon = IdCanon::default();
    events
        .iter()
        .map(|event| {
            let mut fields = event.fields.clone();
            fields.remove("n");
            fields.remove("ts");
            fields.remove("kind");
            // Route fingerprint derives from the ephemeral test-server
            // endpoint (different port per side): environment identity,
            // not journal contract.
            fields.remove("route");
            (
                event.n().unwrap(),
                event.kind().unwrap().to_owned(),
                canon.map(&fields),
            )
        })
        .collect()
}

fn normalize_native(events: &[NativeEvent]) -> Vec<NormalizedRow> {
    let mut canon = IdCanon::default();
    events
        .iter()
        .map(|event| {
            let mut payload = event.payload.clone();
            payload.remove("route");
            (event.seq, event.kind.clone(), canon.map(&payload))
        })
        .collect()
}

fn canonical_frames(frames: Vec<EngineEvent>) -> Vec<EngineEvent> {
    frames
        .into_iter()
        .map(|frame| match frame {
            EngineEvent::TurnStarted { .. } => EngineEvent::TurnStarted {
                turn_id: "<turn>".into(),
                context_boundary_n: 0,
            },
            // F6a4 — request and turn ids are random per run; the differential
            // contract is that both engines emit the SAME context observation
            // for the same turn (model/window/usage), not the same uuid.
            EngineEvent::ProviderContext {
                stage,
                request_id: _,
                turn_id: _,
                context_n: _,
                omitted_input_media_n,
                input_image_omission,
                model,
                context_window,
                context_usage,
            } => EngineEvent::ProviderContext {
                stage,
                request_id: "<request>".into(),
                turn_id: "<turn>".into(),
                context_n: 0,
                omitted_input_media_n,
                input_image_omission,
                model,
                context_window,
                context_usage,
            },
            other => other,
        })
        .collect()
}

/// One flat and one native engine over the SAME workspace (identical creation
/// metadata), each in its own disposable home. The flat side uses the daemon's
/// explicit create-then-open flow so both journals start with the same `meta`.
struct Pair {
    flat: Engine,
    native: Engine,
    flat_home: TempDir,
    native_home: TempDir,
    workspace: TempDir,
}

fn pair(flat_url: &str, native_url: &str) -> Pair {
    let workspace = tempdir().unwrap();
    let flat_home = tempdir().unwrap();
    let native_home = tempdir().unwrap();
    Journal::create_session(flat_home.path(), SID, workspace.path(), None, "test-model").unwrap();
    NativeJournal::create_session(native_home.path(), SID, meta_map(workspace.path())).unwrap();
    let flat = Engine::new_with_workspace_without_spine(
        flat_home.path(),
        SID,
        workspace.path(),
        flat_url,
        "",
        "test-model",
    )
    .unwrap();
    let native = native_engine(native_home.path(), workspace.path(), native_url);
    Pair {
        flat,
        native,
        flat_home,
        native_home,
        workspace,
    }
}

impl Pair {
    fn flat_events(&self) -> Vec<JournalEvent> {
        Journal::open_existing(self.flat_home.path(), SID)
            .unwrap()
            .read_all()
            .unwrap()
    }

    fn native_events(&self) -> Vec<NativeEvent> {
        NativeJournal::open_session(self.native_home.path(), SID)
            .unwrap()
            .events()
            .to_vec()
    }

    fn assert_journals_equal(&self) {
        let flat = normalize_flat(&self.flat_events());
        let native = normalize_native(&self.native_events());
        assert_eq!(flat.len(), native.len(), "row count diverged");
        for (index, (flat_row, native_row)) in flat.iter().zip(&native).enumerate() {
            assert_eq!(flat_row, native_row, "row {index} diverged");
        }
    }

    fn assert_reopen_projection_equal(&self) {
        let flat = Engine::new_with_workspace_without_spine(
            self.flat_home.path(),
            SID,
            self.workspace.path(),
            "http://127.0.0.1:1",
            "",
            "test-model",
        )
        .unwrap();
        let native = native_engine(
            self.native_home.path(),
            self.workspace.path(),
            "http://127.0.0.1:1",
        );
        assert_eq!(flat.messages, native.messages);
    }
}

/// Runs the same scripted scenario on both backends and asserts identical
/// normalized journals and identical EngineEvent frame sequences.
async fn differential_turn(
    responses: Vec<Response>,
    prompt: &str,
    steer: Option<SteeringItem>,
) -> Pair {
    let flat_provider = ScriptedProvider::start(responses.clone()).await;
    let native_provider = ScriptedProvider::start(responses).await;
    let mut pair = pair(&flat_provider.url, &native_provider.url);
    if let Some(item) = steer {
        pair.flat.steering_queue().enqueue(item.clone()).unwrap();
        pair.native.steering_queue().enqueue(item).unwrap();
    }
    let (flat_result, flat_frames) = run_turn(&mut pair.flat, prompt).await;
    let (native_result, native_frames) = run_turn(&mut pair.native, prompt).await;
    flat_result.unwrap();
    native_result.unwrap();
    let flat_requests = flat_provider.finish().await;
    let native_requests = native_provider.finish().await;
    assert_eq!(flat_requests.len(), native_requests.len());
    // The model-facing request bodies are identical too: the projection fed
    // to the provider does not depend on the storage format.
    assert_eq!(flat_requests, native_requests);
    pair.assert_journals_equal();
    assert_eq!(
        canonical_frames(flat_frames),
        canonical_frames(native_frames)
    );
    pair
}

// ---- lifecycle and native turn purity (design B T2 / design A N1-N2) ------

#[tokio::test]
async fn native_lifecycle_and_turn_writes_only_native_events() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    // Strict create: an existing session id is never reused.
    NativeJournal::create_session(home.path(), SID, meta_map(workspace.path())).unwrap();
    assert!(NativeJournal::create_session(home.path(), SID, meta_map(workspace.path())).is_err());
    // Never-create open: a missing session fails before any Engine exists and
    // creates nothing on disk.
    assert!(NativeJournal::open_session(home.path(), "missing-session").is_err());
    assert!(!home
        .path()
        .join("sessions")
        .join("missing-session")
        .exists());

    let provider = ScriptedProvider::start(vec![answer("complete")]).await;
    let mut engine = native_engine(home.path(), workspace.path(), &provider.url);
    let (result, frames) = run_turn(&mut engine, "inspect").await;
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 1);

    let native = NativeJournal::open_session(home.path(), SID).unwrap();
    let events = native.events();
    assert_eq!(
        events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        [
            "meta",
            "turn_start",
            "user",
            "provider_request",
            "provider_done",
            "assistant",
            "turn_end"
        ]
    );
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.seq, index as u64, "dense 0-based seq");
        assert_eq!(event.schema, "kepik.rust.session/1");
    }
    let ids: Vec<String> = events.iter().map(|e| e.event_id.clone()).collect();
    assert_eq!(
        ids.iter().collect::<std::collections::HashSet<_>>().len(),
        ids.len(),
        "unique event ids"
    );
    let reopened = NativeJournal::open_session(home.path(), SID).unwrap();
    assert_eq!(
        reopened
            .events()
            .iter()
            .map(|e| e.event_id.clone())
            .collect::<Vec<_>>(),
        ids,
        "stable event ids across reopen"
    );
    assert!(!native.snapshot().open_turn);
    assert_eq!(
        events.last().unwrap().payload.get("reason"),
        Some(&json!("done"))
    );
    let user_seq = events.iter().find(|e| e.kind == "user").unwrap().seq;
    assert!(frames.contains(&EngineEvent::UserAccepted {
        text: "inspect".into(),
        event_n: user_seq,
    }));
    // Creation metadata seeding survived the open-then-engine flow.
    assert_eq!(events[0].payload.get("parent"), Some(&Value::Null));
    assert_eq!(events[0].payload.get("model"), Some(&json!("test-model")));
    assert_eq!(
        events[0].payload.get("cwd"),
        Some(&Value::String(
            workspace.path().to_string_lossy().into_owned()
        ))
    );
    // Format purity: every durable line is a native envelope, never a
    // flat-shaped record (the native file shares the events.jsonl name).
    let raw = std::fs::read_to_string(journal_path(home.path())).unwrap();
    for line in raw.lines() {
        let value: Value = serde_json::from_str(line).unwrap();
        assert_eq!(value.get("schema"), Some(&json!("kepik.rust.session/1")));
        assert!(value.get("payload").is_some(), "native envelope payload");
        assert!(value.get("n").is_none(), "no flat top-level sequence key");
        let parsed: NativeEvent = serde_json::from_str(line).unwrap();
        assert_eq!(parsed.schema, "kepik.rust.session/1");
    }
}

// ---- converted-session projection parity (design B T1 / design A N5) ------

#[test]
fn converted_session_projection_matches_flat_source() {
    let root = tempdir().unwrap();
    let flat_home = root.path().join("flat");
    let mut journal = Journal::new(&flat_home, "converted").unwrap();
    journal.emit("user", json!({"text":"inspect"})).unwrap();
    journal
        .emit(
            "assistant",
            json!({
                "text":"thinking answer",
                "thinking":"reason",
                "thinking_signature":"sig",
                "tool_calls":[
                    {"id":"a","name":"read","arguments":{"path":"a.txt"}},
                    {"id":"b","name":"read","arguments":{"path":"b.txt"}}
                ]
            }),
        )
        .unwrap();
    journal
        .emit(
            "tool_result",
            json!({"call_id":"a","text":"a result","status":"succeeded"}),
        )
        .unwrap();
    journal
        .emit(
            "tool_result",
            json!({"call_id":"b","text":"b result","status":"succeeded"}),
        )
        .unwrap();
    journal
        .emit(
            "user",
            json!({"text":"steer","steer":true,"steer_qid":"q1"}),
        )
        .unwrap();
    let source_path = journal.events_path().to_path_buf();
    let before = std::fs::read(&source_path).unwrap();
    let flat_events = journal.read_all().unwrap();

    let native_home = root.path().join("native");
    let destination = native_home.join("sessions").join("converted");
    let manifest = import_legacy(&source_path, &destination).unwrap();
    assert_eq!(
        std::fs::read(&source_path).unwrap(),
        before,
        "source unchanged"
    );
    assert_eq!(manifest.event_count, flat_events.len() as u64);

    let native = NativeJournal::open_session(&native_home, "converted").unwrap();
    assert!(
        native.events().iter().all(|event| event.legacy.is_some()),
        "converted rows carry legacy provenance"
    );
    // The generic projection reads payload only; provenance never leaks in.
    assert_eq!(
        project_messages(&flat_events),
        project_messages(native.events())
    );

    let workspace = tempdir().unwrap();
    let flat_engine = Engine::new_with_workspace_without_spine(
        &flat_home,
        "converted",
        workspace.path(),
        "http://127.0.0.1:1",
        "",
        "test-model",
    )
    .unwrap();
    let native_engine = Engine::new_native_with_workspace(
        NativeJournal::open_session(&native_home, "converted").unwrap(),
        workspace.path(),
        "http://127.0.0.1:1",
        "",
        "test-model",
    )
    .unwrap();
    assert_eq!(flat_engine.messages, native_engine.messages);
    assert_eq!(flat_engine.messages.len(), 5);

    let flat_recovery = crate::recovery::recover_events(&flat_events).unwrap();
    let native_recovery = crate::recovery::recover_native_events(native.events()).unwrap();
    assert_eq!(flat_recovery.disposition, native_recovery.disposition);
}

// ---- call-id numbering continuation (design B T4 / design A N6) -----------

#[tokio::test]
async fn converted_session_continues_call_id_numbering() {
    // Flat fixture: one completed scripted text turn (6 rows, no meta).
    let flat_home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let provider = ScriptedProvider::start(vec![answer("first turn")]).await;
    let mut flat = Engine::new_with_workspace_without_spine(
        flat_home.path(),
        SID,
        workspace.path(),
        &provider.url,
        "",
        "test-model",
    )
    .unwrap();
    run_turn(&mut flat, "inspect").await.0.unwrap();
    provider.finish().await;
    let flat_journal = Journal::open_existing(flat_home.path(), SID).unwrap();
    let imported_count = flat_journal.event_count();
    assert_eq!(imported_count, 6);
    let source_path = flat_journal.events_path().to_path_buf();
    let source_events = flat_journal.read_all().unwrap();

    let native_home = tempdir().unwrap();
    import_legacy(&source_path, native_home.path().join("sessions").join(SID)).unwrap();

    // Native tool-batch turn under the quarantined RejectingToolHost.
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("p-a", "read", json!({"path":"a.txt"})),
                tool("p-b", "read", json!({"path":"b.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("Final."),
    ])
    .await;
    let mut native = native_engine(native_home.path(), workspace.path(), &provider.url);
    run_turn(&mut native, "continue").await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 2);

    let native = NativeJournal::open_session(native_home.path(), SID).unwrap();
    let events = native.events();
    // turn_start, user, provider_request, provider_done precede the batch
    // assistant; refresh+event_count at emit time is the numbering base.
    let base = imported_count + 4;
    let assistant = events
        .iter()
        .find(|event| event.kind == "assistant" && event.payload.contains_key("tool_calls"))
        .unwrap();
    let calls = assistant.payload["tool_calls"].as_array().unwrap();
    assert_eq!(calls[0]["id"], json!(format!("call_{base}_0")));
    assert_eq!(calls[1]["id"], json!(format!("call_{base}_1")));
    assert_eq!(calls[0]["provider_id"], json!("p-a"));
    assert_eq!(calls[1]["provider_id"], json!("p-b"));
    // RejectingToolHost: may_execute() == false -> no action rows; the
    // rejected receipts are journaled natively with the internal ids.
    assert!(!events.iter().any(|event| event.kind == "action"));
    let results: Vec<&NativeEvent> = events
        .iter()
        .filter(|event| event.kind == "tool_result")
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].payload["call_id"], calls[0]["id"]);
    assert_eq!(results[1].payload["call_id"], calls[1]["id"]);
    assert_eq!(results[0].payload["status"], json!("rejected"));
    assert_eq!(results[0].payload["executed"], json!(false));
    assert_eq!(events.last().unwrap().payload["reason"], json!("done"));
    // Converted prefix intact; the turn added exactly its 11 rows:
    // turn_start, user, provider_request, provider_done, assistant(batch),
    // tool_result x2, provider_request, provider_done, assistant(final),
    // turn_end.
    assert_eq!(events.len(), imported_count + 11);
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.seq, index as u64);
    }
    for (native_event, flat_event) in events[..imported_count].iter().zip(&source_events) {
        assert_eq!(native_event.kind, flat_event.kind().unwrap());
        assert_eq!(native_event.seq, flat_event.n().unwrap());
        assert!(native_event.legacy.is_some());
    }
}

// ---- flat-vs-native differential (design B T3 / design A N4) --------------

#[tokio::test]
async fn differential_text_turn_flat_and_native_are_identical() {
    let pair = differential_turn(vec![answer("complete")], "inspect", None).await;
    pair.assert_reopen_projection_equal();
}

#[tokio::test]
async fn differential_rejected_tool_batch_matches_flat() {
    let pair = differential_turn(
        vec![
            Response::sse(tool_stream(
                vec![
                    tool("p-a", "read", json!({"path":"a.txt"})),
                    tool("p-b", "read", json!({"path":"b.txt"})),
                ],
                "tool_calls",
                true,
            )),
            answer("Final."),
        ],
        "inspect",
        None,
    )
    .await;
    // Both engines run the quarantined RejectingToolHost: no effects, no
    // action rows, one truthful rejected receipt per call.
    let flat_events = pair.flat_events();
    let native_events = pair.native_events();
    assert!(!flat_events
        .iter()
        .any(|event| event.kind() == Some("action")));
    assert!(!native_events.iter().any(|event| event.kind == "action"));
    assert_eq!(
        flat_events
            .iter()
            .filter(|event| event.kind() == Some("tool_result"))
            .count(),
        2
    );
    assert_eq!(
        native_events
            .iter()
            .filter(|event| event.kind == "tool_result")
            .count(),
        2
    );
    pair.assert_reopen_projection_equal();
}

#[tokio::test]
async fn differential_steering_injection_matches_flat() {
    let pair = differential_turn(vec![answer("done")], "inspect", Some(steer_item())).await;
    let native_events = pair.native_events();
    let user = native_events
        .iter()
        .find(|event| event.kind == "user" && event.payload.get("steer") == Some(&json!(true)))
        .expect("steering user row");
    assert_eq!(user.payload["steer_qid"], json!("q-steer"));
    assert_eq!(user.payload["steer_revision"], json!(1));
    assert!(user.payload["steer_claim_id"].as_str().is_some());
    let steer_row = native_events
        .iter()
        .find(|event| event.kind == "steer")
        .expect("steer audit row");
    assert_eq!(steer_row.seq, user.seq + 1);
    assert_eq!(steer_row.payload["op"], json!("inject"));
    assert_eq!(
        steer_row.payload["claim_id"],
        user.payload["steer_claim_id"]
    );
    pair.assert_reopen_projection_equal();
}

// ---- cancellation terminal (design B T7) ----------------------------------

#[tokio::test]
async fn differential_cancellation_terminal_matches_flat() {
    let body = format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": "partial"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    );
    let responses = vec![Response::sse(body).pause_after_first_event(Duration::from_millis(250))];
    let flat_provider = ScriptedProvider::start(responses.clone()).await;
    let native_provider = ScriptedProvider::start(responses).await;
    let mut pair = pair(&flat_provider.url, &native_provider.url);
    let flat_cancellation = TurnCancellation::default();
    let native_cancellation = TurnCancellation::default();
    let flat_trigger = flat_cancellation.clone();
    let native_trigger = native_cancellation.clone();
    let Pair {
        flat,
        native,
        flat_home,
        native_home,
        workspace: _,
    } = &mut pair;
    let mut flat_frames = Vec::new();
    let mut native_frames = Vec::new();
    let flat_run = async {
        timeout(
            DEADLINE,
            flat.chat_events_cancellable("inspect", &flat_cancellation, |event| {
                flat_frames.push(event)
            }),
        )
        .await
        .expect("flat turn deadline")
    };
    let native_run = async {
        timeout(
            DEADLINE,
            native.chat_events_cancellable("inspect", &native_cancellation, |event| {
                native_frames.push(event)
            }),
        )
        .await
        .expect("native turn deadline")
    };
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(flat_trigger.cancel());
        assert!(native_trigger.cancel());
    };
    let (flat_result, native_result, ()) = tokio::join!(flat_run, native_run, cancel);
    flat_result.unwrap();
    native_result.unwrap();
    let _ = flat_provider.finish().await;
    let _ = native_provider.finish().await;

    let flat_events = Journal::open_existing(flat_home.path(), SID)
        .unwrap()
        .read_all()
        .unwrap();
    let native_events = NativeJournal::open_session(native_home.path(), SID)
        .unwrap()
        .events()
        .to_vec();
    assert_eq!(
        normalize_flat(&flat_events),
        normalize_native(&native_events)
    );
    assert_eq!(
        canonical_frames(flat_frames),
        canonical_frames(native_frames)
    );

    // Native terminal facts (contract B1/B2 unperturbed over the port).
    let cancelled = native_events
        .iter()
        .find(|event| event.kind == "provider_cancelled")
        .expect("provider_cancelled row");
    assert_eq!(cancelled.payload["stage"], json!("stream"));
    assert_eq!(
        cancelled.payload["outcome"],
        json!("cancelled_locally_remote_outcome_unknown")
    );
    let assistant = native_events
        .iter()
        .find(|event| event.kind == "assistant")
        .expect("partial salvage assistant");
    assert_eq!(assistant.payload["text"], json!("partial"));
    assert_eq!(assistant.payload["partial"], json!(true));
    assert_eq!(assistant.payload["interrupted"], json!(true));
    let terminal = native_events.last().unwrap();
    assert_eq!(terminal.kind, "turn_end");
    assert_eq!(terminal.payload["reason"], json!("interrupted"));
    assert_eq!(terminal.payload["status"], json!("cancelled"));
    assert_eq!(terminal.payload["preserved"], json!(["assistant_message"]));
    assert_eq!(terminal.payload["discarded"], json!([]));
}

// ---- policy refusals (design B T5 / design A N9-N10) ----------------------

#[tokio::test]
async fn pending_restore_intent_refuses_native_turn_before_any_provider_request() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    NativeJournal::create_session(home.path(), SID, meta_map(workspace.path())).unwrap();
    let path = journal_path(home.path());
    let before = std::fs::read(&path).unwrap();
    std::fs::write(
        home.path()
            .join("sessions")
            .join(SID)
            .join(".restore-intent.json"),
        b"{\"schema\":\"kepik.native.restore-intent/1\"}",
    )
    .unwrap();
    // Zero scripted responses: the turn must fail at the first journal emit,
    // before any provider request could be consumed.
    let provider = ScriptedProvider::start(vec![]).await;
    let mut engine = native_engine(home.path(), workspace.path(), &provider.url);
    let error = timeout(DEADLINE, engine.chat_events("inspect", |_| {}))
        .await
        .expect("turn deadline")
        .unwrap_err();
    // H2 typed surface: the storage io error propagates through the seam as
    // the typed journal variant; the pinned io kind and message text are
    // carried unchanged (the downcast_ref on Box<dyn Error> is gone).
    let EngineError::Journal { kind, source, .. } = &error else {
        panic!("storage io error must surface as the typed journal variant");
    };
    assert_eq!(
        *kind,
        Some(std::io::ErrorKind::WouldBlock),
        "storage io kind propagates unchanged through the seam"
    );
    assert!(source.contains("pending restore intent"));
    assert_eq!(provider.finish().await.len(), 0, "zero provider requests");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "journal byte-unchanged"
    );
}

#[tokio::test]
async fn native_turn_lease_composes_with_engine_appends() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal =
        NativeJournal::create_session(home.path(), SID, meta_map(workspace.path())).unwrap();
    let lease = journal.try_acquire_turn_lease().unwrap();
    // Second in-process handle refused by the registry.
    assert_eq!(
        journal.try_acquire_turn_lease().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let other_handle = NativeJournal::open_session(home.path(), SID).unwrap();
    assert!(other_handle.try_acquire_turn_lease().is_err());
    // Appends remain independently serialized under the held lease: the
    // engine (which does not acquire leases; the daemon owns that boundary)
    // completes a full turn.
    let provider = ScriptedProvider::start(vec![answer("under lease")]).await;
    let mut engine = native_engine(home.path(), workspace.path(), &provider.url);
    run_turn(&mut engine, "inspect").await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    drop(lease);
    let _released = journal.try_acquire_turn_lease().unwrap();
}

// ---- steering delivery facts (design B T6) --------------------------------

struct RecordingPort {
    queue: SteeringQueue,
    deliveries: Arc<Mutex<Vec<SteeringDelivery>>>,
}

impl SteeringClaimPort for RecordingPort {
    fn has_pending(&self) -> PortFuture<'_, bool> {
        self.queue.has_pending()
    }
    fn claim_next(&self, request: SeamClaimRequest) -> PortFuture<'_, Option<ClaimGrant>> {
        self.queue.claim_next(request)
    }
    fn claim_failed(&self, grant: ClaimGrant) -> PortFuture<'_, ()> {
        self.queue.claim_failed(grant)
    }
    fn delivered(&self, delivery: SteeringDelivery) -> PortFuture<'_, ()> {
        self.deliveries.lock().unwrap().push(delivery.clone());
        self.queue.delivered(delivery)
    }
}

#[tokio::test]
async fn steering_seam_delivers_with_native_user_row_sequence() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    NativeJournal::create_session(home.path(), SID, meta_map(workspace.path())).unwrap();
    let provider = ScriptedProvider::start(vec![answer("done")]).await;
    let deliveries = Arc::new(Mutex::new(Vec::new()));
    let queue = SteeringQueue::default();
    let port = RecordingPort {
        queue: queue.clone(),
        deliveries: deliveries.clone(),
    };
    let mut engine = Engine::new_native_with_workspace_and_steering(
        NativeJournal::open_session(home.path(), SID).unwrap(),
        workspace.path(),
        &provider.url,
        "",
        "test-model",
        queue.clone(),
    )
    .unwrap()
    .with_steering_port(Arc::new(port));
    queue.enqueue(steer_item()).unwrap();
    run_turn(&mut engine, "inspect").await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 1);

    let native = NativeJournal::open_session(home.path(), SID).unwrap();
    let events = native.events();
    let user = events
        .iter()
        .find(|event| event.kind == "user" && event.payload.get("steer") == Some(&json!(true)))
        .expect("steering user row");
    assert_eq!(user.payload["steer_qid"], json!("q-steer"));
    assert_eq!(user.payload["steer_revision"], json!(1));
    let claim_id = user.payload["steer_claim_id"].as_str().unwrap().to_owned();
    let steer_row = events.iter().find(|event| event.kind == "steer").unwrap();
    assert_eq!(steer_row.seq, user.seq + 1);
    assert_eq!(steer_row.payload["claim_id"], json!(claim_id));
    let recorded = deliveries.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].user_n, Some(user.seq));
    assert_eq!(recorded[0].seam, "A");
    assert_eq!(recorded[0].qid, "q-steer");
    assert_eq!(recorded[0].claim_id, claim_id);
    assert_eq!(recorded[0].revision, 1);
}

// ---- redaction parity (design B T8 / design A N8) --------------------------

#[tokio::test]
async fn redaction_boundary_is_identical_on_flat_and_native() {
    let prompt = "leak sk-abcdefghijklmnop1234 and [secret]hidden[/secret] end";
    let pair = differential_turn(vec![answer("ok")], prompt, None).await;
    let flat_user = pair
        .flat_events()
        .into_iter()
        .find(|event| event.kind() == Some("user"))
        .unwrap();
    let native_user = pair
        .native_events()
        .into_iter()
        .find(|event| event.kind == "user")
        .unwrap();
    let flat_text = flat_user.get("text").unwrap().as_str().unwrap();
    let native_text = native_user.payload["text"].as_str().unwrap();
    assert_eq!(flat_text, native_text, "one redaction boundary per writer");
    assert!(flat_text.contains(crate::storage::redaction::PATTERN_MARKER));
    assert!(flat_text.contains(crate::storage::redaction::SECRET_SPAN_MARKER));
    assert!(!flat_text.contains("sk-abcdefghijklmnop1234"));
    assert!(!flat_text.contains("[secret]"));
}

// ---- R2: live model view == journal == resumed (F.3 serving) --------------

/// A non-owning host (owns_receipts == false) that serves a user-marked secret
/// span. The engine's non-owning branches must apply the F.3 serving policy so
/// the live model view equals the journal/resumed view on BOTH backends.
struct SpanToolHost;

impl ToolHost for SpanToolHost {
    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
        Box::pin(async move {
            let envelope = ToolCallEnvelope::from_provider(call, "unknown");
            ToolResult::new(
                &envelope,
                ToolStatus::Succeeded,
                true,
                "before [secret]sk-LIVEPAYLOAD-abcdefghijklmnop[/secret] after".into(),
            )
        })
    }
}

#[tokio::test]
async fn r2_live_model_view_equals_resumed_on_both_backends() {
    let responses = vec![
        Response::sse(tool_stream(
            vec![tool("p-a", "read", json!({"path":"a.txt"}))],
            "tool_calls",
            true,
        )),
        answer("Final."),
    ];
    let flat_provider = ScriptedProvider::start(responses.clone()).await;
    let native_provider = ScriptedProvider::start(responses).await;
    let mut pair = pair(&flat_provider.url, &native_provider.url);
    pair.flat.tool_host = Box::new(SpanToolHost);
    pair.native.tool_host = Box::new(SpanToolHost);
    run_turn(&mut pair.flat, "inspect").await.0.unwrap();
    run_turn(&mut pair.native, "inspect").await.0.unwrap();
    let _ = flat_provider.finish().await;
    let _ = native_provider.finish().await;

    // The live model view removes the span and announces the modification.
    for engine in [&pair.flat, &pair.native] {
        let tool_message = engine
            .messages
            .iter()
            .find(|message| message.role == "tool")
            .expect("live tool message");
        assert!(tool_message
            .content
            .contains("[redacted:secret-marked-by-user]"));
        assert!(tool_message.content.contains("NOT byte-identical"));
        assert!(!tool_message
            .content
            .contains("sk-LIVEPAYLOAD-abcdefghijklmnop"));
        assert!(tool_message
            .content
            .starts_with("before [redacted:secret-marked-by-user] after"));
    }
    // One serving policy: flat and native live views are identical.
    assert_eq!(pair.flat.messages, pair.native.messages);

    // The journal carries the same served bytes on both backends ...
    let live_text = pair
        .flat
        .messages
        .iter()
        .find(|message| message.role == "tool")
        .unwrap()
        .content
        .clone();
    let flat_text = pair
        .flat_events()
        .into_iter()
        .find(|event| event.kind() == Some("tool_result"))
        .unwrap()
        .get("text")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let native_text = pair
        .native_events()
        .into_iter()
        .find(|event| event.kind == "tool_result")
        .unwrap()
        .payload["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(flat_text, live_text, "flat journal == live view");
    assert_eq!(native_text, live_text, "native journal == live view");

    // ... and reopening (the resumed projection) reproduces the live view.
    let flat_reopened = Engine::new_with_workspace_without_spine(
        pair.flat_home.path(),
        SID,
        pair.workspace.path(),
        "http://127.0.0.1:1",
        "",
        "test-model",
    )
    .unwrap();
    let native_reopened = native_engine(
        pair.native_home.path(),
        pair.workspace.path(),
        "http://127.0.0.1:1",
    );
    assert_eq!(
        flat_reopened.messages, pair.flat.messages,
        "flat live == resumed"
    );
    assert_eq!(
        native_reopened.messages, pair.native.messages,
        "native live == resumed"
    );
}

// ---- open turn: openable, not resumed (design A N7; execution deferred) ---

#[tokio::test]
async fn open_native_turn_is_openable_and_projectable_not_resumed() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let mut journal =
        NativeJournal::create_session(home.path(), SID, meta_map(workspace.path())).unwrap();
    journal
        .append(
            "turn_start",
            Map::from_iter([("turn_id".into(), json!("turn_open"))]),
        )
        .unwrap();
    journal
        .append(
            "user",
            Map::from_iter([
                ("text".into(), json!("unfinished")),
                ("turn_id".into(), json!("turn_open")),
            ]),
        )
        .unwrap();
    let path = journal_path(home.path());
    let before = std::fs::read(&path).unwrap();

    let opened = NativeJournal::open_session(home.path(), SID).unwrap();
    assert!(opened.turn_is_open());
    let engine = native_engine(home.path(), workspace.path(), "http://127.0.0.1:1");
    assert_eq!(engine.messages.len(), 1);
    assert_eq!(engine.messages[0].role, "user");
    assert_eq!(engine.messages[0].content, "unfinished");
    // Construction performs no writes: the open turn stays exactly as found.
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let mut recovery_journal = NativeJournal::open_session(home.path(), SID).unwrap();
    let summary = crate::recovery::recover_native_journal(&mut recovery_journal).unwrap();
    assert_eq!(
        summary.disposition,
        crate::recovery::RecoveryDisposition::Resumable
    );
    assert_eq!(summary.turn_id.as_deref(), Some("turn_open"));

    // Scope pin (SYN-18/ER-02, N3/M7): the seam exposes NO resume entry
    // point. A fresh chat is a NEW turn; it never continues the open one.
    let provider = ScriptedProvider::start(vec![answer("new turn")]).await;
    let mut engine = native_engine(home.path(), workspace.path(), &provider.url);
    run_turn(&mut engine, "fresh").await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    let events = NativeJournal::open_session(home.path(), SID)
        .unwrap()
        .events()
        .to_vec();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "turn_start")
            .count(),
        2
    );
    assert_eq!(events[2].payload["text"], json!("unfinished"));
    assert_eq!(events.last().unwrap().payload["reason"], json!("done"));
}
