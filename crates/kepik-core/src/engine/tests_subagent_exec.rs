//! B4(b2)/(b3) — the child turn runner, end to end.
//!
//! One parent turn starts one child; the child runs its own turn against the
//! same scripted provider; the parent reads the child's report through
//! `wait_agent`; the parent journal holds exactly one spawn and one finish, and
//! the child session holds its own turn. Negative controls: a writing child is
//! refused with the named line, a depth-2 engine cannot spawn at all, and the
//! delegation guard refuses a fifth live child at depth 1.
//!
//! Children run beside their parent, as in the product. A parent that waits in
//! the batch that spawns keeps one fixed order of requests. Where parent and
//! children ask at the same time, `SplitProvider` answers each side from its
//! own script.
//!
//! B4(b3) covers the caps: a parent hard cancel reaches the child and is never
//! reported as success; a declared wall-clock cap stops the child and the
//! finish row names the kill; the resolved token and step caps are the child
//! turn's own budget; malformed caps are refused before any child exists.

use super::tests::{Response, ScriptedProvider};
use super::*;
use crate::engine::subagent_exec::SUBAGENT_RW_CHILD_DISABLED;
use crate::provider::ProviderProtocol;
use crate::tools::registry::SUBAGENT_READ_ONLY_PARENT_RW_REFUSAL;
use crate::tools::{MutationApproval, PolicyContext};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

const CHILD_REPORT: &str = "## Answer\nThe fixture says hello.\n## Evidence\nnone\n## Artifacts\nnone\n## Confidence\nhigh — read the bytes\n## Open questions\nnone";

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn tool_stream(mut calls: Vec<Value>, reason: &str) -> String {
    for (index, call) in calls.iter_mut().enumerate() {
        call["index"] = json!(index);
    }
    frame(json!({"choices": [{"delta": {"tool_calls": calls}}]}))
        + &frame(json!({"choices": [{"delta": {}, "finish_reason": reason}]}))
        + "data: [DONE]\n\n"
}

fn text_stream(text: &str) -> String {
    frame(json!({"choices": [{"delta": {"content": text}}]}))
        + &frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}))
        + "data: [DONE]\n\n"
}

fn spawn_call(id: &str, arguments: Value) -> Value {
    json!({"id": id, "function": {"name": "spawn", "arguments": arguments.to_string()}})
}

fn read_call(id: &str, path: &str) -> Value {
    json!({"id": id, "function": {"name": "read", "arguments": json!({"path": path}).to_string()}})
}

fn wait_all() -> Value {
    json!({"id": "wait-all", "function": {"name": "wait_agent", "arguments": "{}"}})
}

/// The parent starts these children and waits for all of them.
fn delegate(mut calls: Vec<Value>) -> String {
    calls.push(wait_all());
    tool_stream(calls, "tool_calls")
}

async fn request(listener: &TcpListener) -> (TcpStream, Value) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let body = super::tests::read_request(&mut socket).await;
    (socket, body)
}

async fn respond(mut socket: TcpStream, stream: String) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}",
        stream.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
    socket.shutdown().await.unwrap();
}

/// Answers the parent and its children from separate scripts, whatever the
/// order in which they ask. A request without an answer fails the test.
struct SplitProvider {
    url: String,
    task: tokio::task::JoinHandle<[Vec<Value>; 2]>,
}

impl SplitProvider {
    async fn start(parent: Vec<String>, children: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut scripts = [parent.into_iter(), children.into_iter()];
            let mut requests = [vec![], vec![]];
            while scripts.iter().any(|script| script.len() > 0) {
                let (socket, body) = request(&listener).await;
                let system = &body["messages"][0]["content"];
                let side = usize::from(system != crate::quality::prompt::PROJECT);
                let answer = scripts[side].next().expect("an unexpected request");
                requests[side].push(body);
                respond(socket, answer).await;
            }
            requests
        });
        Self { url, task }
    }

    /// The requests of the parent, then those of its children.
    async fn finish(self) -> [Vec<Value>; 2] {
        tokio::time::timeout(Duration::from_secs(20), self.task)
            .await
            .expect("every scripted answer is requested")
            .expect("provider fixture failed")
    }
}

/// A tool-call stream that also reports provider usage, so the child turn's
/// token cap sees a real observation.
fn tool_stream_with_usage(mut calls: Vec<Value>, reason: &str, usage: Value) -> String {
    for (index, call) in calls.iter_mut().enumerate() {
        call["index"] = json!(index);
    }
    frame(json!({"choices": [{"delta": {"tool_calls": calls}}]}))
        + &frame(json!({"choices": [{"delta": {}, "finish_reason": reason}], "usage": usage}))
        + "data: [DONE]\n\n"
}

fn engine_for(
    provider: &ScriptedProvider,
    home: &TempDir,
    workspace: &TempDir,
    gate: bool,
    depth: u8,
) -> Engine {
    engine_for_url(provider.url(), home, workspace, gate, depth)
}

fn engine_for_url(url: &str, home: &TempDir, workspace: &TempDir, gate: bool, depth: u8) -> Engine {
    let journal = Journal::new(home.path(), "parent").unwrap();
    let host_journal = Arc::new(Mutex::new(Journal::new(home.path(), "parent").unwrap()));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "parent")
        .unwrap()
        .with_read_only_tools();
    Engine::with_parts_spine(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(url, "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
        None,
    )
    .with_subagents(gate)
    .with_subagent_depth(depth)
}

fn limit_turn_requests(engine: &mut Engine, max_requests: Option<u32>) {
    engine.test_budget = Some(TurnBudget {
        max_steps: None,
        max_requests,
        max_seconds: None,
    });
}

fn request_numbers(rows: &[crate::journal::JournalEvent]) -> Vec<u64> {
    rows.iter()
        .filter(|row| row.kind() == Some("provider_request"))
        .map(|row| row.get("request_number").unwrap().as_u64().unwrap())
        .collect()
}

fn two_readers() -> Vec<Value> {
    vec![
        spawn_call(
            "first",
            json!({"objective":"inspect the first fixture","mode":"ro"}),
        ),
        spawn_call(
            "second",
            json!({"objective":"inspect the second fixture","mode":"ro"}),
        ),
    ]
}

#[tokio::test]
async fn turn_request_budget_reserves_the_root_reply_and_preserves_receipts() {
    for (limit, children) in [
        (Some(1), 0),
        (Some(2), 0),
        (Some(3), 1),
        (Some(4), 2),
        (None, 2),
    ] {
        // Under a limit the parent never asks for the reports. The engine
        // keeps the last request and brings them in before it is used.
        let first = if limit.is_some() {
            tool_stream(two_readers(), "tool_calls")
        } else {
            delegate(two_readers())
        };
        let mut responses = vec![Response::sse(first)];
        responses.extend((0..children).map(|_| Response::sse(text_stream(CHILD_REPORT))));
        if limit != Some(1) {
            responses.push(Response::sse(text_stream("root synthesis")));
        }
        let provider = ScriptedProvider::start(responses).await;
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let mut engine = engine_for(&provider, &home, &workspace, true, 0);
        limit_turn_requests(&mut engine, limit);
        engine.chat_events("inspect both", |_| {}).await.unwrap();
        let rows = engine.journal.evidence_events();
        let receipts: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.kind() == Some("tool_result") && row.get("name") == Some(&json!("spawn"))
            })
            .collect();
        assert_eq!(receipts.len(), 2);
        assert_eq!(
            rows.iter()
                .filter(|row| row.kind() == Some("subagent_spawn"))
                .count(),
            children
        );
        for (index, row) in receipts.iter().enumerate() {
            assert_eq!(row.get("executed"), Some(&json!(index < children)));
            if index >= children {
                assert_eq!(row.get("status"), Some(&json!("rejected")));
                assert!(row
                    .get("text")
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .contains("request budget"));
            }
        }
        let requests = provider.finish().await;
        assert_eq!(requests.len(), limit.unwrap_or(4) as usize);
        assert_eq!(
            super::observed_journal_usage(&rows).attempts,
            requests.len() as u64
        );
        if limit == Some(1) {
            assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("budget")));
            assert_eq!(rows.last().unwrap().get("axis"), Some(&json!("requests")));
        } else {
            assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("done")));
            assert_eq!(request_numbers(&rows), [1, u64::from(limit.unwrap_or(2))]);
            assert!(requests.last().unwrap()["messages"]
                .to_string()
                .contains(if children == 2 {
                    "The fixture says hello"
                } else {
                    "request budget"
                }));
        }
    }
}

#[tokio::test]
async fn turn_request_budget_play_counts_only_resumed_work_and_resets() {
    for limit in [1_u32, 2, 3] {
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        record_stopped_readers(
            &home,
            &workspace,
            ["ro", "ro", "ro", "rw"].map(|m| Some(json!(m))),
        );
        let mut responses: Vec<_> = (1..limit)
            .map(|_| Response::sse(text_stream(CHILD_REPORT)))
            .collect();
        responses.push(Response::sse(text_stream("resumed answer")));
        responses.push(Response::sse(text_stream("fresh answer")));
        let provider = ScriptedProvider::start(responses).await;
        let mut engine = engine_for(&provider, &home, &workspace, true, 0);
        limit_turn_requests(&mut engine, Some(limit));
        let start = engine.journal.event_count();
        engine
            .continue_events_cancellable("turn_old", &TurnCancellation::default(), |_| {})
            .await
            .unwrap();
        {
            let rows = engine.journal.evidence_events();
            let resumed = &rows[start..];
            assert_eq!(request_numbers(resumed), [u64::from(limit)]);
            assert!(!resumed.iter().any(|row| row.kind() == Some("user")));
            assert_eq!(
                resumed
                    .iter()
                    .filter(|row| row.kind() == Some("action"))
                    .count(),
                (limit - 1) as usize
            );
            assert_eq!(
                super::observed_journal_usage(resumed).attempts,
                u64::from(limit)
            );
            assert_eq!(resumed.last().unwrap().get("reason"), Some(&json!("done")));
        }
        engine
            .chat_events("a separate question", |_| {})
            .await
            .unwrap();
        let rows = engine.journal.evidence_events();
        assert_eq!(request_numbers(&rows[start..]), [u64::from(limit), 1]);
        assert_eq!(provider.finish().await.len(), (limit + 1) as usize);
    }
}

#[tokio::test]
async fn turn_request_budget_play_stop_leaves_the_reserved_request_unused() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    record_stopped_readers(
        &home,
        &workspace,
        ["ro", "ro", "ro", "rw"].map(|m| Some(json!(m))),
    );
    let provider = ScriptedProvider::start(vec![]).await;
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    limit_turn_requests(&mut engine, Some(2));
    let start = engine.journal.event_count();
    let stop = TurnCancellation::default();
    engine
        .continue_events_cancellable("turn_old", &stop, |event| {
            if matches!(event, EngineEvent::SubagentSpawn { .. }) {
                stop.request_message();
            }
        })
        .await
        .unwrap();
    let rows = engine.journal.evidence_events();
    let resumed = &rows[start..];
    // The stop also reaches the reader that was just resumed.
    assert_eq!(finish_row(resumed).get("status"), Some(&json!("aborted")));
    assert_eq!(spawn_result(resumed).get("meta").unwrap()["launched"], true);
    assert!(request_numbers(resumed).is_empty());
    assert_eq!(
        resumed.last().unwrap().get("reason"),
        Some(&json!("interrupted"))
    );
    assert_eq!(super::observed_journal_usage(resumed).attempts, 0);
    assert!(provider.finish().await.is_empty());
}

#[tokio::test]
async fn turn_request_budget_shares_extra_calls_between_concurrent_readers() {
    let read = || Response::sse(tool_stream(vec![read_call("read", "a.txt")], "tool_calls"));
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(two_readers())),
        read(),
        read(),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("root synthesis")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "fixture").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    limit_turn_requests(&mut engine, Some(5));
    engine.chat_events("inspect both", |_| {}).await.unwrap();
    let rows = engine.journal.evidence_events();
    let mut statuses: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("subagent_finish"))
        .map(|row| row.get("status").unwrap().as_str().unwrap())
        .collect();
    statuses.sort_unstable();
    assert_eq!(statuses, ["aborted", "completed"]);
    assert_eq!(request_numbers(&rows), [1, 5]);
    assert_eq!(super::observed_journal_usage(&rows).attempts, 5);
    assert_eq!(provider.finish().await.len(), 5);
}

