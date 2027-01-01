//! Causal tests: the server withholds the slow response until the parent
//! has received a different report and performed independent work.
use super::*;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

async fn request(listener: &TcpListener) -> (TcpStream, Value) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let body = super::super::tests::read_request(&mut socket).await;
    (socket, body)
}

async fn respond(mut socket: TcpStream, stream: String) {
    let response=format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}",stream.len());
    socket.write_all(response.as_bytes()).await.unwrap();
    socket.shutdown().await.unwrap();
}

fn wait(id: &str, args: Value) -> Value {
    json!({"id":id,"function":{"name":"wait_agent","arguments":args.to_string()}})
}

fn receipts<'a>(body: &'a Value, name: &str) -> Vec<&'a Value> {
    let messages = body["messages"].as_array().unwrap();
    messages
        .iter()
        .filter_map(|m| m["tool_calls"].as_array())
        .flatten()
        .filter(|call| call["function"]["name"] == name)
        .map(|call| {
            messages
                .iter()
                .find(|row| row["role"] == "tool" && row["tool_call_id"] == call["id"])
                .expect("paired tool receipt")
        })
        .collect()
}

fn payload(row: &Value) -> Value {
    serde_json::from_str(row["content"].as_str().unwrap()).unwrap()
}

fn last_wait(body: &Value) -> Value {
    payload(receipts(body, "wait_agent").last().unwrap())
}

fn journal_id(rows: &[crate::journal::JournalEvent], provider_id: &str) -> Value {
    rows.iter()
        .filter_map(|r| r.get("tool_calls")?.as_array())
        .flatten()
        .find(|call| call["provider_id"] == provider_id)
        .unwrap()["id"]
        .clone()
}

async fn pair(listener: &TcpListener) -> ((TcpStream, Value), (TcpStream, Value)) {
    let a = request(listener).await;
    let b = request(listener).await;
    let parent =
        |body: &Value| body["messages"].as_array().unwrap().last().unwrap()["role"] == "tool";
    assert_ne!(
        parent(&a.1),
        parent(&b.1),
        "expected one parent and one child request before releasing the reader"
    );
    if parent(&a.1) {
        (a, b)
    } else {
        (b, a)
    }
}

