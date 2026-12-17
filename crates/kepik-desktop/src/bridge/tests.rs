use super::*;

mod folderless;

fn send(pending: &mut Pending, id: u64, method: &str, params: Value) -> Value {
    let request = Request {
        id,
        method: method.to_string(),
        params,
    };
    let msg = encode(request, Some("/chosen"), "pair", pending);
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}

#[test]
fn desktop_control_is_private_and_workspace_owned() {
    let mut pending = Pending::new();
    let data = send(
        &mut pending,
        1,
        "settings",
        json!({"op":"start","control":"stale","cwd":"/other"}),
    );
    assert_eq!(data["params"]["cwd"], "/chosen");
    assert_eq!(data["params"]["control"], "pair");
    let new = send(&mut pending, 2, "new", json!({"cwd":"/other"}));
    assert_eq!(new["params"]["cwd"], "/chosen");
    let chat = send(
        &mut pending,
        3,
        "chat",
        json!({"text":"test","session_id":"abc"}),
    );
    assert_eq!(chat["params"], json!({"text":"test","session_id":"abc"}));
    let history = send(&mut pending, 4, "sessions", json!({"cwd":"/other"}));
    assert_eq!(history["method"], "settings");
    assert_eq!(
        history["params"],
        json!({"op":"history","cwd":"/chosen","control":"pair"})
    );
    assert_eq!(pending.len(), 4);
}

#[test]
fn desktop_distinguishes_events_and_out_of_order_replies() {
    let mut pending = Pending::new();
    send(&mut pending, 1, "settings", json!({"op":"status"}));
    send(&mut pending, 2, "chat", json!({"text":"test"}));
    let event =
        json!({"event":"tool_result","session":"abc","id":2,"journal_n":17,"status":"failed"});
    let Notice::Frame(frame) = decode(&event.to_string(), &mut pending).unwrap().unwrap() else {
        panic!("missing live event")
    };
    assert_eq!(frame, event);
    assert_eq!(pending.len(), 2);
    let response = json!({"req_id":2,"id":2,"error":{"code":"chat","message":"Turn refused"}});
    let Notice::Response { id, method, result } = decode(&response.to_string(), &mut pending)
        .unwrap()
        .unwrap()
    else {
        panic!("missing refusal")
    };
    assert_eq!(id, 2);
    assert_eq!(method, "chat");
    assert_eq!(result.unwrap_err(), "Turn refused");
    assert!(decode(&response.to_string(), &mut pending).is_err());
    let reply = json!({"req_id":1,"id":1,"result":{"connected":false}});
    let Notice::Response { id, method, result } =
        decode(&reply.to_string(), &mut pending).unwrap().unwrap()
    else {
        panic!("missing reply")
    };
    assert_eq!(id, 1);
    assert_eq!(method, "settings");
    assert_eq!(result.unwrap(), json!({"connected":false}));
    assert!(pending.is_empty());
}