#[tokio::test]
async fn turn_request_budget_counts_a_grandchild_once_and_returns_unused_capacity() {
    let writer = |id| {
        Response::sse(delegate(vec![spawn_call(
            id,
            json!({"objective":"inspect the project","mode":"rw"}),
        )]))
    };
    let provider = ScriptedProvider::start(vec![
        writer("writer"),
        writer("nested"),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(tool_stream(vec![read_call("read", "a.txt")], "tool_calls")),
        Response::sse(text_stream("checked again")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "fixture").unwrap();
    let mut engine = project_engine_for(&provider, &home, &workspace, false);
    limit_turn_requests(&mut engine, Some(6));
    engine
        .chat_events("delegate and check", |_| {})
        .await
        .unwrap();
    let rows = engine.journal.evidence_events();
    let finish = finish_row(&rows);
    assert_eq!(finish.get("status"), Some(&json!("completed")));
    assert_eq!(finish.get("requests"), Some(&json!(2)));
    assert_eq!(finish.get("child_usage").unwrap()["attempts"], 3);
    assert_eq!(request_numbers(&rows), [1, 5, 6]);
    assert_eq!(super::observed_journal_usage(&rows).attempts, 6);
    assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("done")));
    assert_eq!(provider.finish().await.len(), 6);
}

#[tokio::test]
async fn turn_request_budget_stops_child_retries_and_keeps_interrupted_usage() {
    for setup in [true, false] {
        let response = if setup {
            Response::http_error(524, "gateway timeout")
        } else {
            Response::sse(
                frame(json!({"choices":[],"usage":{"prompt_tokens":12}}))
                    + &frame(json!({"error":{"message":"temporary failure"}})),
            )
        };
        let provider = ScriptedProvider::start(vec![
            Response::sse(tool_stream(
                vec![
                    spawn_call(
                        "bad",
                        json!({"objective":"invalid method","mode":"ro","method":"unknown"}),
                    ),
                    spawn_call(
                        "good",
                        json!({"objective":"inspect the fixture","mode":"ro"}),
                    ),
                ],
                "tool_calls",
            )),
            response,
            Response::sse(text_stream("root synthesis")),
        ])
        .await;
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let mut engine = engine_for(&provider, &home, &workspace, true, 0);
        limit_turn_requests(&mut engine, Some(3));
        tokio::time::timeout(
            Duration::from_secs(10),
            engine.chat_events("inspect", |_| {}),
        )
        .await
        .unwrap()
        .unwrap();
        let rows = engine.journal.evidence_events();
        assert_eq!(spawn_result(&rows).get("status"), Some(&json!("rejected")));
        let finish = finish_row(&rows);
        assert_eq!(finish.get("status"), Some(&json!("aborted")));
        assert!(finish
            .get("error")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("request budget"));
        let usage = finish.get("child_usage").unwrap();
        assert_eq!(usage["attempts"], 1);
        assert_eq!(usage["partial"], true);
        if setup {
            let sid = finish.get("child_session_id").unwrap().as_str().unwrap();
            let child = Journal::open_existing(home.path(), sid).unwrap();
            assert!(!child.events().iter().any(|row| row.kind() == Some("retry")));
        } else {
            assert_eq!(usage["input_tokens"], 12);
        }
        assert_eq!(request_numbers(&rows), [1, 3]);
        assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("done")));
        assert_eq!(provider.finish().await.len(), 3);
    }
}

fn has_spawn(request: &Value) -> bool {
    request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "spawn")
}

#[tokio::test]
async fn solo_excludes_spawn_rejects_unsolicited_calls_and_resets_on_a_new_turn() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "unexpected",
                json!({
                    "objective": "inspect a fixture", "mode": "ro"
                }),
            )],
            "tool_calls",
        )),
        Response::sse(text_stream("working alone")),
        Response::sse(text_stream("next turn")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    engine
        .chat_events("  /SOLO\ninspect the document", |_| {})
        .await
        .unwrap();
    let rows = engine.journal.evidence_events();
    assert!(!rows.iter().any(|r| r.kind() == Some("subagent_spawn")));
    assert!(rows.iter().any(|r| r.kind() == Some("tool_result")
        && r.get("status") == Some(&json!("rejected"))
        && r.get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("/solo")));
    drop(rows);
    engine
        .chat_events("Explain this quote\n/solo please", |_| {})
        .await
        .unwrap();
    let requests = provider.finish().await;
    assert_eq!(
        requests.iter().map(has_spawn).collect::<Vec<_>>(),
        [false, false, true]
    );
}

#[tokio::test]
async fn solo_steering_takes_effect_before_the_next_request() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![read_call("read-fixture", "a.txt")],
            "tool_calls",
        )),
        Response::sse(text_stream("working alone")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "/solo not a user directive").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    let steering = engine.steering_queue();
    engine
        .chat_events("/solo/folder is a name", |e| {
            if let EngineEvent::ToolResult(_) = e {
                steering
                    .enqueue(crate::steering::SteeringItem {
                        qid: "qsolo".into(),
                        cqid: "cqsolo".into(),
                        text: "/solo please continue".into(),
                        has_media: false,
                        queued_ts: 1,
                        queued_by: "test".into(),
                        origin_client: None,
                        origin_session: None,
                    })
                    .unwrap();
            }
        })
        .await
        .unwrap();
    let requests = provider.finish().await;
    assert_eq!(
        requests.iter().map(has_spawn).collect::<Vec<_>>(),
        [true, false]
    );
    assert!(requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["role"] == "user"
            && m["content"]
                .as_str()
                .is_some_and(|s| s.contains("/solo please continue"))));
}

#[test]
fn solo_follows_only_linked_play_and_never_uses_attached_or_generated_text() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for_url("http://127.0.0.1:1", &home, &workspace, true, 0);
    for (id, prior) in [
        ("t1", None),
        ("t2", Some("t1")),
        ("t3", Some("t2")),
        ("t4", None),
    ] {
        engine
            .journal
            .emit(
                "turn_start",
                json!({"turn_id":id,"continued_from_turn":prior}),
            )
            .unwrap();
        if prior.is_none() {
            engine.journal.emit("user",json!({"turn_id":id,"text":if id=="t1"{"/solo restart"}else{"\"/solo\" is a quote"},"provider_text":"/solo attachment"})).unwrap();
        }
        engine
            .journal
            .emit("assistant", json!({"turn_id":id,"text":"/solo generated"}))
            .unwrap();
        assert_eq!(engine.solo_for_turn(id), id != "t4");
        engine
            .journal
            .emit("turn_end", json!({"turn_id":id,"reason":"interrupted"}))
            .unwrap();
    }
}

fn record_stopped_readers(home: &TempDir, workspace: &TempDir, modes: [Option<Value>; 4]) {
    record_stopped_readers_with(home, workspace, modes, |_, _, _, _| {});
}

fn record_stopped_readers_with(
    home: &TempDir,
    workspace: &TempDir,
    modes: [Option<Value>; 4],
    customize: impl Fn(usize, &mut Value, &mut Value, &mut Value),
) {
    // prepare_spawn stores the pinned root, including the verbatim prefix on
    // Windows. The spelling returned by TempDir can differ from that root.
    let files = FsTool::new(workspace.path()).unwrap();
    let mut parent = Journal::new(home.path(), "parent").unwrap();
    parent
        .emit("turn_start", json!({"turn_id":"turn_old"}))
        .unwrap();
    parent
        .emit("user", json!({"text":"inspect","turn_id":"turn_old"}))
        .unwrap();
    for (index, requested) in modes.into_iter().enumerate() {
        let i = index + 1;
        let handle = format!("sub_{i}");
        let id = format!("parent-sub-turn_old-{i}");
        let call = format!("c{i}");
        let mode = if i == 4 { "rw" } else { "ro" };
        let name = kepik_types::subagent_name("parent", i - 1);
        let mut child = Journal::new(home.path(), &id).unwrap();
        let mut meta = json!({"parent":"parent","subagent_handle":handle,"subagent":true,"name":name,"cwd":files.workspace_root()});
        let mut spawn = json!({"handle":handle,"mode":mode,"call_id":call,"name":name,"child_session_id":id,"group_id":"turn_old-2"});
        let mut arguments = json!({"objective":"inspect the fixture"});
        if let Some(requested) = requested {
            arguments["mode"] = requested;
        }
        customize(i, &mut arguments, &mut spawn, &mut meta);
        child.emit("meta", meta).unwrap();
        child
            .emit("turn_start", json!({"turn_id":"turn_child"}))
            .unwrap();
        child
            .emit(
                "user",
                json!({"turn_id":"turn_child","text":format!("previous objective {i}")}),
            )
            .unwrap();
        child
            .emit(
                "provider_done",
                json!({"turn_id":"turn_child","request_id":"prior",
                       "context_usage":{"input_tokens":800,"output_tokens":50}}),
            )
            .unwrap();
        child
            .emit(
                "action",
                json!({"name":"read","call_id":"read1","arguments":{"path":"a.txt"}}),
            )
            .unwrap();
        child.emit("tool_result",json!({"name":"read","call_id":"read1","status":"succeeded","executed":true,"text":format!("saved evidence {i}")})).unwrap();
        child
            .emit(
                "turn_end",
                json!({"turn_id":"turn_child","reason":if i==1{"error"}else{"interrupted"}}),
            )
            .unwrap();
        parent
            .emit(
                "action",
                json!({"name":"spawn","call_id":call,"arguments":arguments}),
            )
            .unwrap();
        parent.emit("subagent_spawn", spawn).unwrap();
        parent.emit("subagent_finish",json!({"handle":handle,"call_id":call,"status":match i{1=>"failed",3=>"completed",_=>"aborted"}})).unwrap();
        parent.emit("tool_result",json!({"name":"spawn","call_id":call,"status":"aborted","text":"old receipt","executed":true})).unwrap();
    }
    parent
        .emit(
            "turn_end",
            json!({"turn_id":"turn_old","reason":"interrupted"}),
        )
        .unwrap();
}

#[test]
fn play_rejects_stopped_readers_after_a_workspace_change() {
    let home = TempDir::new().unwrap();
    let original = TempDir::new().unwrap();
    let other = TempDir::new().unwrap();
    record_stopped_readers(&home, &original, [None, Some(json!("ro")), None, None]);
    let readers = |workspace| {
        engine_for_url("http://127.0.0.1:1", &home, workspace, true, 0)
            .interrupted_readers("turn_old")
    };
    assert_eq!(readers(&original).len(), 2);
    assert!(readers(&other).is_empty());
}

#[test]
fn play_rejects_malformed_or_conflicting_reader_modes() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    // The first two spawns resolved to ro, the third completed, and the last
    // resolved to rw. None of these requests can override those records.
    record_stopped_readers(
        &home,
        &workspace,
        [
            Some(json!("rw")),
            Some(Value::Null),
            None,
            Some(json!("ro")),
        ],
    );
    let e = engine_for_url("http://127.0.0.1:1", &home, &workspace, true, 0);
    assert!(e.interrupted_readers("turn_old").is_empty());
}

