//! Live daemon regressions. The provider is a loopback fixture; each test
//! uses disposable state and never contacts the configured user proxy.

use kepik_core::steering_validation::TEXT_MAX_BYTES;
use kepik_core::tools::scratch_cas::{ScratchLimits, SessionScratch};
use kepik_core::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, RpcResponse, WireEvent};
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(10);
const MODEL: &str = "fixture-model";

async fn rpc(daemon: &Daemon, method: &str, params: Value) -> RpcResponse {
    timeout(
        DEADLINE,
        daemon.handle_request(RpcRequest::new(method, method, params)),
    )
    .await
    .expect("daemon RPC timed out")
}

fn success(response: RpcResponse) -> Value {
    assert!(response.error.is_none(), "{response:?}");
    response.result.unwrap()
}

fn refused(response: RpcResponse, reason: &str) {
    assert!(response.result.is_none(), "{response:?}");
    let error = response.error.unwrap();
    assert!(error.message.contains(reason), "{error:?}");
}

async fn provider(scripts: Vec<Vec<Value>>) -> (String, JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for script in scripts {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut len = None;
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        len = Some(value.trim().parse().unwrap());
                    }
                }
            }
            let mut bytes = vec![0; len.expect("Content-Length")];
            socket.read_exact(&mut bytes).await.unwrap();
            requests.push(serde_json::from_slice(&bytes).unwrap());
            let mut body = String::new();
            for chunk in script {
                body.push_str(&format!("data: {chunk}\n\n"));
            }
            body.push_str("data: [DONE]\n\n");
            socket.write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            ).as_bytes()).await.unwrap();
        }
        requests
    });
    (base, task)
}

fn reply() -> Vec<Value> {
    vec![
        json!({"choices": [{"delta": {"content": "Checked."}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]
}

fn tool_batch(path: &str) -> Vec<Value> {
    vec![
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "read", "function": {"name": "read", "arguments": json!({"path": path}).to_string()}},
            {"index": 1, "id": "write", "function": {"name": "write", "arguments": json!({"path": "blocked.txt", "content": "do not write"}).to_string()}}
        ]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ]
}

fn fixture_config(state: &Path, base: &str) -> DaemonConfig {
    let mut config = DaemonConfig::loopback(state);
    config.provider_base_url = base.into();
    config.provider_api_key = "fixture-key".into();
    std::fs::write(
        state.join("settings.json"),
        json!({"KEPIK_BASE_URL": base, "KEPIK_API_KEY": "fixture-key"}).to_string(),
    )
    .unwrap();
    config
}

async fn chat(daemon: &Daemon, workspace: &Path, sid: &str, text: &str) -> Vec<WireEvent> {
    success(
        rpc(
            daemon,
            "new",
            json!({"cwd": workspace, "session_id": sid, "model": MODEL}),
        )
        .await,
    );
    let mut events = daemon.subscribe_events();
    let result = success(rpc(daemon, "chat", json!({"session_id": sid, "text": text})).await);
    assert_eq!(result["accepted"], true);
    timeout(DEADLINE, async {
        let mut seen = Vec::new();
        loop {
            let event = events.recv().await.unwrap();
            assert_eq!(event.session_id, sid);
            assert_ne!(event.event, "approve_request");
            let terminal = event.event == "turn_end";
            if terminal {
                assert_eq!(event.payload["status"], "done", "{seen:?}");
            }
            seen.push(event);
            if terminal {
                return seen;
            }
        }
    })
    .await
    .expect("turn did not finish")
}

#[tokio::test]
async fn opted_in_chat_routes_adaptively_and_stores_only_its_own_read_evidence() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let scratch = tempdir().unwrap();
    std::fs::write(workspace.path().join("first.txt"), "first evidence\n").unwrap();
    std::fs::write(workspace.path().join("second.txt"), "second evidence\n").unwrap();
    let (base, task) = provider(vec![
        tool_batch("first.txt"),
        reply(),
        tool_batch("second.txt"),
        reply(),
    ])
    .await;
    let mut config = fixture_config(state.path(), &base);
    config.enable_staged_effects(workspace.path()).unwrap();
    config
        .configure_deepthink(true, "D0", Some(scratch.path().into()))
        .unwrap();
    let daemon = Daemon::new(config).unwrap();
    let forbidden = [state.path(), workspace.path()];
    let mut evidence = Vec::new();
    for (sid, prompt, depth, cap, expected) in [
        (
            "short",
            "Inspect first.txt".to_owned(),
            "D0",
            1,
            "first evidence",
        ),
        (
            "long",
            format!(
                "Inspect second.txt. {}",
                "Compare the result carefully. ".repeat(300)
            ),
            "D3",
            6,
            "second evidence",
        ),
    ] {
        let events = chat(&daemon, workspace.path(), sid, &prompt).await;
        let dt: Vec<_> = events
            .iter()
            .filter(|e| e.event.starts_with("dt_"))
            .collect();
        assert_eq!(
            dt.iter().map(|e| e.event.as_str()).collect::<Vec<_>>(),
            [
                "dt_route",
                "dt_phase",
                "dt_budget",
                "dt_phase",
                "dt_scratch",
                "dt_phase",
                "dt_budget",
            ]
        );
        assert!(dt
            .windows(2)
            .all(|pair| pair[0].event_n.unwrap() < pair[1].event_n.unwrap()));
        assert_eq!(dt[0].payload["depth"], depth);
        assert_eq!(dt[2].payload["scratch_excerpts_allowed"], cap);
        assert_eq!(dt[6].payload["scratch_excerpts_saved"], 1);
        for (index, phase) in [(1, "frame"), (3, "research"), (5, "synthesize")] {
            assert_eq!(dt[index].payload["phase"], phase);
            assert_eq!(dt[index].payload["effects_scope"], "none");
        }
        let turn = events.iter().find(|e| e.event == "turn_start").unwrap();
        let run = dt[0].payload["run"].as_str().unwrap();
        let rows = Journal::open_existing(state.path(), sid)
            .unwrap()
            .read_all()
            .unwrap();
        let telemetry: Vec<_> = rows
            .iter()
            .filter(|row| row.kind().unwrap_or_default().starts_with("dt_"))
            .collect();
        assert_eq!(telemetry.len(), dt.len());
        for (row, frame) in telemetry.into_iter().zip(&dt) {
            assert_eq!(row.kind(), Some(frame.event.as_str()));
            assert_eq!(row.n(), frame.payload["n"].as_u64());
            assert_eq!(frame.payload["run"], run);
            assert_eq!(frame.payload["turn_id"], turn.payload["turn_id"]);
            assert!(
                frame.journal_n.is_none(),
                "telemetry is not a transcript cursor"
            );
        }
        let blob = &dt[4].payload;
        let digest = blob["digest"].as_str().unwrap();
        let run_root = scratch.path().join(run);
        assert!(run_root.join(blob["path"].as_str().unwrap()).is_file());
        let cas = SessionScratch::open(scratch.path(), run, &forbidden, ScratchLimits::default())
            .unwrap();
        let bytes = cas.get_blob(digest).unwrap();
        assert_eq!(blob["bytes"], bytes.len());
        assert!(String::from_utf8(bytes).unwrap().contains(expected));
        evidence.push((cas, digest.to_owned()));
        let refused_write = rows
            .iter()
            .filter(|row| {
                row.kind() == Some("tool_result") && row.get("tool") == Some(&json!("write"))
            })
            .collect::<Vec<_>>();
        assert_eq!(refused_write.len(), 1);
        assert_eq!(refused_write[0].get("status"), Some(&json!("not_executed")));
        assert_eq!(refused_write[0].get("executed"), Some(&json!(false)));
    }
    assert_ne!(evidence[0].0.run_id(), evidence[1].0.run_id());
    assert!(evidence[0].0.get_blob(&evidence[1].1).is_err());
    assert!(evidence[1].0.get_blob(&evidence[0].1).is_err());
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 2);
    assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 2);
    let requests = timeout(DEADLINE, task).await.unwrap().unwrap();
    assert_eq!(requests.len(), 4);
    for request in requests {
        let tools = request["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 6);
        let mut names: Vec<_> = tools
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["ask", "glob", "grep", "list_dir", "mcp_install", "read"]
        );
    }
}

