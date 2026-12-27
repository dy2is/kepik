//! B4(b2)/(b3) — the child turn runner, end to end.
//!
//! One parent turn spawns one child; the child runs its own turn against the
//! same scripted provider; the parent receives the child's report as the tool
//! result; the parent journal holds exactly one spawn and one finish, and the
//! child session holds its own turn. Negative controls: a writing child is
//! refused with the named line, a depth-2 engine cannot spawn at all, and the
//! delegation guard refuses a fifth live child at depth 1.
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

#[tokio::test]
async fn play_continues_stopped_readers_in_place_without_a_user_message() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let provider = ScriptedProvider::start(vec![
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let mut parent = Journal::new(home.path(), "parent").unwrap();
    parent
        .emit("turn_start", json!({"turn_id":"turn_old"}))
        .unwrap();
    parent
        .emit("user", json!({"text":"inspect","turn_id":"turn_old"}))
        .unwrap();
    for i in 1..=4 {
        let handle = format!("sub_{i}");
        let id = format!("parent-sub-turn_old-{i}");
        let call = format!("c{i}");
        let mode = if i == 4 { "rw" } else { "ro" };
        let name = kepik_types::subagent_name("parent", i - 1);
        let mut child = Journal::new(home.path(), &id).unwrap();
        child.emit("meta",json!({"parent":"parent","subagent_handle":handle,"subagent":true,"name":name,"cwd":workspace.path()})).unwrap();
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
        parent.emit("action",json!({"name":"spawn","call_id":call,"arguments":{"mode":mode,"objective":"inspect the fixture"}})).unwrap();
        parent.emit("subagent_spawn",json!({"handle":handle,"mode":mode,"call_id":call,"name":name,"child_session_id":id,"group_id":"turn_old-2"})).unwrap();
        parent.emit("subagent_finish",json!({"handle":handle,"call_id":call,"status":match i{1=>"failed",3=>"completed",_=>"aborted"}})).unwrap();
        parent.emit("tool_result",json!({"name":"spawn","call_id":call,"status":"aborted","text":"old receipt","executed":true})).unwrap();
    }
    parent
        .emit(
            "turn_end",
            json!({"turn_id":"turn_old","reason":"interrupted"}),
        )
        .unwrap();
    let mut e = engine_for(&provider, &home, &workspace, true, 0);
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
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    for request in &requests {
        let messages = request["messages"].to_string();
        assert!(!messages.contains("Continue the existing objective"));
        assert!(!messages.contains("Recent receipts (historical only)"));
    }
    for (i, id) in seen.iter().enumerate() {
        let child = Journal::open_existing(home.path(), id).unwrap();
        assert_eq!(
            child
                .events()
                .iter()
                .filter(|r| r.kind() == Some("user"))
                .count(),
            1
        );
        assert!(requests[..2].iter().any(|r| r["messages"]
            .to_string()
            .contains(&format!("saved evidence {}", i + 1))));
    }
    assert!(requests[2]["messages"]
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
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, TcpStream};
    async fn request(listener: &TcpListener) -> (TcpStream, Value) {
        let (mut socket, _) = listener.accept().await.unwrap();
        let body = super::tests::read_request(&mut socket).await;
        (socket, body)
    }
    async fn respond(mut socket: TcpStream, stream: String) {
        let response=format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}",stream.len());
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    }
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
    for projected in [false, true] {
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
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
            if projected {
                // Depth 0 composes the project prompt; the child runner below
                // reuses the same turn path with the never-ask variant.
                assert_eq!(
                    body["messages"][0]["content"],
                    crate::quality::prompt::PROJECT
                );
            }
            respond(
                parent,
                tool_stream(
                    vec![
                        spawn_call(
                            "first",
                            json!({"objective":"inspect the client","mode":"ro"}),
                        ),
                        spawn_call(
                            "second",
                            json!({"objective":"inspect the server","mode":"ro"}),
                        ),
                    ],
                    "tool_calls",
                ),
            )
            .await;
            let a = request(&listener).await;
            let b = request(&listener).await;
            let ((sender, one), (recipient, two)) = if targets(&a.1) == Some(&json!([names[1]])) {
                (a, b)
            } else {
                (b, a)
            };
            if projected {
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
            if projected {
                // Depth 0 composes the project prompt; the child runner below
                // reuses the same turn path with the never-ask variant.
                assert_eq!(
                    body["messages"][0]["content"],
                    crate::quality::prompt::PROJECT
                );
            }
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
            assert_eq!(calls.len(), 2);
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
            (2, 2, 2, 2)
        );
        let calls = of_kind("assistant")[0].get("tool_calls").unwrap();
        for (index, call) in calls.as_array().unwrap().iter().enumerate() {
            let start = starts[index];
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
            assert!(rows.iter().any(|r| r.kind() == Some("stream_text")));
            assert!(!rows.iter().any(|r| r.kind() == Some("stream_thinking")));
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
async fn mixed_batch_keeps_readers_but_stops_before_a_writer() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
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
            ],
            "tool_calls",
        )),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("parent final")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("fixture.txt"), "hello").unwrap();
    let mut engine = engine_for(&provider, &home, &workspace, true, 0);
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
            NotExecuted
        ]
    );
    assert_eq!(provider.finish().await.len(), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parent_spawns_one_child_runs_it_and_receives_the_report() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-1",
                json!({"objective": "inspect the fixture", "mode": "ro"}),
            )],
            "tool_calls",
        )),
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
                && text.contains("<report-contract>")),
        "child prompt must carry the contract: {child_users:?}"
    );
    // The parent's continuation sees the child's report as a tool message.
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
    assert_eq!(results[0].get("status"), Some(&json!("succeeded")));
    assert_eq!(results[0].get("executed"), Some(&json!(true)));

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
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-progress",
                json!({"objective": "inspect the fixture", "mode": "ro"}),
            )],
            "tool_calls",
        )),
        Response::sse(tool_stream_with_usage(
            vec![read_call("child-read-1", "fixture.txt")],
            "tool_calls",
            json!({"prompt_tokens": 200, "completion_tokens": 50, "total_tokens": 250}),
        )),
        Response::sse(text_stream(CHILD_REPORT)),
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
}