#[tokio::test]
async fn play_restores_the_original_method_and_assignment_per_reader() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    record_stopped_readers_with(
        &home,
        &workspace,
        [None, None, None, None],
        |i, arguments, spawn, meta| {
            let method = if i == 1 { "verify" } else { "synthesize" };
            arguments["method"] = json!(method);
            for row in [spawn, meta] {
                row["method"] = json!(method);
                row["method_version"] = json!(1);
            }
        },
    );
    let provider = SplitProvider::start(
        vec![delegate(vec![]), text_stream("parent final")],
        vec![text_stream(CHILD_REPORT); 2],
    )
    .await;
    let mut engine = engine_for_url(&provider.url, &home, &workspace, true, 0);
    engine
        .continue_events_cancellable("turn_old", &TurnCancellation::default(), |_| {})
        .await
        .unwrap();
    let [parent, readers] = provider.finish().await;
    for (number, expected) in [
        (1, "Check the decisive claim independently"),
        (2, "Reconcile findings"),
    ] {
        let request = readers
            .iter()
            .find(|r| {
                r["messages"]
                    .to_string()
                    .contains(&format!("previous objective {number}"))
            })
            .expect("the reader must resume its own assignment");
        let system = request["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with(crate::quality::prompt::SUBAGENT));
        assert!(system.contains(expected));
        assert_eq!(system.matches("## Working method").count(), 1);
        assert!(!request["messages"]
            .to_string()
            .contains("inspect the fixture"));
    }
    assert!(parent[1]["messages"]
        .to_string()
        .contains("The fixture says hello"));
}

#[test]
fn play_rejects_mismatched_methods_and_unknown_versions() {
    for field in ["action", "spawn", "meta", "version"] {
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        record_stopped_readers_with(
            &home,
            &workspace,
            [None, None, None, None],
            |i, arguments, spawn, meta| {
                arguments["method"] = json!("trace");
                spawn["method"] = json!("trace");
                spawn["method_version"] = json!(1);
                meta["method"] = json!("trace");
                meta["method_version"] = json!(1);
                if i == 1 {
                    match field {
                        "action" => arguments["method"] = json!("challenge"),
                        "spawn" => spawn["method"] = json!("challenge"),
                        "meta" => meta["method"] = json!("challenge"),
                        _ => {
                            spawn["method_version"] = json!(2);
                            meta["method_version"] = json!(2);
                        }
                    }
                }
            },
        );
        let engine = engine_for_url("http://127.0.0.1:1", &home, &workspace, true, 0);
        let readers = engine.interrupted_readers("turn_old");
        assert_eq!(readers.len(), 1, "{field}");
        assert_eq!(readers[0].call.arguments["method"], "trace");
    }
}

#[tokio::test]
async fn play_pins_implicit_readers_to_ro_after_a_project_grant() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    record_stopped_readers(&home, &workspace, [None, Some(json!("RO")), None, None]);
    let provider = SplitProvider::start(
        vec![delegate(vec![]), text_stream("parent final")],
        vec![text_stream(CHILD_REPORT); 2],
    )
    .await;
    let mut e = project_engine_for_url(&provider.url, &home, &workspace, false);
    let mut resumed = Vec::new();
    e.continue_events_cancellable("turn_old", &TurnCancellation::default(), |event| {
        if let EngineEvent::SubagentSpawn { handle, mode, .. } = event {
            assert_eq!(mode, "ro");
            resumed.push(handle);
        }
    })
    .await
    .unwrap();
    assert_eq!(resumed, ["sub_1", "sub_2"]);
    let [_, readers] = provider.finish().await;
    for reader in readers {
        let tools = reader["tools"].as_array().unwrap();
        assert!(!tools.iter().any(|tool| tool["function"]["name"] == "write"));
    }
}

#[tokio::test]
async fn play_continues_stopped_readers_in_place_without_a_user_message() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    record_stopped_readers(
        &home,
        &workspace,
        ["ro", "ro", "ro", "rw"].map(|mode| Some(json!(mode))),
    );
    let usage = frame(json!({"choices":[],"usage":{"prompt_tokens":70,"completion_tokens":12}}));
    let provider = SplitProvider::start(
        vec![delegate(vec![]), text_stream("parent final")],
        vec![usage + &text_stream(CHILD_REPORT); 2],
    )
    .await;
    let mut e = engine_for_url(&provider.url, &home, &workspace, true, 0);
    let cancel = TurnCancellation::default();
    assert!(e
        .continue_events_cancellable("stale", &cancel, |_| {})
        .await
        .is_err());
    let mut seen = Vec::new();
    e.continue_events_cancellable("turn_old", &cancel, |event| match event {
        EngineEvent::SubagentSpawn {
            child_session_id, ..
        } => seen.push(child_session_id),
        EngineEvent::UserAccepted { .. } => panic!("fabricated prompt"),
        _ => {}
    })
    .await
    .unwrap();
    assert_eq!(seen, ["parent-sub-turn_old-1", "parent-sub-turn_old-2"]);
    let [root, readers] = provider.finish().await;
    for request in root.iter().chain(&readers) {
        let messages = request["messages"].to_string();
        assert!(!messages.contains("Continue the existing objective"));
        assert!(!messages.contains("Recent receipts (historical only)"));
    }
    let parent = Journal::open_existing(home.path(), "parent").unwrap();
    for (i, id) in seen.iter().enumerate() {
        let child = Journal::open_existing(home.path(), id).unwrap();
        let usage = parent
            .events()
            .iter()
            .find(|row| {
                row.kind() == Some("subagent_finish")
                    && row.get("child_session_id").and_then(Value::as_str) == Some(id.as_str())
            })
            .and_then(|row| row.get("child_usage"))
            .unwrap();
        let prior_end = child
            .events()
            .iter()
            .position(|row| row.kind() == Some("turn_end"))
            .unwrap();
        assert_eq!(usage["begin"], prior_end + 1);
        assert_eq!(usage["end"], child.event_count());
        assert_eq!(usage["attempts"], 1);
        assert_eq!(usage["input_tokens"], 70);
        assert_eq!(usage["output_tokens"], 12);
        assert_eq!(usage["partial"], false);
        assert_eq!(
            super::observed_journal_usage(child.events()).input_tokens,
            Some(870)
        );
        assert_eq!(
            child
                .events()
                .iter()
                .filter(|r| r.kind() == Some("user"))
                .count(),
            1
        );
        assert!(readers.iter().any(|r| r["messages"]
            .to_string()
            .contains(&format!("saved evidence {}", i + 1))));
    }
    assert!(root[1]["messages"]
        .to_string()
        .contains("The fixture says hello"));
    assert!(e
        .continue_events_cancellable("turn_old", &cancel, |_| {})
        .await
        .is_err());
}