#[tokio::test]
async fn disabled_chat_ignores_configured_scratch_and_emits_no_deepthink_telemetry() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let scratch = tempdir().unwrap();
    let (base, task) = provider(vec![reply()]).await;
    let mut config = fixture_config(state.path(), &base);
    assert!(!config.deepthink_enabled());
    assert_eq!(config.effects_posture(), "off");
    config
        .configure_deepthink(false, "D3", Some(scratch.path().into()))
        .unwrap();
    let daemon = Daemon::new(config).unwrap();
    let sid = "deepthink-off";
    let events = chat(&daemon, workspace.path(), sid, "Say hello").await;
    assert!(events.iter().all(|event| !event.event.starts_with("dt_")));
    assert!(events
        .iter()
        .any(|event| event.event == "assistant_committed"));
    assert!(!daemon.is_deepthink_thinking_locked(sid));
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
    let rows = Journal::open_existing(state.path(), sid)
        .unwrap()
        .read_all()
        .unwrap();
    assert!(rows
        .iter()
        .all(|row| !row.kind().unwrap_or_default().starts_with("dt_")));
    let requests = timeout(DEADLINE, task).await.unwrap().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0]
        .get("tools")
        .is_none_or(|tools| tools.as_array().unwrap().is_empty()));
}

#[tokio::test]
async fn enabled_chat_refuses_workspace_overlap_before_writing_scratch() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config
        .configure_deepthink(true, "D0", Some(workspace.path().into()))
        .unwrap();
    let daemon = Daemon::new(config).unwrap();
    let sid = "overlap";
    success(
        rpc(
            &daemon,
            "new",
            json!({"cwd": workspace.path(), "session_id": sid, "model": MODEL}),
        )
        .await,
    );
    refused(
        rpc(
            &daemon,
            "chat",
            json!({"session_id": sid, "text": "Do not start"}),
        )
        .await,
        "overlaps a forbidden directory",
    );
    assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 0);
    assert!(!daemon.is_deepthink_thinking_locked(sid));
    let rows = Journal::open_existing(state.path(), sid)
        .unwrap()
        .read_all()
        .unwrap();
    assert!(rows.iter().all(|row| row.kind() == Some("meta")));
}

