use super::*;
use std::io::{BufRead, BufReader as Reader, Read, Write};
use std::net::{TcpListener, TcpStream};

#[test]
fn folderless_requests_are_bound_to_the_bridge_scope_and_keep_their_ids() {
    let mut pending = Pending::new();
    let mut parts = kepik_types::ReplyParts::default();
    for (id, method) in [(1, "new"), (2, "library"), (3, "sessions"), (4, "settings")] {
        let req = Request {
            id,
            method: method.into(),
            params: json!({"op":"start","control":"stale","cwd":"/ignored","query":"apricot"}),
        };
        let msg = encode(req, None, "pair", &mut pending);
        let wire: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
        assert_eq!(wire["params"].get("cwd"), Some(&Value::Null));
        assert_eq!(wire["params"]["control"], "pair");
        if method == "library" {
            assert_eq!(wire["method"], "settings");
            assert_eq!(wire["params"]["op"], "library");
            assert_eq!(wire["params"]["query"], "apricot");
        }
    }
    let wire = send(
        &mut pending,
        5,
        "continue_in_project",
        json!({
            "session_id":"abc","cwd":"/ignored","op":"other","control":"stale"
        }),
    );
    assert_eq!(wire["method"], "settings");
    assert_eq!(
        wire["params"],
        json!({
            "control":"pair","op":"continue_in_project","session_id":"abc","cwd":"/chosen"
        })
    );
    for (id, expected) in [
        (5, "continue_in_project"),
        (2, "library"),
        (3, "sessions"),
        (1, "new"),
        (4, "settings"),
    ] {
        let ack = json!({"req_id":id,"result":{"ok":true}});
        let Notice::Response {
            id: reply, method, ..
        } = decode(&ack.to_string(), &mut pending, &mut parts)
            .unwrap()
            .unwrap()
        else {
            panic!("expected response")
        };
        assert_eq!(reply, id);
        assert_eq!(method, expected);
    }
    assert!(pending.is_empty());
}

#[test]
fn folderless_recovery_uses_the_paired_bridge_without_adding_project_authority() {
    for cwd in [None, Some("/project")] {
        let request = Request {
            id: 11,
            method: "recover".into(),
            params: json!({"session_id":"x","expected_turn_id":"t","expected_event_n":4}),
        };
        let message = encode(request, cwd, "paired", &mut Pending::new());
        let wire: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        assert_eq!(wire["method"], "recover");
        assert_eq!(wire["params"].get("control").is_some(), cwd.is_none());
        assert!(wire["params"].get("cwd").is_none());
        assert!(wire["params"].get("settlements").is_none());
    }
}