fn project(url: &str, home: &TempDir, workspace: &TempDir) -> Engine {
    let files = FsTool::new(workspace.path()).unwrap();
    let host = RuntimeToolHost::for_project(
        Arc::new(Mutex::new(Journal::new(home.path(), "parent").unwrap())),
        files.clone(),
        "parent",
    );
    let host = match crate::tools::McpHub::from_kepik_home(home.path(), None) {
        Some(hub) => host.with_mcp_hub(hub),
        None => host,
    };
    Engine::with_parts_spine(
        Journal::new(home.path(), "parent").unwrap(),
        files,
        ProviderClient::with_protocol(url, "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
        None,
    )
    .with_effects_scope(EffectsScope::WriteEdit)
    .with_subagents(true)
}

async fn serve_lookup(listener: &TcpListener) {
    loop {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut length = None;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            if line.trim().is_empty() {
                break;
            }
            if let Some((header, value)) = line.split_once(':') {
                if header.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            } else {
                assert!(line.starts_with("POST /mcp "));
            }
        }
        let mut bytes = vec![0; length.unwrap()];
        reader.read_exact(&mut bytes).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let method = body["method"].as_str().unwrap();
        let data = match method {
            "initialize" => json!({"capabilities":{"tools":{}}}),
            "notifications/initialized" => json!({}),
            "tools/list" => {
                json!({"tools":[{"name":"lookup","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]})
            }
            "tools/call" => {
                assert_eq!(body["params"]["name"], "lookup");
                json!({"content":[{"type":"text","text":"lookup-proof-118"}]})
            }
            _ => panic!("unexpected method {method}"),
        };
        let response = json!({"jsonrpc":"2.0","id":body["id"],"result":data}).to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",response.len()).as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
        if method == "tools/call" {
            return;
        }
    }
}

#[tokio::test]
async fn blocked_reader_allows_parent_and_successive_reader_then_selective_wait() {
    for adjacent in [false, true] {
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        std::fs::write(workspace.path().join("parent.txt"), "parent-proof-729").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        std::fs::write(home.path().join("mcp.json"),json!({"mcpServers":{"docs":{"type":"streamable-http","url":format!("http://{}/mcp",mcp.local_addr().unwrap())}}}).to_string()).unwrap();
        let mut engine = project(
            &format!("http://{}", listener.local_addr().unwrap()),
            &home,
            &workspace,
        );
        let serve = async {
            let (socket, body) = request(&listener).await;
            assert!(body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "wait_agent"));
            let second = spawn_call("fast", json!({"objective":"inspect the client"}));
            let mut first = vec![spawn_call(
                "slow",
                json!({"objective":"inspect the server"}),
            )];
            if adjacent {
                first.push(second.clone());
            }
            first.push(read_call("parent_read", "parent.txt"));
            first.push(json!({"id":"lookup","function":{"name":"mcp_call","arguments":json!({"server":"docs","tool":"lookup","arguments":{}}).to_string()}}));
            respond(socket, tool_stream(first, "tool_calls")).await;
            serve_lookup(&mcp).await;
            let mut slow = None;
            let mut fast = None;
            let mut parent = None;
            while slow.is_none() || fast.is_none() || parent.is_none() {
                let (socket, body) = request(&listener).await;
                if body["messages"].as_array().unwrap().last().unwrap()["role"] == "tool" {
                    assert!(body.to_string().contains("lookup-proof-118"));
                    assert!(body.to_string().contains("parent-proof-729"));
                    let launches = receipts(&body, "spawn");
                    assert_eq!(payload(launches[0])["id"], "sub_1");
                    if !adjacent && launches.len() == 1 {
                        respond(socket, tool_stream(vec![second.clone()], "tool_calls")).await;
                    } else {
                        assert_eq!(payload(launches[1])["id"], "sub_2");
                        parent = Some(socket);
                    }
                } else {
                    assert!(!body["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["function"]["name"] == "write"));
                    let prompt = body["messages"].as_array().unwrap().last().unwrap()["content"]
                        .as_str()
                        .unwrap();
                    if prompt
                        .split("Group assignments")
                        .next()
                        .unwrap()
                        .contains("inspect the server")
                    {
                        slow = Some(socket);
                    } else {
                        fast = Some(socket);
                    }
                }
            }
            let explain =
                frame(json!({"choices":[{"delta":{"content":"Waiting for the client check."}}]}));
            respond(
                parent.unwrap(),
                explain + &tool_stream(vec![wait("selected", json!({"id":"sub_2"}))], "tool_calls"),
            )
            .await;
            respond(
                fast.unwrap(),
                text_stream(&CHILD_REPORT.replace("hello", "fast-proof")),
            )
            .await;
            let (parent, body) = request(&listener).await;
            let one = last_wait(&body);
            assert_eq!(one["reports"].as_array().unwrap().len(), 1);
            assert!(one["reports"][0]["text"]
                .as_str()
                .unwrap()
                .contains("fast-proof"));
            assert!(body.to_string().contains("Waiting for the client check."));
            respond(
                parent,
                tool_stream(
                    vec![wait(
                        "bounded",
                        json!({"ids":["sub_2","sub_1"],"timeout_ms":20}),
                    )],
                    "tool_calls",
                ),
            )
            .await;
            let (parent, body) = request(&listener).await;
            let pending = last_wait(&body);
            assert_eq!(pending["state"], "timeout");
            assert_eq!(pending["pending"], json!(["sub_1"]));
            assert_eq!(pending["reports"][0]["id"], "sub_2");
            respond(
                parent,
                tool_stream(vec![wait("all", json!({}))], "tool_calls"),
            )
            .await;
            respond(
                slow.unwrap(),
                text_stream(&CHILD_REPORT.replace("hello", "slow-proof")),
            )
            .await;
            let (parent, body) = request(&listener).await;
            let all = last_wait(&body);
            // Without ids only what the parent has not read yet comes back.
            assert_eq!(all["reports"].as_array().unwrap().len(), 1);
            assert_eq!(all["reports"][0]["id"], "sub_1");
            assert_eq!(
                all["reports"][0]["name"],
                payload(receipts(&body, "spawn")[0])["name"]
            );
            assert!(all.to_string().contains("slow-proof"));
            respond(parent, text_stream("both reports checked")).await;
        };
        let mut events = vec![];
        tokio::time::timeout(Duration::from_secs(10), async {
            let ((), done) = tokio::join!(
                serve,
                engine.chat_events("inspect both", |event| events.push(event))
            );
            done.unwrap();
        })
        .await
        .expect("parent or sibling blocked on slow reader");
        let rows = engine.journal.evidence_events();
        assert_eq!(
            rows.iter()
                .filter(
                    |r| r.kind() == Some("subagent_spawn") && r.get("mode") == Some(&json!("ro"))
                )
                .count(),
            2
        );
        let finishes = rows
            .iter()
            .filter(|r| r.kind() == Some("subagent_finish"))
            .map(|r| r.get("handle").unwrap().as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(finishes, ["sub_2", "sub_1"]);
        assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("done")));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, EngineEvent::SubagentFinish { .. }))
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn cancel_wait_settles_blocked_reader_and_does_not_dispatch_tail() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut engine = project(
        &format!("http://{}", listener.local_addr().unwrap()),
        &home,
        &workspace,
    );
    let cancel = TurnCancellation::default();
    let serve = async {
        let (socket, _) = request(&listener).await;
        respond(
            socket,
            tool_stream(
                vec![spawn_call("slow", json!({"objective":"inspect"}))],
                "tool_calls",
            ),
        )
        .await;
        let ((parent, _), (slow, _)) = pair(&listener).await;
        respond(
            parent,
            tool_stream(
                vec![wait("pending", json!({})), read_call("tail", "no.txt")],
                "tool_calls",
            ),
        )
        .await;
        cancel.now_cancelled().await;
        slow
    };
    let mut events = vec![];
    let run = engine.chat_events_cancellable("inspect", &cancel, |event| {
        if matches!(&event,EngineEvent::ToolCall{name,..} if name=="wait_agent") {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                tokio::task::yield_now().await;
                cancel.request_now();
            });
        }
        events.push(event);
    });
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_socket, done) = tokio::join!(serve, run);
        done.unwrap();
    })
    .await
    .unwrap();
    let rows = engine.journal.evidence_events();
    assert_eq!(finish_row(&rows).get("status"), Some(&json!("aborted")));
    let last = rows.last().unwrap();
    assert_eq!(last.kind(), Some("turn_end"));
    let stopped = last.get("turn_id").unwrap().as_str().unwrap();
    assert_eq!(engine.interrupted_readers(stopped).len(), 1);
    for (id, status) in [
        ("slow", "succeeded"),
        ("pending", "aborted"),
        ("tail", "not_executed"),
    ] {
        assert_eq!(
            rows.iter()
                .filter(|r| r.kind() == Some("tool_result")
                    && r.get("call_id") == Some(&journal_id(&rows, id))
                    && r.get("status") == Some(&json!(status)))
                .count(),
            1
        );
    }
    assert!(
        events
            .iter()
            .position(|e| matches!(e, EngineEvent::SubagentFinish { .. }))
            .unwrap()
            < events
                .iter()
                .position(|e| matches!(e, EngineEvent::TurnEnded { .. }))
                .unwrap()
    );
    let stopped = stopped.to_owned();
    let original = finish_row(&rows).get("child_session_id").unwrap().clone();
    drop(rows);
    let play = async {
        let ((parent, body), (child, _)) = pair(&listener).await;
        assert!(body["messages"].to_string().contains("sub_1"));
        respond(
            parent,
            tool_stream(vec![wait("resumed", json!({"id":"sub_1"}))], "tool_calls"),
        )
        .await;
        respond(child, text_stream(CHILD_REPORT)).await;
        let (parent, body) = request(&listener).await;
        assert_eq!(last_wait(&body)["reports"][0]["status"], "succeeded");
        respond(parent, text_stream("resumed once")).await;
    };
    let resume = TurnCancellation::default();
    tokio::time::timeout(Duration::from_secs(8), async {
        let ((), done) = tokio::join!(
            play,
            engine.continue_events_cancellable(&stopped, &resume, |event| {
                assert!(!matches!(event, EngineEvent::UserAccepted { .. }));
            })
        );
        done.unwrap();
    })
    .await
    .unwrap();
    let rows = engine.journal.evidence_events();
    assert_eq!(
        rows.iter()
            .filter(|r| r.kind() == Some("subagent_finish")
                && r.get("child_session_id") == Some(&original))
            .count(),
        2
    );
    assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("done")));
}