/// The durable rows must state the same facts the live frames do, because a
/// client that attaches later sees only the journal. A finished child whose row
/// has no terminal word reads as still running; a capped child whose row has no
/// caps reads as unbounded. Both are false statements about what the engine did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_child_rows_state_the_caps_and_the_terminal_word() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-rows",
                json!({
                    "objective": "inspect the fixture",
                    "mode": "ro",
                    "steps_cap": 12,
                    "timeout_ms": 30_000,
                    "max_tokens": 9_000,
                }),
            )],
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
}

/// d2 (implemented by B4(b2)): a read-only child drops every write-capable
/// tool from its provider schema AND refuses a fenced/hallucinated call at
/// dispatch with a durable receipt. A child cannot escalate: the runner builds
/// the child host with `with_read_only_tools()`, so both the advertisement and
/// the boundary are read-only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ro_child_schema_drops_write_tools_and_dispatch_refuses_them_too() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-ro",
                json!({"objective": "inspect the fixture", "mode": "ro"}),
            )],
            "tool_calls",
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
        ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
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
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-rw",
                json!({"objective": "write the fixture", "mode": "rw"}),
            )],
            "tool_calls",
        )),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parent_hard_cancel_reaches_the_child_and_is_not_reported_as_success() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-cancel",
                json!({"objective": "inspect slowly", "mode": "ro"}),
            )],
            "tool_calls",
        )),
        Response::sse(text_stream("child partial")).pause_after_events(1, Duration::from_secs(2)),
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
            .chat_events_cancellable("delegate then cancel", &cancellation, |_| {})
            .await
    });
    // Cancel an active child stream, even under heavy build or CI load.
    provider.wait_for_stream_pause().await;
    cancel.request_now();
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
    assert!(
        finish
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("cancelled by the parent turn"),
        "finish must name the parent cancel: {finish:?}"
    );
    let result = spawn_result(&rows);
    assert_eq!(result.get("status"), Some(&json!("aborted")));
    assert_eq!(result.get("error_kind"), Some(&json!("cancelled")));
    assert!(
        !rows.iter().any(|row| {
            row.kind() == Some("tool_result")
                && row.get("name") == Some(&json!("spawn"))
                && row.get("status") == Some(&json!("succeeded"))
        }),
        "a cancelled child must never be reported as success"
    );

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
        .all(|r| r.executed && r.status == crate::tools::ToolStatus::Aborted));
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
        Response::sse(tool_stream(
            vec![spawn_call(
                "delegate",
                json!({"objective": "inspect the fixture", "mode": "ro"}),
            )],
            "tool_calls",
        )),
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
    let result = spawn_result(&rows);
    assert_eq!(result.get("status"), Some(&json!("failed")));
    let text = result.get("text").unwrap().as_str().unwrap();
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
        Response::sse(tool_stream(
            vec![spawn_call(
                "delegate",
                json!({"objective": "inspect the fixture", "mode": "ro", "timeout_ms": 800}),
            )],
            "tool_calls",
        )),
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
    let result = spawn_result(&rows);
    assert_eq!(result.get("status"), Some(&json!("aborted")));
    assert_eq!(result.get("error_kind"), Some(&json!("timeout")));
    let text = result.get("text").unwrap().as_str().unwrap();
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
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-timeout",
                json!({"objective": "inspect slowly", "mode": "ro", "timeout_ms": 300}),
            )],
            "tool_calls",
        )),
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
    let result = spawn_result(&rows);
    assert_eq!(result.get("status"), Some(&json!("aborted")));
    assert_eq!(result.get("error_kind"), Some(&json!("timeout")));
    assert!(rows.iter().any(|row| {
        row.kind() == Some("turn_end") && row.get("reason") == Some(&json!("done"))
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_spawn_short_report_survives_large_initial_tool_context() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "first-spawn",
                json!({"objective":"Inspect the fixture","mode":"ro","deliverable":"One line."}),
            )],
            "tool_calls",
        )),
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
    for key in ["deliverable", "steps_cap", "timeout_ms"] {
        assert!(properties.get(key).is_some());
    }
    let steps = &properties["steps_cap"];
    assert_eq!(steps["minimum"], 1);
    assert_eq!(steps["maximum"], 1000);
    let description = steps["description"].as_str().unwrap();
    assert!(description.contains("below 5 become 5"));
    assert!(description.contains("above 120 become 120"));
    assert!(requests[1]["messages"].to_string().contains("One line."));
    assert!(requests[2]["messages"]
        .to_string()
        .contains("read-this-marker"));
    let rows = Journal::open_existing(home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(finish_row(&rows).get("status"), Some(&json!("completed")));
    assert_eq!(spawn_result(&rows).get("status"), Some(&json!("succeeded")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn token_cap_stops_the_child_before_another_request() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "call-spawn-tokens",
                json!({"objective": "inspect the fixture", "mode": "ro", "max_tokens": 32_768}),
            )],
            "tool_calls",
        )),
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
    let result = spawn_result(&rows);
    assert_eq!(result.get("status"), Some(&json!("aborted")));
    assert_eq!(result.get("error_kind"), Some(&json!("constraint")));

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
    let mut responses = vec![Response::sse(tool_stream(
        vec![spawn_call(
            "call-spawn-steps",
            json!({"objective": "read many files", "mode": "ro", "steps_cap": 10}),
        )],
        "tool_calls",
    ))];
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
        stream(vec![spawn_call(
            "delegate",
            json!({"mode":mode, "objective":"Review one directory."}),
        )]),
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