#[test]
fn folderless_launch_removes_ambient_grants_and_refuses_older_daemons() {
    let mut command = Command::new("unused");
    command
        .env("KEPIK_DEEPTHINK", "1")
        .env("KEPIK_DEEPTHINK_EVIDENCE_FILES", "secret.txt")
        .env("KEPIK_EFFECTS", "project")
        .env("KEPIK_EFFECTS_WORKSPACE", "other")
        .env("KEPIK_SUBAGENTS", "on")
        .env("KEPIK_CONTEXT_SPINE", "on")
        .env("KEPIK_EXEC_NET", "full")
        .env("KEPIK_TOOLS", "read")
        .env("KEPIK_MCP_STDIO", "1");
    configure(
        &mut command,
        None,
        "pair",
        Some(OsStr::new("1")),
        Some(OsStr::new("full")),
    );
    let cmd = command.as_std();
    assert!(cmd.get_current_dir().is_none());
    let env = |name: &str| {
        cmd.get_envs()
            .find_map(|(k, v)| (k == name).then_some(v))
            .flatten()
    };
    for name in [
        "KEPIK_TOOLS",
        "KEPIK_EFFECTS",
        "KEPIK_SUBAGENTS",
        "KEPIK_CONTEXT_SPINE",
    ] {
        assert_eq!(env(name).unwrap(), "off");
    }
    assert_eq!(env("KEPIK_DESKTOP_CHAT").unwrap(), "1");
    assert_eq!(env("KEPIK_DESKTOP_PIPE").unwrap(), "1");
    assert_eq!(env("KEPIK_READ_ONLY_SLICE").unwrap(), "0");
    assert_eq!(env("KEPIK_MCP_STDIO").unwrap(), "0");
    assert_eq!(env("KEPIK_EXEC_NET").unwrap(), "isolated");
    assert_eq!(env("KEPIK_UI_CONTROL").unwrap(), "pair");
    assert!(env("KEPIK_EFFECTS_WORKSPACE").is_none());
    assert!(env("KEPIK_DEEPTHINK").is_none());
    assert!(env("KEPIK_DEEPTHINK_EVIDENCE_FILES").is_none());
    let mut report = json!({
        "effects_posture":"off","tools_posture":"off","enabled_tools":[],
        "effects_workspace":null,"effectful_tools_enabled":false,"tools":[],
        "deepthink":{"enabled":false},"mcp":{"enabled":false,"http_servers":[]}
    });
    assert!(!scope_matches(&report, true, AccessLevel::Project));
    report["folderless"] = json!(true);
    assert!(scope_matches(&report, true, AccessLevel::Project));
    assert!(!scope_matches(&report, false, AccessLevel::Project));
    // A machine-scope daemon is only in scope when the operator opted in.
    let mut machine_report = json!({"folderless":false,"effects_posture":"machine"});
    assert!(scope_matches(&machine_report, false, AccessLevel::Machine));
    assert!(!scope_matches(&machine_report, false, AccessLevel::Project));
    machine_report["effects_posture"] = json!("project");
    assert!(scope_matches(&machine_report, false, AccessLevel::Project));
    assert!(!scope_matches(&machine_report, false, AccessLevel::Machine));
    // Effects off alone does not establish a paired read-only grant.
    machine_report["effects_posture"] = json!("off");
    assert!(!scope_matches(
        &machine_report,
        false,
        AccessLevel::ReadOnly
    ));
    assert!(!scope_matches(&machine_report, false, AccessLevel::Project));
    report["enabled_tools"] = json!(["read"]);
    assert!(!scope_matches(&report, true, AccessLevel::Project));
    report["enabled_tools"] = json!([]);
    report["effects_workspace"] = json!(".");
    assert!(!scope_matches(&report, true, AccessLevel::Project));
    report["effects_workspace"] = Value::Null;
    report["mcp"]["http_servers"] = json!(["external"]);
    assert!(!scope_matches(&report, true, AccessLevel::Project));
}

#[test]
fn managed_project_honors_an_explicit_network_choice_only() {
    // Computing this name is lexical. Never create or open a real chat.
    let data = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }
    .unwrap();
    let project = data.join("Kepik/Conversations/0123456789abcdef0123456789abcdef");
    assert!(crate::spaces::managed(&project));
    for (choice, expected) in [
        (None, "isolated"),
        (Some(false), "isolated"),
        (Some(true), "full"),
    ] {
        let mut command = Command::new("unused");
        configure_with_scope(
            &mut command,
            Some(&project),
            "pair",
            None,
            Some(OsStr::new("full")),
            LaunchPrefs {
                exec_net_full: choice,
                ..Default::default()
            },
        );
        let network = command
            .as_std()
            .get_envs()
            .find_map(|(k, v)| (k == "KEPIK_EXEC_NET").then_some(v).flatten());
        assert_eq!(network, Some(OsStr::new(expected)), "{choice:?}");
    }
}