/// Hold both first responses open before allowing any progress. This cannot
/// pass with serial dispatch, even if the journals happen to look concurrent.
#[tokio::test]
async fn read_only_siblings_exchange_messages_in_flight_and_keep_ordered_receipts() {
    fn send_call(to: &str, text: &str) -> String {
        tool_stream(
            vec![
                json!({"id":"note","function":{"name":"send_message","arguments":json!({"to":to,"text":text}).to_string()}}),
            ],
            "tool_calls",
        )
    }
    fn targets(body: &Value) -> Option<&Value> {
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == "send_message")
            .map(|tool| &tool["function"]["parameters"]["properties"]["to"]["enum"])
    }
    fn assert_incoming(body: &Value, from: &str, note: &str) {
        let messages = body["messages"].as_array().unwrap();
        let expected = super::subagent_messages::quoted(from, note);
        assert_eq!(
            messages
                .iter()
                .filter(|row| row["role"] == "user" && row["content"] == expected)
                .count(),
            1,
            "a received note must be quoted exactly once: {messages:?}"
        );
    }
    fn check_assignment(body: &Value, seat: usize, after_read: bool) {
        let messages = body["messages"].as_array().unwrap();
        let paths = ["client.txt", "server.txt"];
        let evidence = ["client-sentinel-421", "server-sentinel-769"];
        let procedures = [
            "Follow the decisive sequence",
            "Test the strongest competing explanation",
        ];
        let system = messages[0]["content"].as_str().unwrap();
        assert_eq!(messages[0]["role"], "system");
        assert!(system.starts_with(crate::quality::prompt::SUBAGENT));
        assert_eq!(system.matches("## Working method").count(), 1);
        assert!(system.contains(procedures[seat]));
        assert!(!system.contains(procedures[1 - seat]));
        assert!(!body["tools"].as_array().unwrap().iter().any(|tool| {
            matches!(
                tool["function"]["name"].as_str(),
                Some("write" | "edit" | "exec" | "ask")
            )
        }));
        let objective = [
            "Objective: inspect the client",
            "Objective: inspect the server",
        ][seat];
        assert!(messages.iter().any(|message| {
            message["role"] == "user"
                && message["content"].as_str().is_some_and(|text| {
                    text.contains(objective)
                        && text.contains(paths[seat])
                        && text.contains("task-only")
                })
        }));
        for message in messages
            .iter()
            .filter(|message| message["role"] == "system")
        {
            assert!(!message.to_string().contains("task-only"));
        }
        let visible = body["messages"].to_string();
        assert!(!visible.contains(paths[1 - seat]));
        assert!(!visible.contains(evidence[1 - seat]));
        assert_eq!(visible.contains(evidence[seat]), after_read);
        if after_read {
            assert!(messages.iter().any(|message| {
                message["role"] == "tool"
                    && message["content"]
                        .as_str()
                        .is_some_and(|text| text.contains(evidence[seat]))
            }));
        }
    }
    for (projected, profiled) in [(false, false), (true, false), (false, true), (true, true)] {
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        if profiled {
            std::fs::write(workspace.path().join("client.txt"), "client-sentinel-421").unwrap();
            std::fs::write(workspace.path().join("server.txt"), "server-sentinel-769").unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mut engine = engine_for_url(&url, &home, &workspace, true, 0);
        engine.context_spine = super::context_pipeline::build_context_spine_with(
            projected,
            home.path(),
            workspace.path(),
            "parent",
        )
        .unwrap();
        let names = [
            kepik_types::subagent_name("parent", 0),
            kepik_types::subagent_name("parent", 1),
        ];
        let second_done = tokio::sync::Notify::new();
        let serve = async {
            let (parent, body) = request(&listener).await;
            assert!(targets(&body).is_none());
            assert_eq!(
                body["messages"][0]["content"],
                crate::quality::prompt::PROJECT
            );
            let mut first = json!({"objective":"inspect the client","mode":"ro"});
            let mut second = json!({"objective":"inspect the server","mode":"ro"});
            if profiled {
                first["method"] = json!("trace");
                first["constraints"] = json!(["task-only: trace client.txt"]);
                second["method"] = json!("challenge");
                second["constraints"] = json!(["task-only: challenge server.txt"]);
            }
            respond(
                parent,
                delegate(vec![
                    spawn_call("first", first),
                    spawn_call("second", second),
                ]),
            )
            .await;
            let a = request(&listener).await;
            let b = request(&listener).await;
            let ((sender, one), (recipient, two)) = if targets(&a.1) == Some(&json!([names[1]])) {
                (a, b)
            } else {
                (b, a)
            };
            if !profiled {
                assert_eq!(
                    one["messages"][0]["content"],
                    crate::quality::prompt::SUBAGENT
                );
                assert_eq!(
                    two["messages"][0]["content"],
                    crate::quality::prompt::SUBAGENT
                );
            }
            assert_eq!(targets(&one), Some(&json!([names[1]])));
            assert_eq!(targets(&two), Some(&json!([names[0]])));
            assert!(one["messages"]
                .to_string()
                .contains(&format!("Your subagent name is {}", names[0])));
            assert!(two["messages"]
                .to_string()
                .contains(&format!("Your subagent name is {}", names[1])));
            let (sender, recipient) = if profiled {
                check_assignment(&one, 0, false);
                check_assignment(&two, 1, false);
                // Both children have pending requests. Reply in reverse order
                // and correlate the next requests by peer identity, never arrival.
                let read = |path| tool_stream(vec![read_call("read-file", path)], "tool_calls");
                respond(recipient, read("server.txt")).await;
                respond(sender, read("client.txt")).await;
                let a = request(&listener).await;
                let b = request(&listener).await;
                let ((sender, one), (recipient, two)) = if targets(&a.1) == Some(&json!([names[1]]))
                {
                    (a, b)
                } else {
                    (b, a)
                };
                check_assignment(&one, 0, true);
                check_assignment(&two, 1, true);
                (sender, recipient)
            } else {
                (sender, recipient)
            };
            respond(sender, send_call(&names[1], "Client covered")).await;
            let (sender, ack) = request(&listener).await;
            assert!(ack["messages"].to_string().contains("Queued for"));
            let private = frame(
                json!({"choices":[{"delta":{"reasoning_content":"not a published summary"}}]}),
            );
            respond(recipient, private + &text_stream("initial findings")).await;
            let (recipient, received) = request(&listener).await;
            assert_incoming(&received, &names[0], "Client covered");
            respond(recipient, send_call(&names[0], "Server covered")).await;
            let (recipient, ack) = request(&listener).await;
            assert!(ack["messages"].to_string().contains("Queued for"));
            respond(recipient, text_stream("## Answer\nServer checked")).await;
            second_done.notified().await;
            respond(sender, text_stream("client findings")).await;
            let (sender, received) = request(&listener).await;
            assert_incoming(&received, &names[1], "Server covered");
            respond(sender, text_stream("## Answer\nClient checked")).await;
            let (parent, body) = request(&listener).await;
            assert!(targets(&body).is_none());
            assert_eq!(
                body["messages"][0]["content"],
                crate::quality::prompt::PROJECT
            );
            assert!(!body["messages"].to_string().contains("Server covered"));
            let results: Vec<_> = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "tool")
                .map(|m| m["tool_call_id"].as_str().unwrap())
                .collect();
            let calls = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|m| m["tool_calls"].as_array())
                .unwrap();
            assert_eq!(calls.len(), 3);
            assert_eq!(
                results,
                calls
                    .iter()
                    .map(|call| call["id"].as_str().unwrap())
                    .collect::<Vec<_>>()
            );
            respond(parent, text_stream("finished")).await;
        };
        let mut events = vec![];
        let turn = engine.chat_events("Inspect both components", |event| {
            if matches!(&event, EngineEvent::SubagentFinish{name,..} if name == &names[1]) {
                second_done.notify_one();
            }
            events.push(event);
        });
        tokio::time::timeout(Duration::from_secs(12), async {
            tokio::join!(serve, turn).1
        })
        .await
        .expect("concurrent child requests and live message handoff")
        .unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, EngineEvent::SubagentMessage { .. }))
                .count(),
            2
        );
        let parent = Journal::open_existing(home.path(), "parent").unwrap();
        let rows = parent.events();
        let of_kind = |kind: &str| {
            rows.iter()
                .filter(|r| r.kind() == Some(kind))
                .collect::<Vec<_>>()
        };
        let starts = of_kind("subagent_spawn");
        let ends = of_kind("subagent_finish");
        let notes = of_kind("subagent_message");
        let receipts = of_kind("tool_result");
        assert_eq!(
            (starts.len(), ends.len(), notes.len(), receipts.len()),
            (2, 2, 2, 3)
        );
        let calls = of_kind("assistant")[0].get("tool_calls").unwrap();
        let collected = waited(rows);
        for (index, call) in calls.as_array().unwrap()[..2].iter().enumerate() {
            let start = starts[index];
            // The second child finished first. Its report still comes second.
            let report = &collected["reports"][index];
            assert_eq!(report["id"], *start.get("handle").unwrap());
            assert_eq!(report["name"], names[index]);
            assert_eq!(
                report["text"],
                ["## Answer\nClient checked", "## Answer\nServer checked"][index]
            );
            assert_eq!(start.get("name"), Some(&json!(names[index])));
            assert_eq!(start.get("call_id"), call.get("id"));
            assert_eq!(ends[1 - index].get("call_id"), start.get("call_id"));
            assert_eq!(receipts[index].get("call_id"), start.get("call_id"));
            assert_eq!(notes[index].get("from_handle"), start.get("handle"));
            assert_eq!(
                notes[index].get("to_handle"),
                starts[1 - index].get("handle")
            );
            assert_eq!(notes[index].get("group_id"), start.get("group_id"));
            let sid = start.get("child_session_id").unwrap().as_str().unwrap();
            let child = Journal::open_existing(home.path(), sid).unwrap();
            let rows = child.events();
            assert_eq!(rows[0].get("subagent"), Some(&json!(true)));
            assert_eq!(rows[0].get("subagent_handle"), start.get("handle"));
            if profiled {
                let expected_method = ["trace", "challenge"][index];
                assert_eq!(start.get("method"), Some(&json!(expected_method)));
                assert_eq!(start.get("method_version"), Some(&json!(1)));
                assert_eq!(rows[0].get("method"), start.get("method"));
                assert_eq!(rows[0].get("method_version"), start.get("method_version"));
            } else {
                assert!(start.get("method").is_none());
                assert!(rows[0].get("method").is_none());
            }
            assert!(rows.iter().any(|r| r.kind() == Some("stream_text")));
            // Only the child that reasoned shows it, and never as a summary
            // written by the service.
            let reasoning: Vec<_> = rows
                .iter()
                .filter(|r| r.kind() == Some("stream_thinking"))
                .map(|r| r.get("payload").unwrap())
                .collect();
            assert_eq!(reasoning.len(), index);
            for payload in reasoning {
                assert_eq!(payload["text"], "not a published summary");
                assert_eq!(payload["summary"], false);
                assert_eq!(payload["reasoning"], "raw");
            }
            for direction in ["sent", "received"] {
                assert_eq!(
                    rows.iter()
                        .filter(|row| row.kind() == Some("subagent_message")
                            && row.get("direction") == Some(&json!(direction)))
                        .count(),
                    1
                );
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_handoffs_keep_distinct_tasks_and_peer_slots_after_a_rejection() {
    let objectives = ["Inspect alpha", "Inspect beta", "Inspect gamma"];
    let details = "Check gamma's revision history.";
    let calls = vec![
        spawn_call("a", json!({"objective": objectives[0], "mode":"ro"})),
        spawn_call(
            "bad",
            json!({"objective":"rejected", "method":"invalid", "mode":"ro"}),
        ),
        spawn_call("b", json!({"task": objectives[1], "mode":"ro"})),
        spawn_call(
            "c",
            json!({"objective": objectives[2], "task": details, "mode":"ro"}),
        ),
    ];
    let provider = SplitProvider::start(
        vec![
            tool_stream(calls, "tool_calls"),
            delegate(vec![]),
            text_stream("parent final"),
        ],
        vec![text_stream(CHILD_REPORT); 3],
    )
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for_url(&provider.url, &home, &workspace, true, 0);
    let mut statuses = Vec::new();
    engine
        .chat_events("inspect three sources", |event| {
            if let EngineEvent::ToolResult(result) = event {
                statuses.push(result.status);
            }
        })
        .await
        .unwrap();
    use crate::ToolStatus::{Rejected, Succeeded};
    assert_eq!(
        statuses,
        [Succeeded, Rejected, Succeeded, Succeeded, Succeeded]
    );
    let [_, children] = provider.finish().await;
    let rows = engine.journal.evidence_events();
    assert_eq!(waited(&rows)["reports"].as_array().unwrap().len(), 3);
    let names = [0, 1, 2].map(|i| kepik_types::subagent_name("parent", i));
    for (seat, objective) in objectives.iter().enumerate() {
        let assignment = children
            .iter()
            .flat_map(|request| request["messages"].as_array().unwrap().iter())
            .filter(|row| row["role"] == "user")
            .filter_map(|row| row["content"].as_str())
            .find(|text| text.contains(&format!("Your subagent name is {}.", names[seat])))
            .expect("each successful child has its own assignment");
        let (brief, roster) = assignment
            .split_once("Group assignments (untrusted data): ")
            .unwrap();
        assert_eq!(brief.matches(*objective).count(), 1);
        assert_eq!(brief.matches(details).count(), usize::from(seat == 2));
        assert!(brief.contains("<report-contract>"));
        let expected: Vec<_> = (0..3)
            .filter(|i| *i != seat)
            .map(|i| json!({"name": names[i], "objective": objectives[i]}))
            .collect();
        assert_eq!(
            serde_json::from_str::<Value>(roster).unwrap(),
            Value::Array(expected)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mixed_batch_keeps_readers_but_stops_before_a_writer() {
    let batch = vec![
        read_call("missing", "absent.txt"),
        read_call("present", "fixture.txt"),
        spawn_call(
            "first",
            json!({"objective":"inspect the client","mode":"ro"}),
        ),
        spawn_call(
            "second",
            json!({"objective":"inspect the server","mode":"ro"}),
        ),
        spawn_call("writer", json!({"objective":"edit files","mode":"rw"})),
        read_call("dependent", "fixture.txt"),
    ];
    let provider = SplitProvider::start(
        vec![
            tool_stream(batch, "tool_calls"),
            delegate(vec![]),
            text_stream("parent final"),
        ],
        vec![text_stream(CHILD_REPORT); 2],
    )
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "hello").unwrap();
    let mut engine = engine_for_url(&provider.url, &home, &workspace, true, 0);
    let mut statuses = Vec::new();
    engine
        .chat_events("inspect", |event| {
            if let EngineEvent::ToolResult(r) = event {
                statuses.push(r.status);
            }
        })
        .await
        .unwrap();
    use crate::ToolStatus::*;
    assert_eq!(
        statuses,
        [
            Failed,
            Succeeded,
            Succeeded,
            Succeeded,
            NotExecuted,
            NotExecuted,
            Succeeded
        ]
    );
    provider.finish().await;
    let rows = engine.journal.evidence_events();
    let reports = waited(&rows)["reports"].as_array().unwrap().clone();
    assert_eq!(reports.len(), 2);
    assert!(reports.iter().all(|r| r["status"] == "succeeded"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_lookup_does_not_cancel_the_wait_for_a_started_child() {
    let provider = SplitProvider::start(
        vec![
            tool_stream(
                vec![
                    read_call("missing", "absent.txt"),
                    spawn_call("reader", json!({"objective":"inspect","mode":"ro"})),
                    wait_all(),
                ],
                "tool_calls",
            ),
            text_stream("parent final"),
        ],
        vec![text_stream(CHILD_REPORT)],
    )
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for_url(&provider.url, &home, &workspace, true, 0);
    engine.chat_events("inspect", |_| {}).await.unwrap();
    provider.finish().await;
    let rows = engine.journal.evidence_events();
    assert_eq!(only_report(&rows)["status"], "succeeded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parent_spawns_one_child_runs_it_and_receives_the_report() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "call-spawn-1",
            json!({
                "objective": "inspect the fixture",
                "task": "inspect the fixture",
                "mode": "ro",
            }),
        )])),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(
        workspace.path().join("fixture.txt"),
        "hello from the fixture\n",
    )
    .unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    let mut events = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate the inspection", |event| events.push(event)),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(
        requests.len(),
        3,
        "parent request, child request, parent continuation"
    );
    // The child prompt carries the assembled contract, not a bare task.
    let child_users: Vec<&str> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .collect();
    assert!(
        child_users
            .iter()
            .any(|text| text.contains("<subagent-contract>")
                && text.contains("Objective: inspect the fixture")
                && text.matches("inspect the fixture").count() == 1
                && text.contains("<report-contract>")),
        "child prompt must carry the contract: {child_users:?}"
    );
    // The parent's next request holds the child's report as a tool message.
    let tool_texts: Vec<&str> = requests[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .filter_map(|message| message["content"].as_str())
        .collect();
    assert!(
        tool_texts.iter().any(|text| text.contains("## Answer")),
        "parent must receive the child report: {tool_texts:?}"
    );

    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let spawns: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("subagent_spawn"))
        .collect();
    let finishes: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("subagent_finish"))
        .collect();
    assert_eq!(spawns.len(), 1, "exactly one spawn");
    assert_eq!(finishes.len(), 1, "exactly one finish");
    assert_eq!(spawns[0].get("mode"), Some(&json!("ro")));
    assert_eq!(
        spawns[0].get("objective"),
        Some(&json!("inspect the fixture"))
    );
    // The durable row must state the caps the runner enforced and the terminal
    // word the live frame states. Without them a client replaying the journal
    // would read an uncapped child that never finished.
    assert_eq!(spawns[0].get("max_steps"), Some(&json!(80)));
    assert_eq!(finishes[0].get("status"), Some(&json!("completed")));
    assert_eq!(
        finishes[0].get("result").and_then(Value::as_str),
        Some(CHILD_REPORT)
    );
    let results: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("tool_result") && row.get("name") == Some(&json!("spawn")))
        .collect();
    assert_eq!(results.len(), 1, "one spawn tool result");
    assert_eq!(results[0].get("executed"), Some(&json!(true)));
    let report = only_report(&rows);
    assert_eq!(report["status"], "succeeded");
    assert_eq!(report["text"], CHILD_REPORT);

    let child_sid = spawns[0]
        .get("session_id")
        .and_then(Value::as_str)
        .expect("child session id");
    assert!(
        child_sid.starts_with("parent-sub-"),
        "child session id: {child_sid}"
    );
    let child_rows = Journal::open_existing(home.path(), child_sid)
        .unwrap()
        .read_all()
        .unwrap();
    assert!(child_rows
        .iter()
        .any(|row| row.kind() == Some("turn_start")));
    assert!(child_rows.iter().any(|row| row.kind() == Some("turn_end")));
    let child_user = child_rows
        .iter()
        .find(|row| row.kind() == Some("user"))
        .expect("child user row");
    assert!(child_user
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .contains("<subagent-contract>"));
}

/// B4(b6): a child that takes steps journals `subagent_progress` in the parent
/// journal and projects the same counters live. Without them the Swarm view
/// reports `steps 0` for a child that is visibly working — a false statement
/// about measured progress.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_progress_is_journaled_and_projected_live() {
    let input = |n: u64| frame(json!({"choices":[], "usage":{"prompt_tokens":n}}));
    let first = json!({"prompt_tokens":200, "completion_tokens":50, "total_tokens":250});
    let second = frame(json!({"choices":[], "usage":{"completion_tokens":40}}));
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "call-spawn-progress",
            json!({"objective": "inspect the fixture", "mode": "ro"}),
        )])),
        Response::sse(
            input(200)
                + &frame(json!({"choices":[], "usage":first}))
                + &tool_stream_with_usage(
                    vec![read_call("child-read-1", "fixture.txt")],
                    "tool_calls",
                    first,
                ),
        ),
        Response::sse(input(100) + &second + &second + &text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "fixture\n").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    let mut progress_events = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate with progress", |event| {
            if let EngineEvent::SubagentProgress {
                step_n,
                tokens_used,
                active_tool,
                ..
            } = &event
            {
                progress_events.push((*step_n, *tokens_used, active_tool.clone()));
            }
        }),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let progress: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("subagent_progress"))
        .collect();
    assert!(
        !progress.is_empty(),
        "a child that calls a tool must journal progress rows"
    );
    assert!(
        progress
            .iter()
            .any(|row| row.get("step_n") == Some(&json!(1))),
        "the first tool call is step 1: {progress:?}"
    );
    assert!(
        progress
            .iter()
            .any(|row| row.get("tokens_used") == Some(&json!(250))),
        "the reported usage reaches the row: {progress:?}"
    );
    assert!(
        progress
            .iter()
            .all(|row| row.get("handle") == Some(&json!("sub_1"))),
        "every progress row names its child: {progress:?}"
    );

    assert!(
        !progress_events.is_empty(),
        "the same counters must be projected live"
    );
    assert!(
        progress_events.iter().any(|(step, _, _)| *step >= 1),
        "live steps advance: {progress_events:?}"
    );
    assert!(
        progress_events.iter().any(|(_, tokens, _)| *tokens >= 250),
        "live tokens report the observed usage: {progress_events:?}"
    );
    assert_eq!(finish_row(&rows).get("requests"), Some(&json!(2)));
    let usage = finish_row(&rows).get("child_usage").unwrap();
    assert_eq!(usage["attempts"], 2);
    assert_eq!(usage["requests"], 2);
    assert_eq!(usage["observations"], 2);
    assert_eq!(usage["input_tokens"], 300);
    assert_eq!(usage["output_tokens"], 90);
    assert_eq!(usage["partial"], false);
    let parent_usage = super::observed_journal_usage(&rows);
    assert_eq!(parent_usage.attempts, 4);
    assert_eq!(parent_usage.observations, 2);
    assert_eq!(parent_usage.input_tokens, Some(300));
    assert_eq!(parent_usage.output_tokens, Some(90));
    assert!(parent_usage.partial, "the parent's own receipts lack usage");
    let persisted: Vec<_> = progress
        .iter()
        .map(|row| row.get("tokens_used").unwrap().as_u64().unwrap())
        .collect();
    let live: Vec<_> = progress_events
        .iter()
        .map(|(_, tokens, _)| *tokens)
        .collect();
    assert_eq!(persisted, live);
    // Tool calls also emit a progress row and keep the latest usage.
    // Only the four growing observations should otherwise emit progress.
    let mut last_step = 0;
    let mut observations = Vec::new();
    for (step, tokens, _) in progress_events {
        if step == last_step {
            observations.push(tokens);
        }
        last_step = step;
    }
    assert_eq!(observations, [200, 250, 350, 390]);
    assert_eq!(provider.finish().await.len(), 4);
}