#[tokio::test]
async fn shared_limit_reserves_synthesis_and_collects_unclaimed_reports() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![spawn_call(
                "reader",
                json!({"objective":"inspect the fixture"}),
            )],
            "tool_calls",
        )),
        Response::sse(text_stream(CHILD_REPORT)),
        Response::sse(text_stream("synthesis")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = project(provider.url(), &home, &workspace);
    limit_turn_requests(&mut engine, Some(3));
    engine.chat_events("inspect", |_| {}).await.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    assert!(requests[2].to_string().contains("fixture says hello"));
    let rows = engine.journal.evidence_events();
    assert_eq!(request_numbers(&rows), [1, 3]);
    assert_eq!(super::super::observed_journal_usage(&rows).attempts, 3);
    assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("done")));
}

fn write_call(id: &str, path: &str) -> Value {
    json!({"id":id,"function":{"name":"write","arguments":json!({"path":path,"content":"new"}).to_string()}})
}

fn note(text: &str) -> crate::steering::SteeringItem {
    crate::steering::SteeringItem {
        qid: "q1".into(),
        cqid: "cq1".into(),
        text: text.into(),
        has_media: false,
        queued_ts: 1,
        queued_by: "test".into(),
        origin_client: None,
        origin_session: None,
    }
}

async fn finish_within<A, B>(serve: A, run: B) -> B::Output
where
    A: std::future::Future<Output = ()>,
    B: std::future::Future,
{
    tokio::time::timeout(Duration::from_secs(12), async {
        tokio::join!(serve, run).1
    })
    .await
    .expect("the parent or a child is blocked")
}