#[test]
fn project_launch_env_selects_machine_posture_only_when_requested() {
    let project = Path::new("project");
    let mut machine = Command::new("unused");
    configure_with_scope(
        &mut machine,
        Some(project),
        "pair",
        None,
        None,
        LaunchPrefs {
            access: AccessLevel::Machine,
            ..Default::default()
        },
    );
    fn env_of(cmd: &Command, name: &str) -> Option<std::ffi::OsString> {
        cmd.as_std()
            .get_envs()
            .find_map(|(k, v)| (k == name).then_some(v).flatten().map(|s| s.to_owned()))
    }
    assert_eq!(env_of(&machine, "KEPIK_EFFECTS").unwrap(), "machine");
    assert!(env_of(&machine, "KEPIK_EFFECTS_WORKSPACE").is_none());

    let mut plain = Command::new("unused");
    configure_with_scope(
        &mut plain,
        Some(project),
        "pair",
        None,
        None,
        LaunchPrefs {
            access: AccessLevel::Project,
            ..Default::default()
        },
    );
    assert_eq!(env_of(&plain, "KEPIK_EFFECTS").unwrap(), "project");

    let mut readonly = Command::new("unused");
    configure_with_scope(
        &mut readonly,
        Some(project),
        "pair",
        None,
        None,
        LaunchPrefs {
            access: AccessLevel::ReadOnly,
            ..Default::default()
        },
    );
    assert_eq!(env_of(&readonly, "KEPIK_EFFECTS").unwrap(), "off");
    assert_eq!(env_of(&readonly, "KEPIK_TOOLS").unwrap(), "read");
    assert_eq!(env_of(&readonly, "KEPIK_READ_ONLY_SLICE").unwrap(), "1");
}

#[test]
#[cfg(unix)]
fn the_bridge_never_follows_a_repointed_project_after_consent() {
    let home = tempfile::tempdir().unwrap();
    let original = home.path().join("chosen");
    std::fs::create_dir(&original).unwrap();
    let selected = original.canonicalize().unwrap();
    checked_project(&selected).unwrap();
    std::fs::rename(&original, home.path().join("moved")).unwrap();
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), &original).unwrap();
    assert!(checked_project(&selected).is_err());
}

#[test]
fn retiring_a_bridge_signals_shutdown_without_waiting_for_the_child_drain() {
    let (requests, _queue) = mpsc::channel(1);
    let (_notices, inbox) = sync_channel(1);
    let (stop, stopped) = oneshot::channel();
    let (release, drain) = sync_channel(1);
    let (done, retired) = sync_channel(1);
    let (exit, worker_done) = sync_channel(1);
    let worker = thread::spawn(move || {
        stopped.blocking_recv().unwrap();
        drain.recv_timeout(Duration::from_secs(5)).unwrap();
        exit.send(()).unwrap();
    });
    let bridge = Bridge {
        next: Cell::new(1),
        requests,
        inbox: Some(inbox),
        offline: Cell::new(false),
        stop: Some(stop),
        worker: Some(worker),
    };
    let render = thread::spawn(move || {
        bridge.retire();
        done.send(()).unwrap();
    });
    retired
        .recv_timeout(Duration::from_secs(2))
        .expect("blocked on the child");
    release.send(()).unwrap();
    worker_done
        .recv_timeout(Duration::from_secs(2))
        .expect("lost worker");
    render.join().unwrap();
}

// The daemon can also issue model catalog requests during startup. Only
// actual provider turns count toward the scripted conversation.
fn request(socket: &mut TcpStream) -> Option<Value> {
    socket
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let mut reader = Reader::new(&mut *socket);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let mut len = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            len = size.trim().parse::<usize>().unwrap();
        }
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    if !first.contains("/chat/completions") {
        let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{\"data\":[]}}");
        return None;
    }
    Some(serde_json::from_slice(&body).unwrap())
}

fn assert_session_tools_only(request: &Value) {
    let mut names = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(names, ["load_skill", "update_plan"]);
}