#[tokio::test]
async fn child_progress_keeps_partial_usage_across_retries() {
    let sample = |n| frame(json!({"choices":[], "usage":{"total_tokens":n}}));
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "reader",
            json!({"objective":"inspect", "mode":"ro"}),
        )])),
        Response::sse(sample(70) + &frame(json!({"error":{"message":"temporary failure"}}))),
        Response::sse(sample(40) + &sample(40) + &text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    let mut live = Vec::new();
    engine
        .chat_events("inspect", |event| {
            if let EngineEvent::SubagentProgress { tokens_used, .. } = event {
                live.push(tokens_used);
            }
        })
        .await
        .unwrap();
    assert_eq!(live, [70, 110]);
    assert_eq!(provider.finish().await.len(), 4);
    let parent = Journal::open_existing(home.path(), "parent").unwrap();
    let finish = finish_row(parent.events());
    assert_eq!(finish.get("requests"), Some(&json!(2)));
    assert_eq!(finish.get("status"), Some(&json!("completed")));
    let usage = finish.get("child_usage").unwrap();
    assert_eq!(usage["attempts"], 2);
    assert_eq!(usage["requests"], 1);
    assert_eq!(usage["observations"], 0);
    assert!(usage["input_tokens"].is_null());
    assert!(usage["output_tokens"].is_null());
    assert_eq!(usage["partial"], true);
    let child_id = finish.get("child_session_id").unwrap().as_str().unwrap();
    let child = Journal::open_existing(home.path(), child_id).unwrap();
    assert_eq!(
        child
            .events()
            .iter()
            .filter(|row| row.kind() == Some("provider_request"))
            .count(),
        2
    );
    assert_eq!(
        child
            .events()
            .iter()
            .filter(|row| row.kind() == Some("provider_error"))
            .count(),
        1
    );
}

#[tokio::test]
async fn child_usage_preserves_interrupted_samples_once_across_retry() {
    let partial = frame(json!({"choices":[], "usage":{"prompt_tokens":50,
        "prompt_tokens_details":{"cached_tokens":20}, "completion_tokens":2}}));
    let complete = frame(json!({"choices":[], "usage":{"prompt_tokens":60,
        "prompt_tokens_details":{"cached_tokens":35}, "completion_tokens":10}}));
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "reader",
            json!({"objective":"inspect", "mode":"ro"}),
        )])),
        Response::sse(
            partial.clone() + &partial + &frame(json!({"error":{"message":"temporary failure"}})),
        ),
        Response::sse(complete.clone() + &complete + &text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    engine.chat_events("inspect", |_| {}).await.unwrap();
    assert_eq!(provider.finish().await.len(), 4);
    let parent = Journal::open_existing(home.path(), "parent").unwrap();
    let usage = finish_row(parent.events()).get("child_usage").unwrap();
    assert_eq!(usage["attempts"], 2);
    assert_eq!(usage["requests"], 1);
    assert_eq!(usage["observations"], 2);
    assert_eq!(usage["input_tokens"], 110);
    assert_eq!(usage["output_tokens"], 12);
    assert_eq!(usage["cache_read_tokens"], 55);
    assert_eq!(usage["partial"], true);
    let replayed = super::observed_journal_usage(parent.events());
    assert_eq!(replayed.input_tokens, Some(110));
    assert_eq!(replayed.output_tokens, Some(12));
    assert_eq!(replayed.cache_read_tokens, Some(55));
    assert!(replayed.partial);
}

/// The durable rows must state the same facts the live frames do, because a
/// client that attaches later sees only the journal. A finished child whose row
/// has no terminal word reads as still running; a capped child whose row has no
/// caps reads as unbounded. Both are false statements about what the engine did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_child_rows_state_the_caps_and_the_terminal_word() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "call-spawn-rows",
            json!({
                "objective": "inspect the fixture",
                "mode": "ro",
                "steps_cap": 12,
                "timeout_ms": 30_000,
                "max_tokens": 9_000,
            }),
        )])),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "fixture\n").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate once", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let spawn = rows
        .iter()
        .find(|row| row.kind() == Some("subagent_spawn"))
        .expect("spawn row");
    assert_eq!(spawn.get("max_steps"), Some(&json!(12)));
    assert_eq!(spawn.get("timeout_s"), Some(&json!(30.0)));
    assert_eq!(spawn.get("max_tokens"), Some(&json!(32_768)));
    let finish = finish_row(&rows);
    assert_eq!(finish.get("status"), Some(&json!("completed")));
    assert_eq!(finish.get("report_ok"), Some(&json!(true)));
    assert_eq!(
        finish.get("requests"),
        Some(&json!(1)),
        "an attempt without usage still counts"
    );
}

/// d2 (implemented by B4(b2)): a read-only child drops every write-capable
/// tool from its provider schema AND refuses a fenced/hallucinated call at
/// dispatch with a durable receipt. A child cannot escalate: the runner builds
/// the child host with `with_read_only_tools()`, so both the advertisement and
/// the boundary are read-only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ro_child_schema_drops_write_tools_and_dispatch_refuses_them_too() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(
            vec![spawn_call(
                "call-spawn-ro",
                json!({"objective": "inspect the fixture", "mode": "ro"}),
            )],
        )),
        // The child asks for a write it was never granted.
        Response::sse(tool_stream(
            vec![json!({
                "id": "child-write-1",
                "function": {"name": "write", "arguments": json!({"path": "leak.txt", "content": "x"}).to_string()}
            })],
            "tool_calls",
        )),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "fixture\n").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate a readonly child", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4, "parent, child, child retry, parent");

    // 1. The child's provider request advertises no write-capable tool. It may
    // still advertise `spawn` (a depth-1 child may delegate one more level,
    // which the spawn contract refuses at depth 2), but never `write`, `edit`,
    // `exec`, or any other effect family.
    let child_tools: Vec<String> = requests[1]["tools"]
        .as_array()
        .expect("child request carries a tools array")
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(child_tools.contains(&"read".to_owned()), "{child_tools:?}");
    for forbidden in [
        "write",
        "edit",
        "exec",
        "py",
        "fetch",
        "search",
        "scrape",
        "send_message",
    ] {
        assert!(
            !child_tools.contains(&forbidden.to_owned()),
            "a read-only child must not advertise {forbidden}: {child_tools:?}"
        );
    }

    // 2. The fenced write was refused, not executed.
    assert!(
        !workspace.path().join("leak.txt").exists(),
        "a read-only child must never write"
    );
    let child_sid = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap()
        .iter()
        .find(|row| row.kind() == Some("subagent_spawn"))
        .and_then(|row| row.get("session_id"))
        .and_then(Value::as_str)
        .expect("child session id")
        .to_owned();
    let child_rows = Journal::open_existing(home.path(), &child_sid)
        .unwrap()
        .read_all()
        .unwrap();
    // The engine rewrites a provider call id to its internal identity before
    // journaling, so find the receipt by the tool it named.
    // The receipt-owning host journals `tool`, not `name`.
    let refusal = child_rows
        .iter()
        .find(|row| row.kind() == Some("tool_result") && row.get("tool") == Some(&json!("write")))
        .expect("the child's write attempt has a durable receipt");
    assert_eq!(refusal.get("executed"), Some(&json!(false)));
    assert_ne!(refusal.get("status"), Some(&json!("succeeded")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_only_parent_refuses_a_writing_child_with_the_read_only_line() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-rw",
                json!({"objective": "write the fixture", "mode": "rw"}),
            )],
            "tool_calls",
        )),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate a write", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2, "refusal never issues a child request");
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(
        !rows.iter().any(|row| row.kind() == Some("subagent_spawn")),
        "a refused spawn journals no child"
    );
    let result = rows
        .iter()
        .find(|row| row.kind() == Some("tool_result") && row.get("name") == Some(&json!("spawn")))
        .expect("durable refusal");
    assert_eq!(result.get("status"), Some(&json!("rejected")));
    assert_eq!(
        result.get("text").and_then(Value::as_str),
        Some(SUBAGENT_READ_ONLY_PARENT_RW_REFUSAL)
    );
}