struct Scene {
    home: TempDir,
    workspace: TempDir,
    listener: TcpListener,
}

impl Scene {
    async fn new() -> Self {
        Self {
            home: TempDir::new().unwrap(),
            workspace: TempDir::new().unwrap(),
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        }
    }

    fn engine(&self) -> Engine {
        let url = format!("http://{}", self.listener.local_addr().unwrap());
        project(&url, &self.home, &self.workspace)
    }
}

/// Every child waits for the server while the parent plans, writes and reads.
/// Nothing is released before the parent has come back with all its results.
#[tokio::test]
async fn any_number_of_children_run_while_the_parent_keeps_working() {
    let scene = Scene::new().await;
    let listener = &scene.listener;
    let mut engine = scene.engine();
    const READERS: usize = 11;
    let serve = async {
        let (socket, _) = request(listener).await;
        let mut calls: Vec<_> = (0..READERS)
            .map(|i| {
                spawn_call(
                    &format!("r{i}"),
                    json!({"objective":format!("inspect part {i}")}),
                )
            })
            .collect();
        calls.push(spawn_call(
            "writer",
            json!({"objective":"write the fixture","mode":"rw"}),
        ));
        respond(socket, tool_stream(calls, "tool_calls")).await;
        let mut children = Vec::new();
        let mut parent = None;
        while children.len() <= READERS || parent.is_none() {
            let (socket, body) = request(listener).await;
            if body["messages"].as_array().unwrap().last().unwrap()["role"] == "tool" {
                let launches = receipts(&body, "spawn");
                assert_eq!(launches.len(), READERS + 1);
                for launch in launches {
                    assert_eq!(payload(launch)["status"], "started");
                }
                parent = Some(socket);
            } else {
                children.push((socket, body));
            }
        }
        let plan = json!({"id":"plan","function":{"name":"update_plan","arguments":
            json!({"plan":[{"step":"Write the summary","status":"in_progress"}]}).to_string()}});
        respond(
            parent.unwrap(),
            tool_stream(
                vec![
                    plan,
                    write_call("mine", "parent.txt"),
                    read_call("back", "parent.txt"),
                ],
                "tool_calls",
            ),
        )
        .await;
        let (parent, body) = request(listener).await;
        for name in ["write", "read"] {
            assert!(!receipts(&body, name).is_empty(), "{name}");
        }
        assert!(scene.workspace.path().join("parent.txt").exists());
        // The writer works beside both the readers and its parent.
        let writer = children
            .iter()
            .position(|(_, body)| {
                let tools = body["tools"].as_array().unwrap();
                tools.iter().any(|t| t["function"]["name"] == "write")
            })
            .unwrap();
        let (socket, _) = children.remove(writer);
        respond(
            socket,
            tool_stream(vec![write_call("effect", "child.txt")], "tool_calls"),
        )
        .await;
        let (writer, _) = request(listener).await;
        assert!(scene.workspace.path().join("child.txt").exists());
        respond(
            parent,
            tool_stream(vec![wait("all", json!({}))], "tool_calls"),
        )
        .await;
        respond(writer, text_stream(CHILD_REPORT)).await;
        for (socket, _) in children {
            respond(socket, text_stream(CHILD_REPORT)).await;
        }
        let (parent, body) = request(listener).await;
        let all = last_wait(&body);
        let ids: Vec<_> = all["reports"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect();
        let expected: Vec<_> = (1..=READERS + 1).map(|i| format!("sub_{i}")).collect();
        assert_eq!(ids, expected);
        respond(parent, text_stream("checked")).await;
    };
    finish_within(serve, engine.chat_events("inspect everything", |_| {}))
        .await
        .unwrap();
}

/// A message from the user reaches the model at once, whether the parent is
/// inside `wait_agent` or has already answered and is collecting reports.
#[tokio::test]
async fn a_user_message_ends_the_wait_but_not_the_child() {
    for (asked, withdraw) in [(true, false), (false, false), (false, true)] {
        let scene = Scene::new().await;
        let listener = &scene.listener;
        let mut engine = scene.engine();
        let steering = engine.steering_queue();
        let removed = std::sync::Arc::new(tokio::sync::Notify::new());
        if withdraw {
            let at_claim = steering.clone();
            let removed = removed.clone();
            let first = std::sync::atomic::AtomicBool::new(true);
            engine.set_seam_hook(move |seam, _| {
                if seam == "C" && first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    let items = at_claim.claim_all();
                    assert_eq!(items.len(), 1);
                    assert_eq!(items[0].text, "withdrawn");
                    assert!(at_claim.settle_drained(&items));
                    removed.notify_one();
                }
            });
        }
        let serve = async {
            let (socket, _) = request(listener).await;
            respond(
                socket,
                tool_stream(
                    vec![spawn_call("slow", json!({"objective":"inspect"}))],
                    "tool_calls",
                ),
            )
            .await;
            let ((parent, _), (slow, _)) = pair(listener).await;
            let reply = if asked {
                tool_stream(vec![wait("all", json!({}))], "tool_calls")
            } else {
                text_stream("I will report back.")
            };
            respond(parent, reply).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            if withdraw {
                let mut first = note("withdrawn");
                first.qid = "previous".into();
                first.cqid = "previous-client".into();
                steering.enqueue(first).unwrap();
                removed.notified().await;
            }
            steering.enqueue(note("also check the tests")).unwrap();
            let (parent, body) = request(listener).await;
            assert!(body["messages"]
                .to_string()
                .contains("also check the tests"));
            assert!(!body["messages"].to_string().contains("withdrawn"));
            if asked {
                let state = last_wait(&body);
                assert_eq!(state["state"], "user_message");
                assert_eq!(state["pending"], json!(["sub_1"]));
            }
            respond(parent, text_stream("Noted.")).await;
            respond(slow, text_stream(CHILD_REPORT)).await;
            let (parent, body) = request(listener).await;
            assert!(body["messages"].to_string().contains("fixture says hello"));
            respond(parent, text_stream("all checked")).await;
        };
        let mut collected = Vec::new();
        finish_within(
            serve,
            engine.chat_events("inspect", |event| {
                if let EngineEvent::SubagentReports { ids, names } = event {
                    assert_eq!(names.len(), 1);
                    collected.push(ids);
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(collected, [["sub_1"]]);
        let rows = engine.journal.evidence_events();
        assert_eq!(finish_row(&rows).get("status"), Some(&json!("completed")));
        assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("done")));
    }
}

/// The last allowed step answers while a child still runs. The answer the
/// user saw must be in the history, and the child must be settled.
#[tokio::test]
async fn the_final_answer_survives_a_budget_stop_with_a_running_child() {
    let scene = Scene::new().await;
    let listener = &scene.listener;
    let mut engine = scene.engine();
    engine.test_budget = Some(TurnBudget {
        max_steps: Some(2),
        max_requests: None,
        max_seconds: None,
    });
    let held = Mutex::new(None);
    let serve = async {
        let (socket, _) = request(listener).await;
        respond(
            socket,
            tool_stream(
                vec![spawn_call("slow", json!({"objective":"inspect"}))],
                "tool_calls",
            ),
        )
        .await;
        let ((parent, _), (slow, _)) = pair(listener).await;
        *held.lock().unwrap() = Some(slow);
        respond(parent, text_stream("Everything I know so far.")).await;
    };
    let mut committed = 0;
    finish_within(
        serve,
        engine.chat_events("inspect", |event| {
            committed += usize::from(matches!(event, EngineEvent::AssistantCommitted { .. }));
        }),
    )
    .await
    .unwrap();
    assert_eq!(committed, 1);
    let rows = Journal::open_existing(scene.home.path(), "parent")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(rows.iter().any(|r| r.kind() == Some("assistant")
        && r.get("text") == Some(&json!("Everything I know so far."))));
    assert_eq!(finish_row(&rows).get("status"), Some(&json!("aborted")));
    assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("budget")));
}