// Search decoded strings, including repeated or embedded copies. Serializing
// the request or replay first would escape the guidance's newlines and quotes.
fn json_string_occurrences(value: &Value, needle: &str) -> usize {
    match value {
        Value::String(text) => text.matches(needle).count(),
        Value::Array(items) => items
            .iter()
            .map(|item| json_string_occurrences(item, needle))
            .sum(),
        Value::Object(map) => map
            .values()
            .map(|item| json_string_occurrences(item, needle))
            .sum(),
        _ => 0,
    }
}

fn provider(listener: TcpListener) -> Vec<Value> {
    let mut requests = Vec::new();
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while requests.len() < 4 {
        let mut socket = match listener.accept() {
            Ok((socket, _)) => socket,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "missing provider request");
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(error) => panic!("loopback provider: {error}"),
        };
        socket.set_nonblocking(false).unwrap();
        let Some(body) = request(&mut socket) else {
            continue;
        };
        requests.push(body);
        let (delta, reason) = match requests.len() {
            1 | 3 => {
                // Sending an unadvertised edit in chat must yield a refusal.
                // The exact same edit can succeed after explicit continuation.
                let args = json!({"path":"note.txt","old_str":"original","new_str":"apricot"});
                (
                    json!({"tool_calls":[{"index":0,"id":format!("edit-{}",requests.len()),"type":"function",
                    "function":{"name":"edit","arguments":args.to_string()}}]}),
                    "tool_calls",
                )
            }
            2 => (json!({"content":"I will remember apricot."}), "stop"),
            _ => (json!({"content":"The note has been updated."}), "stop"),
        };
        let data = json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
        let end = json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]});
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {data}\n\ndata: {end}\n\ndata: [DONE]\n\n").unwrap();
    }
    requests
}