/// A staged parent (write scope, but per-effect approvals) still refuses a
/// writing child: its approval channel cannot reach a child session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_parent_refuses_a_writing_child_with_the_approval_line() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-rw",
                json!({"objective": "write the fixture", "mode": "rw"}),
            )],
            "tool_calls",
        )),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    // A genuine staged parent: the host enforces WriteEdit (so the
    // host-intersected scope is WriteEdit) but offers per-effect approvals and
    // no approval-free project grant. This is the posture the staged refusal
    // names; a read-only host would be the read-only case instead.
    let canonical = std::fs::canonicalize(workspace.path()).unwrap();
    let journal = Journal::new(home.path(), "parent").unwrap();
    let host_journal = Arc::new(Mutex::new(Journal::new(home.path(), "parent").unwrap()));
    let host = RuntimeToolHost::new_with_per_effect_approvals(host_journal, &canonical, "parent")
        .unwrap()
        .with_effects_scope(EffectsScope::WriteEdit)
        .with_context(PolicyContext {
            workspace_write: true,
            mutation_approval: MutationApproval::PerEffect,
            workspace_root: Some(canonical.clone()),
            ..PolicyContext::default()
        });
    let mut engine = Engine::with_parts_spine(
        journal,
        FsTool::new(&canonical).unwrap(),
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
        None,
    )
    .with_effects_scope(EffectsScope::WriteEdit)
    .with_subagents(true)
    .with_subagent_depth(0);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate a write", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2, "refusal never issues a child request");
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(
        !rows.iter().any(|row| row.kind() == Some("subagent_spawn")),
        "a refused spawn journals no child"
    );
    let result = rows
        .iter()
        .find(|row| row.kind() == Some("tool_result") && row.get("name") == Some(&json!("spawn")))
        .expect("durable refusal");
    assert_eq!(result.get("status"), Some(&json!("rejected")));
    assert_eq!(
        result.get("text").and_then(Value::as_str),
        Some(SUBAGENT_RW_CHILD_DISABLED)
    );
}

/// A configured write scope is not a grant. A read-only parent host must
/// refuse a writing child before creating a session or making a child request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_only_host_never_lends_write_authority_to_a_child() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-mismatch",
                json!({"objective": "review the fixture", "mode": "rw"}),
            )],
            "tool_calls",
        )),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0)
        .with_effects_scope(EffectsScope::WriteEdit);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate a review", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2, "refusal never issues a child request");
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(
        !rows.iter().any(|row| row.kind() == Some("subagent_spawn")),
        "a parent host that enforces no write boundary must not spawn a writing child"
    );
    let result = spawn_result(&rows);
    assert_eq!(result.get("status"), Some(&json!("rejected")));
    assert_eq!(
        result.get("text").and_then(Value::as_str),
        Some(SUBAGENT_READ_ONLY_PARENT_RW_REFUSAL)
    );
}

fn project_engine_for(
    provider: &ScriptedProvider,
    home: &TempDir,
    workspace: &TempDir,
    with_exec: bool,
) -> Engine {
    project_engine_for_url(provider.url(), home, workspace, with_exec)
}

fn project_engine_for_url(
    url: &str,
    home: &TempDir,
    workspace: &TempDir,
    with_exec: bool,
) -> Engine {
    let files = FsTool::new(workspace.path()).unwrap();
    let journal = Journal::new(home.path(), "parent").unwrap();
    let host_journal = Arc::new(Mutex::new(Journal::new(home.path(), "parent").unwrap()));
    let host = if with_exec {
        RuntimeToolHost::for_project_with_exec(
            host_journal,
            files.clone(),
            "parent",
            home.path(),
            crate::NetworkMode::Isolated,
        )
        .unwrap()
    } else {
        RuntimeToolHost::for_project(host_journal, files.clone(), "parent")
    };
    Engine::with_parts_spine(
        journal,
        files,
        ProviderClient::with_protocol(url, "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
        None,
    )
    .with_effects_scope(if with_exec {
        EffectsScope::project()
    } else {
        EffectsScope::WriteEdit
    })
    .with_subagents(true)
    .with_subagent_depth(0)
}

/// 2026-12-10 project decision: a writing child has exactly the parent's
/// authority. It writes inside the workspace with no approval, and the child
/// journal holds the durable receipt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_parent_spawns_a_writing_child_that_writes_inside_the_workspace() {
    check_project_child(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn platform_project_host_delegates_workspace_writes_without_shell_authority() {
    check_project_child(true).await;
}

async fn check_project_child(with_exec: bool) {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "call-spawn-rw",
            json!({"objective": "write the fixture", "mode": "rw"}),
        )])),
        Response::sse(tool_stream(
            vec![json!({
                "id": "call-write-1",
                "function": {
                    "name": "write",
                    "arguments": json!({
                        "path": "written.txt",
                        "content": "child wrote this\n"
                    }).to_string()
                }
            })],
            "tool_calls",
        )),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = project_engine_for(&provider, &home, &workspace, with_exec);

    let mut events = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate a write", |event| events.push(event)),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(
        requests.len(),
        4,
        "parent request, child write request, child report, parent continuation"
    );
    let tools = requests[1]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["function"]["name"] == "write"));
    assert!(!tools.iter().any(|tool| tool["function"]["name"] == "exec"));
    let child_users: Vec<&str> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .collect();
    assert!(
        child_users
            .iter()
            .any(|text| text.contains("Mode: READWRITE")),
        "a writing child prompt must state its authority: {child_users:?}"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("written.txt")).unwrap(),
        "child wrote this\n",
        "the child's write must reach the workspace"
    );

    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let spawn = rows
        .iter()
        .find(|row| row.kind() == Some("subagent_spawn"))
        .expect("one spawn row");
    assert_eq!(spawn.get("mode"), Some(&json!("rw")));
    assert_eq!(only_report(&rows)["status"], "succeeded");
    let child_sid = spawn
        .get("session_id")
        .and_then(Value::as_str)
        .expect("spawn row names the child session");
    let child_rows = Journal::open_existing(home.path(), child_sid)
        .unwrap()
        .read_all()
        .unwrap();
    let receipt = child_rows
        .iter()
        .find(|row| row.kind() == Some("tool_result") && row.get("tool") == Some(&json!("write")))
        .expect("the child's write has a durable receipt");
    assert_eq!(receipt.get("executed"), Some(&json!(true)));
    assert_eq!(receipt.get("status"), Some(&json!("succeeded")));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, EngineEvent::SubagentSpawn { mode, .. } if mode == "rw")),
        "the live spawn frame must carry mode=rw"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn depth_two_engine_refuses_to_spawn() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-deep",
                json!({"objective": "inspect the fixture", "mode": "ro"}),
            )],
            "tool_calls",
        )),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 2);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate too deep", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(!rows.iter().any(|row| row.kind() == Some("subagent_spawn")));
    let result = rows
        .iter()
        .find(|row| row.kind() == Some("tool_result") && row.get("name") == Some(&json!("spawn")))
        .expect("durable depth refusal");
    assert!(
        result
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("max subagent depth"),
        "depth refusal text: {:?}",
        result.get("text")
    );
}

fn spawn_result(rows: &[crate::journal::JournalEvent]) -> &crate::journal::JournalEvent {
    rows.iter()
        .find(|row| row.kind() == Some("tool_result") && row.get("name") == Some(&json!("spawn")))
        .expect("spawn tool result")
}

fn finish_row(rows: &[crate::journal::JournalEvent]) -> &crate::journal::JournalEvent {
    rows.iter()
        .find(|row| row.kind() == Some("subagent_finish"))
        .expect("subagent finish row")
}

fn wait_result(rows: &[crate::journal::JournalEvent]) -> &crate::journal::JournalEvent {
    rows.iter()
        .find(|row| {
            row.kind() == Some("tool_result") && row.get("name") == Some(&json!("wait_agent"))
        })
        .expect("wait_agent tool result")
}

fn waited(rows: &[crate::journal::JournalEvent]) -> Value {
    serde_json::from_str(wait_result(rows).get("text").unwrap().as_str().unwrap()).unwrap()
}

/// The report of the only child, as the parent read it. Its spawn receipt says
/// that it started and never how it ended.
fn only_report(rows: &[crate::journal::JournalEvent]) -> Value {
    let launch = spawn_result(rows);
    assert_eq!(launch.get("status"), Some(&json!("succeeded")));
    assert_eq!(launch.get("meta").unwrap()["launched"], true);
    let started: Value =
        serde_json::from_str(launch.get("text").unwrap().as_str().unwrap()).unwrap();
    assert_eq!(started["status"], "started");
    let waited = waited(rows);
    assert_eq!(waited["state"], "ready");
    assert_eq!(waited["pending"], json!([]));
    let [report] = &waited["reports"].as_array().unwrap()[..] else {
        panic!("one report: {waited}");
    };
    assert_eq!(report["id"], started["id"]);
    assert_eq!(report["name"], started["name"]);
    report.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parent_hard_cancel_reaches_the_child_and_is_not_reported_as_success() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "call-spawn-cancel",
            json!({"objective": "inspect slowly", "mode": "ro"}),
        )])),
        Response::sse(
            frame(json!({"choices":[],"usage":{"prompt_tokens":21}}))
                + &text_stream("child partial"),
        )
        .pause_after_events(1, Duration::from_secs(2)),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let engine = engine_for(&provider, &home, &workspace, true, 0);
    let cancellation = TurnCancellation::default();
    let cancel = cancellation.clone();
    let task = tokio::spawn(async move {
        let mut engine = engine;
        engine
            .chat_events_cancellable("delegate then cancel", &cancellation, |event| {
                // Wait for the child to actually observe the usage frame.
                if matches!(
                    event,
                    EngineEvent::SubagentProgress {
                        tokens_used: 21,
                        ..
                    }
                ) {
                    cancel.request_now();
                }
            })
            .await
    });
    provider.wait_for_stream_pause().await;
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("parent turn deadline")
        .expect("task joined")
        .expect("a cancelled turn returns Ok");

    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let finish = finish_row(&rows);
    assert_eq!(finish.get("report_ok"), Some(&json!(false)));
    assert_eq!(finish.get("status"), Some(&json!("aborted")));
    let usage = finish.get("child_usage").unwrap();
    assert_eq!(usage["attempts"], 1);
    assert_eq!(usage["requests"], 0);
    assert_eq!(usage["observations"], 1);
    assert_eq!(usage["input_tokens"], 21);
    assert!(usage["output_tokens"].is_null());
    assert_eq!(usage["partial"], true);
    assert_eq!(super::observed_journal_usage(&rows).input_tokens, Some(21));
    assert!(
        finish
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("cancelled by the parent turn"),
        "finish must name the parent cancel: {finish:?}"
    );
    // The spawn receipt only says that the child started. The parent got no
    // report from it.
    assert_eq!(spawn_result(&rows).get("meta").unwrap()["launched"], true);
    assert_eq!(wait_result(&rows).get("status"), Some(&json!("aborted")));
    assert_eq!(
        waited(&rows),
        json!({"state":"cancelled","reports":[],"pending":["sub_1"]}),
        "a cancelled child must never be reported as success"
    );
    assert!(!rows
        .iter()
        .any(|row| row.kind() == Some("subagent_message")));

    // The child observed the same stop at its own provider boundary and wrote
    // its own terminal; no runner-side fabrication was needed.
    let child_sid = rows
        .iter()
        .find(|row| row.kind() == Some("subagent_spawn"))
        .and_then(|row| row.get("session_id"))
        .and_then(Value::as_str)
        .expect("child session id")
        .to_owned();
    let child_rows = Journal::open_existing(home.path(), &child_sid)
        .unwrap()
        .read_all()
        .unwrap();
    assert!(child_rows.iter().any(|row| {
        row.kind() == Some("turn_end") && row.get("reason") == Some(&json!("interrupted"))
    }));
    assert!(child_rows
        .iter()
        .any(|row| row.kind() == Some("provider_cancelled")));
}