#[tokio::test]
async fn steering_validates_raw_payloads_and_cqid_survives_cancel_and_restart() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let sid = "steering";
    let mut journal =
        Journal::create_session(state.path(), sid, workspace.path(), None, MODEL).unwrap();
    // Prevent idle promotion so the queue remains editable without a provider.
    journal
        .emit("user", json!({"text": "Unfinished turn"}))
        .unwrap();
    let config = DaemonConfig::loopback(state.path());
    let daemon = Daemon::new(config.clone()).unwrap();
    let text = "  keep the leading space\t\r\n";
    let cqid = "submission-1";
    let params = json!({"session_id": sid, "text": text, "cqid": cqid});
    let first = success(rpc(&daemon, "queue", params.clone()).await);
    let qid = first["qid"].clone();
    assert_eq!(first["cqid"], cqid);
    assert_eq!(first["queue"][0]["text"], text);
    // Idempotency is "the same submission again". Reusing the ID with the same
    // text returns the original item; reusing it with DIFFERENT text must be
    // refused, because acknowledging it would discard a request the caller
    // believes was accepted.
    let same = success(rpc(&daemon, "queue", params.clone()).await);
    assert_eq!(same["qid"], qid);
    assert_eq!(same["idempotent"], true);
    assert_eq!(same["queue"], first["queue"]);
    refused(
        rpc(
            &daemon,
            "queue",
            json!({"session_id": sid, "cqid": cqid, "text": "A different retry", "mode": "now"}),
        )
        .await,
        "cqid already accepted with different text",
    );
    // The refused text really was not accepted: the queue is unchanged.
    assert_eq!(
        success(rpc(&daemon, "queue", json!({"session_id": sid})).await)["queue"],
        first["queue"]
    );
    for (bad, reason) in [
        (" \r\n\t".to_owned(), "empty_text"),
        ("\u{0085}bad".to_owned(), "text_contains_control_character"),
        (format!("{}x", " ".repeat(TEXT_MAX_BYTES)), "text_too_large"),
        ("é".repeat(TEXT_MAX_BYTES / 2 + 1), "text_too_large"),
    ] {
        refused(
            rpc(
                &daemon,
                "queue",
                json!({"session_id": sid, "text": bad, "mode": "now"}),
            )
            .await,
            reason,
        );
        refused(
            rpc(
                &daemon,
                "queue_edit",
                json!({"session_id": sid, "qid": qid, "text": bad}),
            )
            .await,
            reason,
        );
    }
    let edited = success(
        rpc(
            &daemon,
            "queue_edit",
            json!({"session_id": sid, "qid": qid, "text": " edited\n"}),
        )
        .await,
    );
    assert_eq!(edited["queue"][0]["revision"], 2);
    assert_eq!(edited["queue"][0]["text"], " edited\n");
    success(
        rpc(
            &daemon,
            "queue_cancel",
            json!({"session_id": sid, "qid": qid}),
        )
        .await,
    );
    let restarted = Daemon::new(config).unwrap();
    let retry = success(rpc(&restarted, "queue", params).await);
    assert_eq!(retry["qid"], qid);
    assert_eq!(retry["idempotent"], true);
    assert_eq!(retry["queue"], json!([]));
    journal.refresh().unwrap();
    let rows = journal.read_all().unwrap();
    let mutations: Vec<_> = rows
        .iter()
        .filter(|row| row.kind().unwrap_or_default().starts_with("queue_"))
        .collect();
    assert_eq!(
        mutations
            .iter()
            .map(|row| row.kind().unwrap())
            .collect::<Vec<_>>(),
        ["queue_added", "queue_updated", "queue_cancelled"]
    );
    assert!(mutations
        .iter()
        .all(|row| row.get("cqid") == Some(&json!(cqid))));
}

#[tokio::test]
async fn startup_reports_the_effective_approval_timeout() {
    let root = tempdir().unwrap();
    let mut child = tokio::process::Command::from(Command::new(env!("CARGO_BIN_EXE_kepik-daemon")))
        .env_clear()
        .env("HOME", root.path())
        .env("KEPIK_HOME", root.path().join("state"))
        .env("KEPIK_DAEMON_BIND", "127.0.0.1:0")
        .env("KEPIK_APPROVAL_TIMEOUT_S", "17")
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
    let line = timeout(DEADLINE, stderr.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        line.contains("starting on 127.0.0.1:0 effects_posture=off approval_timeout_s=17"),
        "{line}"
    );
    child.kill().await.unwrap();
}