/// One child is done and one still runs when the user stops. Play resumes the
/// second. The finished report was paid for and must still reach the model.
#[tokio::test]
async fn play_still_delivers_a_report_finished_before_the_stop() {
    let scene = Scene::new().await;
    let listener = &scene.listener;
    let mut engine = scene.engine();
    let cancel = TurnCancellation::default();
    let done = tokio::sync::Notify::new();
    let serve = async {
        let (socket, _) = request(listener).await;
        respond(
            socket,
            tool_stream(
                vec![
                    spawn_call("one", json!({"objective":"inspect one"})),
                    spawn_call("two", json!({"objective":"inspect two"})),
                ],
                "tool_calls",
            ),
        )
        .await;
        let mut held = vec![
            request(listener).await,
            request(listener).await,
            request(listener).await,
        ];
        let first = held
            .iter()
            .position(|(_, body)| {
                let last = body["messages"].as_array().unwrap().last().unwrap();
                last["role"] == "user"
                    && last["content"]
                        .as_str()
                        .unwrap()
                        .split("Group assignments")
                        .next()
                        .unwrap()
                        .contains("inspect one")
            })
            .unwrap();
        let (socket, _) = held.remove(first);
        respond(
            socket,
            text_stream(&CHILD_REPORT.replace("hello", "first-proof")),
        )
        .await;
        done.notified().await;
        cancel.request_now();
        cancel.now_cancelled().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    finish_within(
        serve,
        engine.chat_events_cancellable("inspect both", &cancel, |event| {
            if matches!(event, EngineEvent::SubagentFinish { .. }) {
                done.notify_one();
            }
        }),
    )
    .await
    .unwrap();
    let stopped = {
        let rows = engine.journal.evidence_events();
        let last = rows.last().unwrap();
        assert_eq!(last.get("reason"), Some(&json!("interrupted")));
        last.get("turn_id").unwrap().as_str().unwrap().to_owned()
    };
    // A new engine: Play often follows a restart.
    drop(engine);
    let mut engine = scene.engine();
    let play = async {
        let ((parent, _), (child, _)) = pair(listener).await;
        respond(
            parent,
            tool_stream(vec![wait("all", json!({}))], "tool_calls"),
        )
        .await;
        respond(
            child,
            text_stream(&CHILD_REPORT.replace("hello", "second-proof")),
        )
        .await;
        let (parent, body) = request(listener).await;
        let all = last_wait(&body);
        assert_eq!(all["reports"][0]["id"], "sub_1");
        assert!(all["reports"][0]["text"]
            .as_str()
            .unwrap()
            .contains("first-proof"));
        assert!(all["reports"][1]["text"]
            .as_str()
            .unwrap()
            .contains("second-proof"));
        respond(parent, text_stream("both checked")).await;
        // A new question owes nothing, and a report already read is not kept.
        let (parent, _) = request(listener).await;
        respond(
            parent,
            tool_stream(
                vec![
                    wait("none", json!({})),
                    wait("again", json!({"id":"sub_1"})),
                ],
                "tool_calls",
            ),
        )
        .await;
        let (parent, body) = request(listener).await;
        let waits = receipts(&body, "wait_agent");
        assert_eq!(
            payload(waits[waits.len() - 2])["reports"],
            json!([]),
            "nothing is owed"
        );
        let again = waits[waits.len() - 1].to_string();
        assert!(again.contains("Use one known id"), "{again}");
        respond(parent, text_stream("still there")).await;
    };
    let go_on = TurnCancellation::default();
    finish_within(play, async {
        engine
            .continue_events_cancellable(&stopped, &go_on, |_| {})
            .await
            .unwrap();
        engine
            .chat_events("what did it say?", |_| {})
            .await
            .unwrap();
    })
    .await;
}

/// The daemon died while a child and `wait_agent` were running.
#[tokio::test]
async fn children_lost_with_their_daemon_are_settled_once() {
    let home = TempDir::new().unwrap();
    let mut child = Journal::new(home.path(), "child").unwrap();
    child
        .emit("turn_start", json!({"turn_id":"turn_child"}))
        .unwrap();
    child
        .emit(
            "provider_request",
            json!({"request_id":"r1","turn_id":"turn_child"}),
        )
        .unwrap();
    drop(child);
    let mut parent = Journal::new(home.path(), "parent").unwrap();
    parent.emit("turn_start", json!({"turn_id":"t1"})).unwrap();
    parent.emit("subagent_spawn", json!({"handle":"sub_1","call_id":"c1","name":"Ada","group_id":"g","child_session_id":"child"})).unwrap();
    for (id, name) in [("w1", "wait_agent"), ("x1", "write")] {
        parent
            .emit(
                "action",
                json!({"call_id":id,"name":name,"tool":name,"turn_id":"t1","arguments":{}}),
            )
            .unwrap();
    }
    crate::settle_lost_subagents(home.path(), &mut parent).unwrap();
    let rows = parent.read_all().unwrap();
    let finish = finish_row(&rows);
    assert_eq!(finish.get("status"), Some(&json!("aborted")));
    assert_eq!(finish.get("name"), Some(&json!("Ada")));
    assert_eq!(finish.get("child_usage").unwrap()["attempts"], 1);
    assert_eq!(finish.get("child_usage").unwrap()["partial"], true);
    let settled: Vec<_> = rows
        .iter()
        .filter(|r| r.kind() == Some("tool_result"))
        .map(|r| r.get("call_id").unwrap().clone())
        .collect();
    assert_eq!(settled, ["w1"], "an uncertain write stays for review");
    let child = Journal::open_existing(home.path(), "child").unwrap();
    assert!(!child.turn_is_open());
    crate::settle_lost_subagents(home.path(), &mut parent).unwrap();
    assert_eq!(parent.read_all().unwrap().len(), rows.len());
}

/// `/solo` stops delegation. A report that is already there is not thrown
/// away with the child that still runs.
#[tokio::test]
async fn solo_keeps_a_finished_report_and_stops_the_rest() {
    let scene = Scene::new().await;
    let listener = &scene.listener;
    let mut engine = scene.engine();
    let steering = engine.steering_queue();
    std::fs::write(scene.workspace.path().join("a.txt"), "fixture").unwrap();
    let done = tokio::sync::Notify::new();
    let serve = async {
        let (socket, _) = request(listener).await;
        respond(
            socket,
            tool_stream(
                vec![
                    spawn_call("one", json!({"objective":"inspect"})),
                    spawn_call("two", json!({"objective":"inspect"})),
                ],
                "tool_calls",
            ),
        )
        .await;
        let mut children = Vec::new();
        let mut parent = None;
        for _ in 0..3 {
            let (socket, body) = request(listener).await;
            if body["messages"].as_array().unwrap().last().unwrap()["role"] == "tool" {
                parent = Some(socket);
            } else {
                children.push(socket);
            }
        }
        respond(children.remove(0), text_stream(CHILD_REPORT)).await;
        done.notified().await;
        steering.enqueue(note("/solo finish alone")).unwrap();
        respond(
            parent.unwrap(),
            tool_stream(vec![read_call("mine", "a.txt")], "tool_calls"),
        )
        .await;
        let (parent, body) = request(listener).await;
        assert!(body["messages"].to_string().contains("fixture says hello"));
        assert!(!has_spawn(&body));
        respond(parent, text_stream("done alone")).await;
    };
    finish_within(
        serve,
        engine.chat_events("inspect", |event| {
            if matches!(event, EngineEvent::SubagentFinish { .. }) {
                done.notify_one();
            }
        }),
    )
    .await
    .unwrap();
    let rows = engine.journal.evidence_events();
    let mut ends: Vec<_> = rows
        .iter()
        .filter(|r| r.kind() == Some("subagent_finish"))
        .map(|r| r.get("status").unwrap().as_str().unwrap())
        .collect();
    ends.sort_unstable();
    assert_eq!(ends, ["aborted", "completed"]);
}

/// Reports every command as a success without running anything.
struct CheckHost(FsTool);

impl ToolHost for CheckHost {
    fn advertises_effects(&self) -> EffectsScope {
        EffectsScope::project()
    }

    fn project_workspace(&self) -> Option<&FsTool> {
        Some(&self.0)
    }

    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        assert_eq!(call.name, "exec");
        let envelope = crate::tools::ToolCallEnvelope::from_provider(call, "test");
        let mut result = crate::tools::ToolResult::new(
            &envelope,
            crate::ToolStatus::Succeeded,
            true,
            "ok".into(),
        );
        result.meta = json!({"exit_code":0});
        Box::pin(async move { result })
    }
}