#[test]
fn slow_library_reads_never_cancel_a_turn_or_deliver_late_hits() {
    let mut pending = Pending::new();
    send(&mut pending, 1, "library", json!({"query":"hello"}));
    send(&mut pending, 2, "library", json!({}));
    send(&mut pending, 3, "chat", json!({"text":"test"}));
    let now = Instant::now();
    pending.get_mut(&1).unwrap().1 = Some(now);
    pending.get_mut(&2).unwrap().1 = Some(now);
    let mut timeouts = vec![];
    for _ in 0..2 {
        expire(&mut pending, now, |notice| {
            let Notice::Response {
                id,
                method,
                result: Err(message),
            } = notice
            else {
                panic!("missing timeout")
            };
            assert_eq!(method, "library");
            assert_eq!(message, SLOW_LIBRARY);
            timeouts.push(id);
            Ok(())
        })
        .unwrap();
    }
    assert_eq!(timeouts, [1, 2]);
    assert!(library_full(&pending));
    let late = json!({"req_id":2,"result":{"sessions":[]}}).to_string();
    assert!(decode(&late, &mut pending).unwrap().is_none());
    assert!(!library_full(&pending));
    assert!(decode(&late, &mut pending).is_err());
    assert!(matches!(
        decode(r#"{"req_id":3,"result":{"ok":true}}"#, &mut pending),
        Ok(Some(Notice::Response {
            id: 3,
            result: Ok(_),
            ..
        }))
    ));
    send(&mut pending, 4, "chat", json!({}));
    assert!(expire(&mut pending, now + Duration::from_secs(60), |_| Ok(())).is_err());
}

#[test]
fn desktop_conflicting_response_ids_are_not_accepted() {
    let mut pending = Pending::new();
    send(&mut pending, 1, "chat", json!({}));
    let wrong = json!({"req_id":1,"id":2,"result":{"ok":true}});
    assert!(decode(&wrong.to_string(), &mut pending).is_err());
    assert!(pending.contains_key(&1));
    let empty = json!({"req_id":1});
    assert!(decode(&empty.to_string(), &mut pending).is_err());
}

#[test]
fn desktop_refuses_inherited_network_and_workspace_overrides() {
    let mut command = Command::new("unused");
    command
        .env("KEPIK_EXEC_NET", "full")
        .env("KEPIK_EFFECTS_WORKSPACE", "other");
    configure(&mut command, Some(Path::new("project")), "test-ui");
    let cmd = command.as_std();
    assert_eq!(cmd.get_current_dir(), Some(Path::new("project")));
    let env = |name: &str| {
        cmd.get_envs()
            .find_map(|(k, v)| if k == name { v } else { None })
    };
    assert_eq!(env("KEPIK_EXEC_NET").unwrap(), "isolated");
    assert_eq!(env("KEPIK_EFFECTS").unwrap(), "project");
    assert!(env("KEPIK_EFFECTS_WORKSPACE").is_none());
    assert_eq!(env("KEPIK_DAEMON_BIND").unwrap(), "127.0.0.1:0");
    assert_eq!(env("KEPIK_DESKTOP_PIPE").unwrap(), "1");
}

#[test]
fn desktop_unavailable_folder_reports_offline_once() {
    let temp = tempfile::tempdir().unwrap();
    let bridge = Bridge::start(temp.path().join("missing"), egui::Context::default());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(bridge.poll(), Some(Notice::Offline(_))) {
        assert!(Instant::now() < deadline, "no startup error");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(bridge.poll().is_none());
    assert!(bridge.request("chat", json!({"text":"test"})).is_err());
}

fn receive(bridge: &Bridge) -> Notice {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        match bridge.poll() {
            Some(Notice::Offline(error)) => panic!("daemon disconnected: {error}"),
            Some(notice) => return notice,
            None => {
                assert!(Instant::now() < deadline, "daemon timeout");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn rpc(bridge: &Bridge, method: &str, params: Value) -> Result<Value, String> {
    let id = bridge.request(method, params).unwrap();
    loop {
        match receive(bridge) {
            Notice::Response {
                id: reply,
                method: echo,
                result,
            } => {
                assert_eq!(reply, id);
                assert_eq!(echo, method);
                return result;
            }
            Notice::Frame(_) => continue,
            _ => panic!("unexpected connection event"),
        }
    }
}

fn test_command(home: &Path) -> Command {
    let mut command =
        Command::new(std::env::var_os("KEPIK_DESKTOP_TEST_DAEMON").expect("absolute daemon path"));
    command.env_clear();
    for var in ["PATH", "SystemRoot", "HOME", "TMP", "TEMP", "USERPROFILE"] {
        if let Some(value) = std::env::var_os(var) {
            command.env(var, value);
        }
    }
    command
        .env("KEPIK_HOME", home)
        .env("KEPIK_BASE_URL", "http://127.0.0.1:1/v1")
        .env("KEPIK_MODEL", "offline-fixture");
    command
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_lifecycle() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let start = || {
        Bridge::launch(
            project.path().canonicalize().unwrap(),
            egui::Context::default(),
            Ok(test_command(home.path())),
        )
    };
    let b = start();
    assert!(matches!(receive(&b), Notice::Ready));
    let status = rpc(&b, "settings", json!({"op":"status"})).unwrap();
    assert!(status["presets"].is_array());
    assert_eq!(
        rpc(&b, "capabilities", json!({})).unwrap()["effects_posture"],
        "project"
    );
    let session = rpc(&b, "new", json!({"cwd":"other"})).unwrap();
    let sid = &session["session"]["session_id"];
    assert_eq!(
        Path::new(session["session"]["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        project.path().canonicalize().unwrap()
    );
    assert!(rpc(&b, "chat", json!({"session_id":sid,"text":""})).is_err());
    let another = rpc(&b, "new", json!({})).unwrap();
    assert_ne!(&another["session"]["session_id"], sid);
    let reply = rpc(&b, "attach", json!({"session_id":sid})).unwrap();
    assert_eq!(&reply["session"]["session_id"], sid);
    assert!(reply["replay"].is_array());
    assert_eq!(reply["connection_name"], "Default");
    let changed = rpc(
        &b,
        "model",
        json!({"session_id":sid,"model":"fixture-version-2"}),
    )
    .unwrap();
    assert_eq!(changed["accepted"], true);
    assert_eq!(changed["model"], "fixture-version-2");
    assert_eq!(&changed["session_id"], sid);
    // A real accepted prompt gives this conversation a searchable title.
    // The local fixture has no provider, so no successful answer is expected.
    rpc(
        &b,
        "chat",
        json!({"session_id":sid,"text":"Project preview"}),
    )
    .unwrap();
    let before = Instant::now();
    drop(b);
    assert!(
        before.elapsed() < Duration::from_secs(10),
        "daemon did not drain normally"
    );
    let b = start();
    assert!(matches!(receive(&b), Notice::Ready));
    let result = rpc(&b, "sessions", json!({})).unwrap();
    assert!(result["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|session| &session["session_id"] == sid && session["title"] == "Project preview"));
    assert_eq!(result["sessions"].as_array().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
async fn owned_daemon_stops_on_parent_eof() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut command = test_command(home.path());
    let root = project.path().canonicalize().unwrap();
    configure(&mut command, Some(&root), "test-ui");
    let mut child = command.spawn().unwrap();
    let lease = child.stdin.take().unwrap();
    let socket = timeout(
        Duration::from_secs(10),
        handshake(
            child.stdout.take().unwrap(),
            Some(root.to_str().unwrap()),
            "test-ui",
        ),
    )
    .await
    .unwrap()
    .unwrap();
    // Simulate process loss without sending a shutdown RPC.
    drop(socket);
    drop(lease);
    let status = timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("orphaned daemon")
        .unwrap();
    assert!(status.success());
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_streams_before_the_provider_can_finish() {
    use std::io::{BufRead, BufReader as Reader, Read, Write};
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut command = test_command(home.path());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    command.env(
        "KEPIK_BASE_URL",
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let peer = thread::spawn(move || {
        for stream in listener.incoming() {
            let mut socket = stream.unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(8)))
                .unwrap();
            let mut reader = Reader::new(&mut socket);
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
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{\"data\":[]}}").unwrap();
                continue;
            }
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap()["stream"],
                true
            );
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            for text in ["First", " second"] {
                let evt =
                    json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]});
                write!(socket, "data: {evt}\n\n").unwrap();
                socket.flush().unwrap();
                if text == "First" {
                    wait.recv_timeout(Duration::from_secs(8))
                        .expect("first text buffered");
                }
            }
            write!(socket, "data: [DONE]\n\n").unwrap();
            break;
        }
    });
    let b = Bridge::launch(
        project.path().canonicalize().unwrap(),
        egui::Context::default(),
        Ok(command),
    );
    assert!(matches!(receive(&b), Notice::Ready));
    let session = rpc(&b, "new", json!({})).unwrap();
    let sid = &session["session"]["session_id"];
    let snapshot = rpc(&b, "attach", json!({"session_id":sid})).unwrap();
    let mut view = crate::conversation::Conversation::default();
    view.attach(&snapshot);
    let req = b
        .request("chat", json!({"session_id":sid,"text":"stream test"}))
        .unwrap();
    let mut text = String::new();
    let mut turn = Value::Null;
    loop {
        match receive(&b) {
            Notice::Response { id, result, .. } if id == req => {
                result.unwrap();
            }
            Notice::Frame(v) => {
                view.frame(&v);
                if v["event"] == "turn_start" {
                    turn = v["turn_id"].clone();
                }
                if v["event"] == "text" {
                    text.push_str(v["text"].as_str().unwrap());
                    if text == "First" {
                        assert!(view.busy());
                        release.send(()).unwrap();
                    }
                }
                if v["event"] == "turn_end" {
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(text, "First second");
    assert!(!view.busy());
    peer.join().unwrap();
    assert!(turn.is_string());
    assert_eq!(view.branch_count(), 2);
    for (boundary, expected) in [("before", 0), ("after", 1)] {
        let child = rpc(
            &b,
            "fork_at_turn",
            json!({"session_id":sid,"turn_id":turn,"boundary":boundary}),
        )
        .unwrap();
        assert_ne!(&child["session_id"], sid);
        let snap = rpc(&b, "attach", json!({"session_id":child["session_id"]})).unwrap();
        view.attach(&snap);
        assert_eq!(view.branch_count(), expected * 2);
        let events = snap["replay"].as_array().unwrap();
        assert_eq!(
            events.iter().filter(|e| e["event"] == "user").count(),
            expected
        );
        assert_eq!(
            events.iter().filter(|e| e["event"] == "turn_end").count(),
            expected
        );
        let original = rpc(&b, "attach", json!({"session_id":sid})).unwrap();
        assert!(original["replay"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["event"] == "user" && e["text"] == "stream test"));
        view.attach(&original);
    }
    let ctx = egui::Context::default();
    // Do not load the operator’s preferences or change the language of parallel tests.
    let mut app = crate::Desktop::with_bridge(
        &ctx,
        project.path().canonicalize().unwrap(),
        b,
        Default::default(),
    );
    app.online = true;
    app.session = sid.as_str().unwrap().to_owned();
    app.conversation = view;
    let edit = || crate::conversation::Branch {
        turn: turn.as_str().unwrap().into(),
        draft: Some("stream test".into()),
    };
    app.draft = "unsent".into();
    app.branch(edit());
    assert_eq!(app.draft, "unsent");
    assert!(app.opening.is_none());
    app.draft.clear();
    app.branch(edit());
    for expected in ["edit_turn", "attach"] {
        let Notice::Response { id, method, result } = receive(&app.bridge) else {
            panic!("missing reply")
        };
        assert_eq!(method, expected);
        assert!(result.is_ok(), "{result:?}");
        app.response(id, &method, result);
    }
    assert_eq!(app.session, sid.as_str().unwrap());
    assert_eq!(app.draft, "stream test");
    assert!(app.conversation.is_empty() && app.focus);
    assert!(!app.send_on_attach && app.submitting.is_none() && !app.locked());
    assert!(app.error.is_empty());
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON and a disposable local data directory"]
fn managed_conversation_offers_tools_on_first_connection_and_reopens() {
    let home = tempfile::tempdir().unwrap();
    let root = crate::spaces::create().unwrap();
    let b = Bridge::launch(
        root.clone(),
        egui::Context::default(),
        Ok(test_command(home.path())),
    );
    assert!(matches!(receive(&b), Notice::Ready));
    let caps = rpc(&b, "capabilities", json!({})).unwrap();
    for tool in ["read", "edit", "spawn"] {
        assert!(caps["enabled_tools"]
            .as_array()
            .unwrap()
            .contains(&json!(tool)));
    }
    let session = rpc(&b, "new", json!({})).unwrap();
    let saved = Path::new(session["session"]["cwd"].as_str().unwrap());
    assert_eq!(saved, root);
    assert!(crate::spaces::verified(saved));
    let id = &session["session"]["session_id"];
    drop(b);
    let next = Bridge::launch(
        root,
        egui::Context::default(),
        Ok(test_command(home.path())),
    );
    assert!(matches!(receive(&next), Notice::Ready));
    let snapshot = rpc(&next, "attach", json!({"session_id":id})).unwrap();
    assert_eq!(&snapshot["session"]["session_id"], id);
}