fn completed(bridge: &Bridge, sid: &Value, prompt: &str) -> Value {
    let req = bridge
        .request("chat", json!({"session_id":sid,"text":prompt}))
        .unwrap();
    let mut accepted = false;
    let mut finished = false;
    let mut turn = Value::Null;
    while !accepted || !finished {
        match receive(bridge) {
            Notice::Response { id, result, .. } => {
                assert_eq!(id, req);
                result.unwrap();
                accepted = true;
            }
            Notice::Frame(v) if v["event"] == "turn_start" => turn = v["turn_id"].clone(),
            Notice::Frame(v) if v["event"] == "turn_end" => finished = true,
            _ => {}
        }
    }
    assert!(turn.is_string());
    turn
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_standard_settings_without_a_project_or_chat() {
    let home = tempfile::tempdir().unwrap();
    let worker = Bridge::launch(
        None,
        egui::Context::default(),
        Ok(test_command(home.path())),
    );
    assert!(matches!(receive(&worker), Notice::Ready));
    let report = rpc(&worker, "capabilities", json!({})).unwrap();
    assert_eq!(report["effects_posture"], "off");
    assert_eq!(report["folderless"], true);
    let status = rpc(&worker, "settings", json!({"op":"status"})).unwrap();
    assert!(status["presets"].is_array());
    let saved = rpc(
        &worker,
        "permissions",
        json!({
            "scope":"global","mode":"ask","allow_network_in_auto":false
        }),
    )
    .unwrap();
    assert_eq!(saved["mode"], "ask");
    let report = rpc(&worker, "capabilities", json!({})).unwrap();
    assert_eq!(report["effects_posture"], "off");
    assert!(rpc(&worker, "sessions", json!({})).unwrap()["sessions"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_folderless_recovery_after_a_dropped_turn() {
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (arrived, waiting) = oneshot::channel();
    // Hold the real HTTP exchange open without answering. The first daemon
    // still owns its turn until the simulated crash below.
    let peer = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let mut socket = match listener.accept() {
                Ok((socket, _)) => socket,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "no provider request");
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(e) => panic!("loopback provider: {e}"),
            };
            socket.set_nonblocking(false).unwrap();
            if let Some(body) = request(&mut socket) {
                assert_session_tools_only(&body);
                assert!(body["messages"].to_string().contains("Lost connection"));
                arrived.send(socket).unwrap();
                return;
            }
        }
    });

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (mut child, _wire, _open_request, sid) = runtime.block_on(async {
        timeout(Duration::from_secs(35), async {
            let mut command = test_command(home.path());
            configure(
                &mut command,
                None,
                "crash-fixture",
                Some(OsStr::new("1")),
                Some(OsStr::new("full")),
            );
            let mut child = command.env("KEPIK_BASE_URL", url).spawn().unwrap();
            let (mut socket, _) = handshake(
                child.stdout.take().unwrap(),
                None,
                "crash-fixture",
                LaunchScope::default(),
            )
            .await
            .unwrap();
            let mut created = probe(
                &mut socket,
                "new",
                json!({"control":"crash-fixture","cwd":null}),
            )
            .await
            .unwrap();
            let sid = created["session"]["session_id"].take();
            socket
                .send(Message::Text(
                    json!({"req_id":1,"method":"chat",
                "params":{"session_id":sid,"text":"Lost connection"}})
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            (child, socket, waiting.await.unwrap(), sid)
        })
        .await
        .expect("start interrupted conversation")
    });
    peer.join().unwrap();
    let bridge = Bridge::launch(
        None::<PathBuf>,
        egui::Context::default(),
        Ok(test_command(home.path())),
    );
    assert!(matches!(receive(&bridge), Notice::Ready));
    let attach = || rpc(&bridge, "attach", json!({"session_id":sid})).unwrap();
    let snapshot = attach();
    let mut conversation = crate::conversation::Conversation::default();
    conversation.attach(&snapshot);
    assert!(conversation.can_review_reply());
    let turn = conversation.latest_turn().unwrap().to_owned();
    let last = snapshot["recovery"]["last_event_n"].as_u64().unwrap();
    let recover = || {
        rpc(
            &bridge,
            "recover",
            json!({
                "session_id":sid,"expected_turn_id":turn,"expected_event_n":last
            }),
        )
    };
    assert!(
        recover().is_err(),
        "a second window cannot close a live turn"
    );
    // Terminate only this test's child. Graceful shutdown would write turn_end.
    runtime.block_on(child.kill()).unwrap();
    let reply = recover().unwrap();
    assert_eq!(
        reply,
        json!({
            "session_id":sid,"turn_id":turn,"through_n":last+1,"acknowledged":true,
            "closed_open_turn":true,"settlements":[],"recovery_required":false
        })
    );
    let fresh = attach();
    conversation.attach(&fresh);
    assert!(!conversation.blocked() && !conversation.busy());
    assert_eq!(fresh["session"]["last_event_n"], last + 2);
    let replay = fresh["replay"].as_array().unwrap();
    assert!(replay.iter().any(|e| e["session"] == sid
        && e["event"] == "turn_end"
        && e["journal_n"] == last + 1
        && e["turn_id"] == turn
        && e["reason"] == "interrupted"));
    assert_eq!(
        replay
            .iter()
            .filter(|e| e["event"] == "provider_request")
            .count(),
        1
    );
    assert!(recover().is_err(), "recovery must not acknowledge twice");
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_folderless_chat_continues_in_project_and_recovers_after_restart() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let note = project.path().join("note.txt");
    std::fs::write(&note, "original").unwrap();
    std::fs::write(project.path().join("AGENTS.md"), "private canary").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let peer = thread::spawn(move || provider(listener));
    let start = |root: Option<PathBuf>| {
        let mut command = test_command(home.path());
        // Even if the desktop was launched inside this project, the process
        // working directory must give a new chat no access to it.
        command
            .current_dir(project.path())
            .env("KEPIK_BASE_URL", &url);
        let bridge = Bridge::launch(root, egui::Context::default(), Ok(command));
        assert!(matches!(receive(&bridge), Notice::Ready));
        bridge
    };
    let chat = start(None);
    let created = rpc(&chat, "new", json!({"cwd":project.path()})).unwrap();
    let source = &created["session"]["session_id"];
    assert_eq!(created["session"]["folderless"], true);
    assert_eq!(created["session"]["cwd"], "");
    let initial = rpc(&chat, "attach", json!({"session_id":source})).unwrap();
    assert!(
        crate::scope::fresh_conversation(&initial),
        "unexpected first snapshot events: {:?}",
        initial["replay"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| &e["event"])
            .collect::<Vec<_>>()
    );
    let turn = completed(&chat, source, "Remember the word apricot.");
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "original");
    let found = rpc(&chat, "library", json!({"query":"remember apricot"})).unwrap();
    let hit = &found["sessions"][0];
    assert_eq!(hit["turn_id"], turn);
    assert_eq!(hit["match_role"], "assistant");
    assert_eq!(hit["cwd"], Value::Null);
    drop(chat);
    let restored = start(None);
    let snapshot = rpc(&restored, "attach", json!({"session_id":source})).unwrap();
    assert_eq!(snapshot["session"]["folderless"], true);
    assert!(snapshot["replay"]
        .to_string()
        .contains("I will remember apricot."));
    assert!(!snapshot["replay"].to_string().contains("folder icon"));
    let p = start(Some(project.path().canonicalize().unwrap()));
    assert!(rpc(&p, "attach", json!({"session_id":source})).is_err());
    let result = rpc(&p, "continue_in_project", json!({"session_id":source})).unwrap();
    let sid = &result["session_id"];
    assert_ne!(sid, source);
    assert_eq!(&result["source_session_id"], source);
    assert!(rpc(&restored, "attach", json!({"session_id":sid})).is_err());
    restored.retire();
    let snapshot = rpc(&p, "attach", json!({"session_id":sid})).unwrap();
    assert_eq!(snapshot["session"]["folderless"], false);
    assert_eq!(snapshot["queue"], json!([]));
    assert_eq!(snapshot["running"], false);
    assert!(snapshot["replay"]
        .to_string()
        .contains("Remember the word apricot."));
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "original");
    let edited = completed(&p, sid, "Now update the note.");
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "apricot");
    let requests = peer.join().unwrap();
    let guidance = requests[0]["messages"][0]["content"].as_str().unwrap();
    assert!(guidance.contains("folder icon"));
    assert!(guidance.contains("confirm access"));
    for request in &requests[..2] {
        assert_session_tools_only(request);
        let body = request.to_string();
        assert!(!body.contains("private canary"));
        assert!(!body.contains(project.path().file_name().unwrap().to_str().unwrap()));
        assert_eq!(json_string_occurrences(request, guidance), 1);
        assert_eq!(
            request["messages"][0],
            json!({"role":"system","content":guidance})
        );
    }
    assert_eq!(
        requests[0]["messages"],
        json!([
            {"role":"system","content":guidance},
            {"role":"user","content":"Remember the word apricot."}
        ])
    );
    for request in &requests[2..] {
        assert_eq!(json_string_occurrences(request, guidance), 0);
    }
    assert_eq!(json_string_occurrences(&snapshot["replay"], guidance), 0);
    assert!(requests[2]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "edit"));
    let history = requests[2]["messages"].to_string();
    assert!(history.contains("Remember the word apricot."));
    assert!(history.contains("I will remember apricot."));
    assert!(history.contains("Now update the note."));
    drop(p);
    let reopened = start(Some(project.path().canonicalize().unwrap()));
    let snapshot = rpc(&reopened, "attach", json!({"session_id":sid})).unwrap();
    assert!(snapshot["replay"]
        .to_string()
        .contains("The note has been updated."));
    let matches = rpc(&reopened, "library", json!({"query":"note updated"})).unwrap();
    let hit = &matches["sessions"][0];
    assert_eq!(&hit["session_id"], sid);
    assert_eq!(&hit["continued_from"], source);
    assert_eq!(hit["turn_id"], edited);
    assert_eq!(hit["match_role"], "assistant");
}