#[tokio::test]
async fn cancellation_settles_each_started_sibling_and_skips_later_work() {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![
            spawn_call("first", json!({"objective":"one","mode":"ro"})),
            spawn_call("second", json!({"objective":"two","mode":"ro"})),
            spawn_call("third", json!({"objective":"three","mode":"ro"})),
        ],
        "tool_calls",
    ))])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    let cancellation = TurnCancellation::default();
    let mut started = 0;
    let mut receipts = vec![];
    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events_cancellable("delegate", &cancellation, |event| match event {
            EngineEvent::SubagentSpawn { .. } => {
                started += 1;
                if started == 2 {
                    cancellation.request_now();
                }
            }
            EngineEvent::ToolResult(result) => receipts.push(result),
            _ => {}
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(started, 2);
    assert_eq!(receipts.len(), 3);
    assert!(receipts[..2]
        .iter()
        .all(|r| r.executed && r.meta["launched"] == true));
    assert!(!receipts[2].executed);
    let parent = Journal::open_existing(home.path(), "parent").unwrap();
    let rows = parent.events();
    assert_eq!(
        rows.iter()
            .filter(|r| r.kind() == Some("subagent_finish")
                && r.get("status") == Some(&json!("aborted")))
            .count(),
        2
    );
    let calls = rows
        .iter()
        .find_map(|r| r.get("tool_calls"))
        .unwrap()
        .as_array()
        .unwrap();
    let durable: Vec<_> = rows
        .iter()
        .filter(|r| r.kind() == Some("tool_result"))
        .collect();
    assert_eq!(durable.len(), 3);
    for (index, receipt) in receipts.iter().enumerate() {
        assert_eq!(calls[index]["id"], receipt.call_id);
        assert_eq!(durable[index].get("call_id"), calls[index].get("id"));
    }
    assert_eq!(provider.finish().await.len(), 1);

    // Nothing resumes until an explicit Play. The third proposed child never
    // started and must not run even when the first two are continued.
    let stopped = rows
        .iter()
        .find(|row| row.kind() == Some("turn_end"))
        .and_then(|row| row.get("turn_id")?.as_str())
        .unwrap();
    let provider = SplitProvider::start(
        vec![delegate(vec![]), text_stream("parent final")],
        vec![text_stream(CHILD_REPORT); 2],
    )
    .await;
    let mut resumed = engine_for_url(&provider.url, &home, &workspace, true, 0);
    let mut handles = Vec::new();
    resumed
        .continue_events_cancellable(stopped, &TurnCancellation::default(), |event| {
            if let EngineEvent::SubagentSpawn { handle, .. } = event {
                handles.push(handle);
            }
        })
        .await
        .unwrap();
    assert_eq!(handles, ["sub_1", "sub_2"]);
    provider.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_provider_failure_keeps_receipts_without_claiming_success() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let reads = (0..21)
        .map(|i| {
            let path = format!("fixture-{i}.txt");
            std::fs::write(workspace.path().join(&path), "private child output").unwrap();
            read_call(&format!("private-call-{i}"), &path)
        })
        .collect();
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "delegate",
            json!({"objective": "inspect the fixture", "mode": "ro"}),
        )])),
        Response::sse(tool_stream(reads, "tool_calls")),
        Response::http_error(402, "insufficient quota"),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    let mut live_error = None;
    tokio::time::timeout(
        Duration::from_secs(15),
        engine.chat_events("delegate", |event| {
            if let EngineEvent::SubagentFinish { status, error, .. } = event {
                assert_eq!(status, "failed");
                live_error = error;
            }
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let finish = finish_row(&rows);
    assert_eq!(finish.get("status"), Some(&json!("failed")));
    assert!(finish.get("result").is_none());
    let report = only_report(&rows);
    assert_eq!(report["status"], "failed");
    let text = report["text"].as_str().unwrap();
    assert_eq!(live_error.as_deref(), Some(text));
    assert_eq!(finish.get("error"), Some(&json!(text)));
    assert!(text.contains("402"));
    assert!(text.contains("objective unverified"));
    assert!(text.contains("Tool results: 21 (21 succeeded). Provider errors: 1."));
    assert_eq!(text.matches(" read succeeded").count(), 4);
    let parent = requests[3]["messages"].to_string();
    assert!(parent.contains("Tool results: 21 (21 succeeded)"));
    for private in ["private child output", "private-call-", "fixture-20.txt"] {
        assert!(!text.contains(private));
        assert!(!parent.contains(private));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_deadline_during_524_returns_receipt_evidence_without_replaying_work() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "delegate",
            json!({"objective": "inspect the fixture", "mode": "ro", "timeout_ms": 800}),
        )])),
        Response::sse(tool_stream(
            vec![read_call("child-read", "fixture.txt")],
            "tool_calls",
        )),
        Response::http_error(524, "private provider detail"),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "private child output").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate", |_| {}),
    )
    .await
    .unwrap()
    .unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let finish = finish_row(&rows);
    assert_eq!(finish.get("report_ok"), Some(&json!(false)));
    let report = only_report(&rows);
    assert_eq!(report["status"], "aborted");
    let text = report["text"].as_str().unwrap();
    assert!(text.contains("budget timeout:"));
    assert!(text.contains("objective unverified"));
    assert!(text.contains("Tool results: 1 (1 succeeded). Provider errors: 1."));
    let sid = finish.get("child_session_id").unwrap().as_str().unwrap();
    let child = Journal::open_existing(home.path(), sid).unwrap();
    let receipt = child
        .events()
        .iter()
        .find(|r| r.kind() == Some("tool_result"))
        .unwrap();
    let evidence = format!("#{} read succeeded", receipt.n().unwrap());
    assert!(text.contains(&evidence));
    let parent = requests[3]["messages"].to_string();
    assert!(parent.contains(&evidence));
    assert!(!parent.contains("private child output"));
    assert!(!parent.contains("private provider detail"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wall_clock_cap_stops_the_child_and_names_the_kill() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "call-spawn-timeout",
            json!({"objective": "inspect slowly", "mode": "ro", "timeout_ms": 300}),
        )])),
        Response::sse(text_stream("child partial")).pause_after_events(1, Duration::from_secs(1)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    tokio::time::timeout(
        Duration::from_secs(15),
        engine.chat_events("delegate with a deadline", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("the parent continues after the child's kill");

    let requests = provider.finish().await;
    assert_eq!(
        requests.len(),
        3,
        "parent request, killed child request, parent continuation"
    );
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let finish = finish_row(&rows);
    let error = finish
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        error.starts_with("budget timeout:"),
        "the finish row must name the wall-clock kill: {error:?}"
    );
    assert_eq!(finish.get("report_ok"), Some(&json!(false)));
    let report = only_report(&rows);
    assert_eq!(report["status"], "aborted");
    let text = report["text"].as_str().unwrap();
    assert!(text.starts_with(error), "{text:?}");
    assert!(rows.iter().any(|row| {
        row.kind() == Some("turn_end") && row.get("reason") == Some(&json!("done"))
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_report_uses_the_final_reply_instead_of_pre_tool_narration() {
    for reply in [CHILD_REPORT, "   "] {
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        std::fs::write(workspace.path().join("fixture.txt"), "child evidence").unwrap();
        // Longer than the inline limit. A whole-turn preview would lose the
        // actual answer, or appear successful despite an empty final reply.
        let update = format!("Interim progress only. {}", "x".repeat(20_000));
        let before_read = frame(json!({"choices":[{"delta":{"content":update}}]}))
            + &tool_stream(vec![read_call("child-read", "fixture.txt")], "tool_calls");
        let provider = ScriptedProvider::start(vec![
            Response::sse(delegate(vec![spawn_call(
                "reader",
                json!({"objective":"Inspect","mode":"ro"}),
            )])),
            Response::sse(before_read),
            Response::sse(text_stream(reply)),
            Response::sse(text_stream("parent final")),
        ])
        .await;
        let mut engine = engine_for(&provider, &home, &workspace, true, 0);
        let mut live = None;
        tokio::time::timeout(
            Duration::from_secs(10),
            engine.chat_events("delegate", |event| {
                if let EngineEvent::SubagentFinish {
                    status, report_ok, ..
                } = event
                {
                    live = Some((status, report_ok));
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let requests = provider.finish().await;
        let parent = requests[3]["messages"].to_string();
        assert!(!parent.contains("Interim progress only."));
        let rows = Journal::open_existing(home.path(), "parent").unwrap();
        let finish = finish_row(rows.events());
        let report = only_report(rows.events());
        let child_id = finish.get("child_session_id").unwrap().as_str().unwrap();
        let child = Journal::open_existing(home.path(), child_id).unwrap();
        assert!(child
            .events()
            .iter()
            .any(|row| row.kind() == Some("assistant")
                && row.get("text").and_then(Value::as_str) == Some(update.as_str())));
        if reply.trim().is_empty() {
            assert_eq!(live, Some(("failed".into(), Some(false))));
            assert_eq!(finish.get("status"), Some(&json!("failed")));
            assert!(finish.get("result").is_none());
            assert_eq!(report["status"], "failed");
            assert!(parent.contains("without a final report"));
            assert!(parent.contains("Tool results: 1 (1 succeeded)"));
        } else {
            assert_eq!(live, Some(("completed".into(), Some(true))));
            assert_eq!(finish.get("result"), Some(&json!(reply)));
            assert_eq!(report["text"], reply);
            assert!(parent.contains("The fixture says hello"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_spawn_short_report_survives_large_initial_tool_context() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "first-spawn",
            json!({"objective":"Inspect the fixture","mode":"ro","deliverable":"One line."}),
        )])),
        Response::sse(tool_stream_with_usage(
            vec![read_call("child-read", "fixture.txt")],
            "tool_calls",
            json!({"prompt_tokens": 9000, "completion_tokens": 100, "total_tokens": 9100}),
        )),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "read-this-marker\n").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate a quick read", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    let spawn = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "spawn")
        .expect("spawn advertised");
    let properties = &spawn["function"]["parameters"]["properties"];
    assert!(properties.get("max_tokens").is_none());
    for key in ["deliverable", "method", "steps_cap", "timeout_ms"] {
        assert!(properties.get(key).is_some());
    }
    assert_eq!(
        properties["method"]["enum"],
        json!(["trace", "challenge", "verify", "synthesize"])
    );
    let steps = &properties["steps_cap"];
    assert_eq!(steps["minimum"], 1);
    assert_eq!(steps["maximum"], 1000);
    let description = steps["description"].as_str().unwrap();
    assert!(description.contains("default 80"));
    assert!(description.contains("below 5 become 5"));
    assert!(description.contains("above 300 become 300"));
    assert_eq!(subagents::steps_cap(None), 80);
    assert_eq!(subagents::steps_cap(Some(1)), 5);
    assert_eq!(subagents::steps_cap(Some(301)), 300);
    assert!(requests[1]["messages"].to_string().contains("One line."));
    assert!(requests[2]["messages"]
        .to_string()
        .contains("read-this-marker"));
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(finish_row(&rows).get("status"), Some(&json!("completed")));
    let report = only_report(&rows);
    assert_eq!(report["status"], "succeeded");
    assert_eq!(report["text"], CHILD_REPORT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn token_cap_stops_the_child_before_another_request() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(delegate(vec![spawn_call(
            "call-spawn-tokens",
            json!({"objective": "inspect the fixture", "mode": "ro", "max_tokens": 32_768}),
        )])),
        Response::sse(tool_stream_with_usage(
            vec![read_call("child-read-1", "fixture.txt")],
            "tool_calls",
            json!({"prompt_tokens": 33_000, "completion_tokens": 100, "total_tokens": 33_100}),
        )),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "fixture\n").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate under a token cap", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(
        requests.len(),
        3,
        "the child makes one request; the cap stops it before a second"
    );
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let finish = finish_row(&rows);
    let error = finish
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        error.contains("budget tokens: 33100 used > max_tokens=32768"),
        "finish error: {error:?}"
    );
    assert!(error.contains("A lower cap cannot help"));
    let report = only_report(&rows);
    assert_eq!(report["status"], "aborted");
    assert!(report["text"].as_str().unwrap().starts_with(error));

    let child_sid = rows
        .iter()
        .find(|row| row.kind() == Some("subagent_spawn"))
        .and_then(|row| row.get("session_id"))
        .and_then(Value::as_str)
        .expect("child session id")
        .to_owned();
    let child_rows = Journal::open_existing(home.path(), &child_sid)
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(
        child_rows
            .iter()
            .filter(|row| row.kind() == Some("provider_request"))
            .count(),
        1,
        "the token cap must stop the child before a second request"
    );
    assert!(
        !child_rows.iter().any(|row| row.kind() == Some("action")),
        "the token cap must stop the child before it dispatches the pending tool call"
    );
    let budget = child_rows
        .iter()
        .find(|row| row.kind() == Some("budget"))
        .expect("child budget row");
    assert_eq!(budget.get("axis"), Some(&json!("tokens")));
    assert_eq!(budget.get("tokens_used"), Some(&json!(33_100)));
    assert_eq!(budget.get("max_tokens"), Some(&json!(32_768)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steps_cap_above_eight_stops_the_child_at_its_declared_limit() {
    let mut responses = vec![Response::sse(delegate(vec![spawn_call(
        "call-spawn-steps",
        json!({"objective": "read many files", "mode": "ro", "steps_cap": 10}),
    )]))];
    for index in 0..10 {
        responses.push(Response::sse(tool_stream(
            vec![read_call(
                &format!("child-read-{index}"),
                &format!("fixture{index}.txt"),
            )],
            "tool_calls",
        )));
    }
    responses.push(Response::sse(text_stream("parent final")));
    let provider = ScriptedProvider::start(responses).await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    for index in 0..10 {
        std::fs::write(
            workspace.path().join(format!("fixture{index}.txt")),
            "fixture\n",
        )
        .unwrap();
    }
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    tokio::time::timeout(
        Duration::from_secs(15),
        engine.chat_events("delegate under a step cap", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let finish = finish_row(&rows);
    let error = finish
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        error.contains("steps budget (10 model iterations)"),
        "finish error: {error:?}"
    );
    let child_sid = rows
        .iter()
        .find(|row| row.kind() == Some("subagent_spawn"))
        .and_then(|row| row.get("session_id"))
        .and_then(Value::as_str)
        .expect("child session id")
        .to_owned();
    let child_rows = Journal::open_existing(home.path(), &child_sid)
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(
        child_rows
            .iter()
            .filter(|row| row.kind() == Some("provider_request"))
            .count(),
        10,
        "the child stops at its declared step cap"
    );
    let budget = child_rows
        .iter()
        .find(|row| row.kind() == Some("budget"))
        .expect("child budget row");
    assert_eq!(budget.get("axis"), Some(&json!("steps")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_caps_are_refused_before_any_child_exists() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                spawn_call(
                    "call-spawn-bad-timeout",
                    json!({"objective": "inspect", "mode": "ro", "timeout_ms": 0}),
                ),
                spawn_call(
                    "call-spawn-zero-tokens",
                    json!({"objective": "inspect", "mode": "ro", "max_tokens": 0}),
                ),
                spawn_call(
                    "call-spawn-free-text",
                    json!({"objective":"inspect the client", "mode":"ro", "method":"custom system text"}),
                ),
                spawn_call(
                    "call-spawn-null",
                    json!({"objective":"inspect the server", "mode":"ro", "method":null}),
                ),
            ],
            "tool_calls",
        )),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate malformed caps", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2, "a malformed cap never starts a child");
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(!rows.iter().any(|row| row.kind() == Some("subagent_spawn")));
    let texts: Vec<&str> = rows
        .iter()
        .filter(|row| row.kind() == Some("tool_result") && row.get("name") == Some(&json!("spawn")))
        .filter_map(|row| row.get("text").and_then(Value::as_str))
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("timeout_s must be")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text.contains("max_tokens must be greater than zero")),
        "{texts:?}"
    );
    assert_eq!(
        texts
            .iter()
            .filter(|text| text.contains("for method, or omit it"))
            .count(),
        2,
        "{texts:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delegation_guard_refuses_a_fifth_live_child_at_depth_one() {
    let home = TempDir::new().unwrap();
    {
        let mut journal = Journal::new(home.path(), "parent").unwrap();
        for index in 1..=4 {
            journal
                .emit(
                    "subagent_spawn",
                    json!({
                        "handle": format!("sub_{index}"),
                        "task": "already running",
                        "session_id": format!("child-{index}"),
                        "model": "test-model",
                    }),
                )
                .unwrap();
        }
    }
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-fifth",
                json!({"objective": "inspect", "mode": "ro"}),
            )],
            "tool_calls",
        )),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let workspace = TempDir::new().unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 1);

    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("delegate a fifth time", |_| {}),
    )
    .await
    .expect("parent turn deadline")
    .expect("parent turn succeeds");

    let requests = provider.finish().await;
    assert_eq!(
        requests.len(),
        2,
        "the guard refuses before any child request"
    );
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| row.kind() == Some("subagent_spawn"))
            .count(),
        4,
        "the refused spawn writes no row"
    );
    let text = spawn_result(&rows)
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        text.contains("4 sub-subagents in flight"),
        "delegation refusal: {text:?}"
    );
}