/// Commands are not held back by a writing child, so a check that ran over
/// its unfinished files must not count as proof.
#[tokio::test]
async fn a_check_beside_a_writing_child_is_not_trusted() {
    for mode in ["rw", "ro"] {
        let scene = Scene::new().await;
        let listener = &scene.listener;
        let mut engine = scene.engine().with_effects_scope(EffectsScope::project());
        engine.tool_host = Box::new(CheckHost(FsTool::new(scene.workspace.path()).unwrap()));
        let serve = async {
            let (socket, _) = request(listener).await;
            respond(
                socket,
                tool_stream(
                    vec![
                        spawn_call("child", json!({"objective":"work","mode":mode})),
                        json!({"id":"check","function":{"name":"exec",
                            "arguments":json!({"cmd":"cargo test"}).to_string()}}),
                    ],
                    "tool_calls",
                ),
            )
            .await;
            // The reminder follows the tool results, so look for the check.
            let (a, b) = (request(listener).await, request(listener).await);
            let ((parent, body), (child, _)) = if receipts(&a.1, "exec").is_empty() {
                (b, a)
            } else {
                (a, b)
            };
            let warned = body["messages"]
                .to_string()
                .contains("could still change files");
            assert_eq!(warned, mode == "rw");
            respond(child, text_stream(CHILD_REPORT)).await;
            respond(parent, text_stream("done")).await;
            let (parent, _) = request(listener).await;
            respond(parent, text_stream("checked")).await;
        };
        finish_within(serve, engine.chat_events("work and check", |_| {}))
            .await
            .unwrap();
    }
}

/// Long reports come back over several calls instead of flooding one request.
#[tokio::test]
async fn long_reports_are_collected_in_parts() {
    let scene = Scene::new().await;
    let listener = &scene.listener;
    let mut engine = scene.engine();
    const CHILDREN: usize = 6;
    let serve = async {
        let (socket, _) = request(listener).await;
        let mut calls: Vec<_> = (0..CHILDREN)
            .map(|i| spawn_call(&format!("r{i}"), json!({"objective":"inspect"})))
            .collect();
        calls.push(wait("first", json!({})));
        respond(socket, tool_stream(calls, "tool_calls")).await;
        let long = CHILD_REPORT.replace("hello", &"word ".repeat(3_600));
        for _ in 0..CHILDREN {
            let (socket, _) = request(listener).await;
            respond(socket, text_stream(&long)).await;
        }
        let (parent, body) = request(listener).await;
        let first = last_wait(&body);
        let got = first["reports"].as_array().unwrap().len();
        let more = first["more"].as_array().unwrap().len();
        assert!(got >= 2 && more >= 1, "{got} {more}");
        assert_eq!(got + more, CHILDREN);
        respond(
            parent,
            tool_stream(vec![wait("rest", json!({}))], "tool_calls"),
        )
        .await;
        let (parent, body) = request(listener).await;
        let rest = last_wait(&body);
        assert_eq!(rest["reports"].as_array().unwrap().len(), more);
        assert!(rest.get("more").is_none());
        respond(parent, text_stream("all read")).await;
    };
    finish_within(serve, engine.chat_events("inspect", |_| {}))
        .await
        .unwrap();
}

#[tokio::test]
async fn wait_rejects_foreign_ids_and_surfaces_child_failure() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![wait("unknown", json!({"id":"sub_999"}))],
            "tool_calls",
        )),
        Response::sse(tool_stream(
            vec![
                spawn_call("child", json!({"objective":"inspect"})),
                wait("failed", json!({"id":"sub_1"})),
            ],
            "tool_calls",
        )),
        Response::http_error(402, "insufficient quota"),
        Response::sse(text_stream("reported failure")),
    ])
    .await;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let mut engine = project(provider.url(), &home, &workspace);
    engine.chat_events("inspect", |_| {}).await.unwrap();
    let requests = provider.finish().await;
    let report = last_wait(&requests[3]);
    assert_eq!(report["reports"][0]["status"], "failed");
    let rows = engine.journal.evidence_events();
    assert!(rows.iter().any(|r| r.kind() == Some("tool_result")
        && r.get("call_id") == Some(&journal_id(&rows, "unknown"))
        && r.get("status") == Some(&json!("rejected"))));
    assert_eq!(
        rows.iter()
            .filter(|r| r.kind() == Some("subagent_spawn"))
            .count(),
        1
    );
}