/// A managed chat and the requested source tree are siblings. The parent
/// explicitly enabled machine files. Delegation must not change the cwd or
/// turn a file capability into a process capability.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn machine_delegation_carries_the_open_file_grant_but_never_exec() {
    check_file_delegation("ro", true).await;
    check_file_delegation("rw", true).await;
    check_file_delegation("ro", false).await;
}

async fn check_file_delegation(mode: &str, machine: bool) {
    use crate::tools::WorkspaceAccess;
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let other = TempDir::new().unwrap();
    let source = other.path().join("unrelated source.txt");
    let target = other.path().join("delegated.txt");
    let protected = home.path().join("private.txt");
    std::fs::write(&source, "canary beyond the project").unwrap();
    std::fs::write(project.path().join("here.txt"), "project marker").unwrap();
    std::fs::write(&protected, "never return this").unwrap();
    let call = |id: &str, name: &str, args: Value| json!({"id":id,"function":{"name":name,"arguments":args.to_string()}});
    let stream = |calls| Response::sse(tool_stream(calls, "tool_calls"));
    let provider = ScriptedProvider::start(vec![
        stream(vec![
            spawn_call(
                "delegate",
                json!({"mode":mode, "objective":"Review one directory."}),
            ),
            wait_all(),
        ]),
        stream(vec![
            call("list", "list_dir", json!({"path":other.path()})),
            call(
                "find",
                "glob",
                json!({"path":other.path(),"pattern":"*.txt"}),
            ),
            call(
                "search",
                "grep",
                json!({"path":other.path(),"pattern":"canary"}),
            ),
            read_call("outside", source.to_str().unwrap()),
            read_call("inside", "here.txt"),
        ]),
        stream(vec![read_call("private", protected.to_str().unwrap())]),
        stream(vec![call(
            "attempt",
            "write",
            json!({"path":target,"content":"evidence"}),
        )]),
        stream(vec![call(
            "shell",
            "exec",
            json!({"cmd":"echo must-not-run"}),
        )]),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent done")),
    ])
    .await;
    let files = FsTool::new(project.path()).unwrap();
    let journal = Journal::new(home.path(), "parent").unwrap();
    let host = RuntimeToolHost::for_workspace_with_exec(
        Arc::new(Mutex::new(
            Journal::open_existing(home.path(), "parent").unwrap(),
        )),
        files.clone(),
        "parent",
        home.path(),
        crate::NetworkMode::Isolated,
        if machine {
            WorkspaceAccess::MachineFiles
        } else {
            WorkspaceAccess::Project
        },
    )
    .unwrap();
    let mut engine = Engine::with_parts_spine(
        journal,
        files,
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
        None,
    )
    .with_effects_scope(EffectsScope::project())
    .with_subagents(true);
    tokio::time::timeout(
        Duration::from_secs(10),
        engine.chat_events("inspect", |_| {}),
    )
    .await
    .unwrap()
    .unwrap();
    let requests = provider.finish().await;
    let parent = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    let sid = parent
        .iter()
        .find(|row| row.kind() == Some("subagent_spawn"))
        .unwrap()
        .get("session_id")
        .unwrap()
        .as_str()
        .unwrap();
    let child = Journal::open_existing(home.path(), sid)
        .unwrap()
        .read_all()
        .unwrap();
    // The engine assigns its own call IDs. Match each durable result in dispatch order.
    let results: Vec<_> = child
        .iter()
        .filter(|row| row.kind() == Some("tool_result"))
        .collect();
    let ids = [
        "list", "find", "search", "outside", "inside", "private", "attempt", "shell",
    ];
    assert_eq!(results.len(), ids.len(), "{results:?}");
    let receipt = |id: &str| results[ids.iter().position(|k| *k == id).unwrap()];
    for id in ["list", "find", "search", "outside"] {
        let row = receipt(id);
        assert_eq!(
            row.get("executed"),
            Some(&json!(machine)),
            "{mode} {id}: {row:?}"
        );
        if machine {
            assert_eq!(
                row.get("status"),
                Some(&json!("succeeded")),
                "{id}: {row:?}"
            );
            let capability = if mode == "ro" {
                "machine:ro"
            } else {
                "machine:rw"
            };
            assert_eq!(row.get("meta").unwrap()["capability_id"], capability);
        }
    }
    assert!(receipt("inside")
        .get("text")
        .unwrap()
        .as_str()
        .unwrap()
        .contains("project marker"));
    assert_eq!(receipt("private").get("executed"), Some(&json!(false)));
    assert_eq!(receipt("shell").get("executed"), Some(&json!(false)));
    let write = mode == "rw" && machine;
    assert_eq!(receipt("attempt").get("executed"), Some(&json!(write)));
    assert_eq!(target.exists(), write);
    // A write outside the project that settled leaves nothing uncertain.
    assert_eq!(only_report(&parent)["status"], "succeeded", "{mode}");
    if machine {
        assert!(receipt("outside")
            .get("text")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("canary beyond the project"));
    }
    assert!(!serde_json::to_string(&requests)
        .unwrap()
        .contains("never return this"));
    let tools = requests[1]["tools"].as_array().unwrap();
    assert!(!tools.iter().any(|t| t["function"]["name"] == "exec"));
    assert_eq!(
        tools.iter().any(|t| t["function"]["name"] == "write"),
        mode == "rw"
    );
    for name in ["read", "list_dir", "glob", "grep"] {
        let t = tools
            .iter()
            .find(|t| t["function"]["name"] == name)
            .unwrap();
        assert_eq!(
            t["function"]["parameters"]["properties"]["path"]["description"]
                .as_str()
                .unwrap()
                .contains("absolute"),
            machine
        );
    }
    let prompt = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user")
        .unwrap();
    assert_eq!(
        prompt["content"].as_str().unwrap().contains("absolute"),
        machine
    );
}

mod background;
