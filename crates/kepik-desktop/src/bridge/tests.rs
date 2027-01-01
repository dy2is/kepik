use super::*;
mod access;
mod accounts;
mod continuations;
#[cfg(unix)]
mod reconnect;
mod submissions;

mod folderless;

#[test]
fn text_wakes_are_coalesced_but_terminal_events_are_immediate() {
    let ctx = egui::Context::default();
    for _ in 0..3 {
        let _ = ctx.run(Default::default(), |_| {});
    }
    let (wake, wakes) = std::sync::mpsc::channel();
    ctx.set_request_repaint_callback(move |request| wake.send(request.delay).unwrap());
    let (notices, inbox) = sync_channel(256);
    let ui = Desktop { notices, ctx };
    for n in 0..100 {
        ui.send(Notice::Frame(json!({"event": "text", "n": n})))
            .unwrap();
    }
    let delay = wakes.try_recv().unwrap();
    assert!(delay > Duration::ZERO && delay <= Duration::from_millis(32));
    assert!(wakes.try_recv().is_err());
    ui.send(Notice::Frame(json!({"event":"turn_end"}))).unwrap();
    assert_eq!(wakes.try_recv().unwrap(), Duration::ZERO);
    for n in 0..100 {
        assert!(matches!(inbox.try_recv(), Ok(Notice::Frame(v)) if v["n"] == n));
    }
    assert!(matches!(inbox.try_recv(), Ok(Notice::Frame(v)) if v["event"] == "turn_end"));
}

#[tokio::test]
async fn idle_and_expired_requests_leave_the_timer_asleep() {
    let mut pending = Pending::new();
    assert!(futures_util::poll!(Box::pin(wait_for_timeout(&pending))).is_pending());
    send(&mut pending, 1, "library", json!({}));
    pending.get_mut(&1).unwrap().deadline = None;
    assert!(futures_util::poll!(Box::pin(wait_for_timeout(&pending))).is_pending());
    send(&mut pending, 2, "settings", json!({}));
    pending.get_mut(&2).unwrap().deadline = Some(Instant::now() + Duration::from_secs(60));
    send(&mut pending, 3, "library", json!({}));
    pending.get_mut(&3).unwrap().deadline = Some(Instant::now());
    timeout(Duration::from_secs(1), wait_for_timeout(&pending))
        .await
        .unwrap();
}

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
    let mut parts = kepik_types::ReplyParts::default();
    send(&mut pending, 1, "settings", json!({"op":"status"}));
    send(&mut pending, 2, "chat", json!({"text":"test"}));
    let event =
        json!({"event":"tool_result","session":"abc","id":2,"journal_n":17,"status":"failed"});
    let Notice::Frame(frame) = decode(&event.to_string(), &mut pending, &mut parts)
        .unwrap()
        .unwrap()
    else {
        panic!("missing live event")
    };
    assert_eq!(frame, event);
    assert_eq!(pending.len(), 2);
    let response = json!({"req_id":2,"id":2,"error":{"code":"chat","message":"Turn refused"}});
    let Notice::Response { id, method, result } =
        decode(&response.to_string(), &mut pending, &mut parts)
            .unwrap()
            .unwrap()
    else {
        panic!("missing refusal")
    };
    assert_eq!(id, 2);
    assert_eq!(method, "chat");
    assert_eq!(result.unwrap_err(), "Turn refused");
    assert!(decode(&response.to_string(), &mut pending, &mut parts).is_err());
    let reply = json!({"req_id":1,"id":1,"result":{"connected":false}});
    let Notice::Response { id, method, result } =
        decode(&reply.to_string(), &mut pending, &mut parts)
            .unwrap()
            .unwrap()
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
    let mut parts = kepik_types::ReplyParts::default();
    send(&mut pending, 1, "library", json!({"query":"hello"}));
    send(&mut pending, 2, "library", json!({}));
    send(&mut pending, 3, "chat", json!({"text":"test"}));
    let now = Instant::now();
    pending.get_mut(&1).unwrap().deadline = Some(now);
    pending.get_mut(&2).unwrap().deadline = Some(now);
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
    assert!(decode(&late, &mut pending, &mut parts).unwrap().is_none());
    assert!(!library_full(&pending));
    assert!(decode(&late, &mut pending, &mut parts).is_err());
    assert!(matches!(
        decode(
            r#"{"req_id":3,"result":{"ok":true}}"#,
            &mut pending,
            &mut parts
        ),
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
fn reconnect_lets_a_slow_snapshot_finish_before_refreshing() {
    let ctx = egui::Context::default();
    let (bridge, mut peer) = fixture::pair();
    let mut app = crate::Desktop::with_bridge(&ctx, None, bridge, Default::default());
    app.session = "same".into();
    app.draft = "unsent".into();
    peer.push(Notice::Ready);
    app.receive(&ctx);
    app.poll_library(&ctx);
    let mut pending = Pending::new();
    while let Some((id, method, params)) = peer.next() {
        send(&mut pending, id, &method, params);
    }
    let id = app.opening.unwrap();
    assert_eq!(pending[&id].method, "attach");
    let start = pending[&id].sent;
    let body = json!({
        "attached":true,"running":false,"recovery_required":false,
        "session":{"session_id":"same","model":"test","folderless":true,"cwd":""},
        "replay":[],"live_tail":[]
    })
    .to_string();
    let part = |offset: usize, data: &str| {
        json!({"req_id":id,"id":id,
            "result":{"_kepik_part":offset,"total_bytes":body.len(),"data":data}})
        .to_string()
    };
    let mut parts = kepik_types::ReplyParts::default();
    let at = |s| start + Duration::from_secs(s);
    assert!(decode_at(&part(0, "{"), &mut pending, &mut parts, at(30))
        .unwrap()
        .is_none());
    // The daemon cannot read another request while queueing this snapshot.
    expire(&mut pending, at(59), |_| panic!("early refresh expired")).unwrap();
    let reply = decode_at(&part(1, &body[1..]), &mut pending, &mut parts, at(60))
        .unwrap()
        .unwrap();
    assert!(pending.is_empty());
    peer.push(reply);
    app.receive(&ctx);
    app.poll_library(&ctx);
    assert!(app.opening.is_none() && app.error.is_empty());
    assert_eq!(app.draft, "unsent");
    for method in ["settings", "capabilities", "library"] {
        let (_, actual, params) = peer.next().unwrap();
        assert_eq!(actual, method);
        if method == "settings" {
            assert_eq!(params["op"], "status");
        }
    }
    assert!(peer.next().is_none());
}

#[test]
fn permission_refresh_waits_for_the_replacement_socket_to_attach() {
    let ctx = egui::Context::default();
    let (bridge, mut peer) = fixture::pair();
    let mut app = crate::Desktop::with_bridge(&ctx, None, bridge, Default::default());
    app.session = "same".into();
    app.sync_permissions_on_ready = true;
    peer.push(Notice::Ready);
    app.receive(&ctx);
    let (permission, method, _) = peer.next().unwrap();
    assert_eq!(method, "permissions");
    let (old, method, _) = peer.next().unwrap();
    assert_eq!(method, "attach");
    peer.reply(
        permission,
        "permissions",
        Ok(json!({"scope":"global","mode":"auto"})),
    );
    app.receive(&ctx);
    assert!(peer.next().is_none());
    peer.reply(old, "attach", Err(INTERRUPTED.into()));
    peer.push(Notice::Frame(json!({"event":RECONNECTED,"lost_sends":[]})));
    app.receive(&ctx);
    let (next, method, _) = peer.next().unwrap();
    assert_eq!(method, "attach");
    peer.reply(old, "attach", Err("stale".into()));
    app.receive(&ctx);
    assert!(peer.next().is_none());
    peer.reply(next, "attach", Err("refused".into()));
    app.receive(&ctx);
    app.poll_library(&ctx);
    assert_eq!(app.error, "refused");
    for method in ["settings", "capabilities", "library"] {
        assert_eq!(peer.next().unwrap().1, method);
    }
    assert!(peer.next().is_none());
}

#[test]
fn history_progress_extends_only_its_own_idle_deadline() {
    for method in ["attach", "subagent_thread"] {
        let mut pending = Pending::new();
        let mut parts = kepik_types::ReplyParts::default();
        send(&mut pending, 1, method, json!({}));
        send(&mut pending, 2, "chat", json!({}));
        let start = pending[&1].sent;
        let at = |s| start + Duration::from_secs(s);
        let other = pending[&2].deadline;
        let fragment = |offset: usize, data: &str| {
            json!({"req_id":1,"id":1,
            "result":{"_kepik_part":offset,"total_bytes":4,"data":data}})
            .to_string()
        };
        assert_eq!(pending[&1].deadline, Some(at(45)));
        assert!(
            decode_at(&fragment(0, "{"), &mut pending, &mut parts, at(40))
                .unwrap()
                .is_none()
        );
        assert_eq!(pending[&1].deadline, Some(at(85)));
        assert_eq!(pending[&2].deadline, other);
        assert!(decode_at(
            r#"{"req_id":2,"result":{}}"#,
            &mut pending,
            &mut parts,
            at(42)
        )
        .unwrap()
        .is_some());
        expire(&mut pending, at(46), |_| Ok(())).unwrap();
        assert!(
            decode_at(&fragment(1, "  "), &mut pending, &mut parts, at(80))
                .unwrap()
                .is_none()
        );
        assert_eq!(pending[&1].deadline, Some(at(125)));
        assert!(matches!(
            decode_at(&fragment(3, "}"), &mut pending, &mut parts, at(110)),
            Ok(Some(Notice::Response {
                id: 1,
                result: Ok(_),
                ..
            }))
        ));
        assert!(pending.is_empty());
    }
}

#[test]
fn invalid_or_late_parts_cannot_keep_a_history_open() {
    let mut pending = Pending::new();
    send(&mut pending, 1, "attach", json!({}));
    let start = pending[&1].sent;
    let at = |s| start + Duration::from_secs(s);
    let part = |n: usize| {
        json!({"req_id":1,"id":1,"result":{"_kepik_part":n,"total_bytes":200,"data":" "}})
            .to_string()
    };
    let mut parts = kepik_types::ReplyParts::default();
    assert!(decode_at(&part(2), &mut pending, &mut parts, at(40)).is_err());
    assert_eq!(pending[&1].deadline, Some(at(45)));
    assert!(matches!(decode_at(&part(0),&mut pending,&mut parts,at(46)),Err(e) if e==NO_REPLY));
}

#[test]
fn history_progress_cannot_extend_the_total_deadline() {
    let mut pending = Pending::new();
    send(&mut pending, 1, "attach", json!({}));
    let start = pending[&1].sent;
    let at = |s| start + Duration::from_secs(s);
    let part = |n: usize| {
        json!({"req_id":1,"id":1,"result":{"_kepik_part":n,"total_bytes":200,"data":" "}})
            .to_string()
    };
    let mut parts = kepik_types::ReplyParts::default();
    for n in 0..149 {
        assert!(
            decode_at(&part(n), &mut pending, &mut parts, at((n as u64 + 1) * 2))
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(pending[&1].deadline, Some(at(300)));
    assert!(expire(&mut pending, at(300), |_| Ok(())).is_err());
    assert!(matches!(decode_at(&part(149),&mut pending,&mut parts,at(300)),Err(e) if e==NO_REPLY));
}

#[test]
fn history_parts_keep_the_request_pending_until_the_last_byte() {
    let mut pending = Pending::new();
    for (id, method) in [
        (1, "attach"),
        (2, "subagent_thread"),
        (3, "library"),
        (4, "chat"),
    ] {
        let data = send(&mut pending, id, method, json!({"session_id":"abc"}));
        if id <= 2 {
            assert_eq!(
                data["params"],
                json!({"session_id":"abc","reply_parts":true})
            );
        } else {
            assert!(data["params"].get("reply_parts").is_none());
        }
    }
    let mut parts = kepik_types::ReplyParts::default();
    let first = json!({"req_id":1,"id":1,"result":{"_kepik_part":0,"total_bytes":2,"data":"{"}});
    assert!(decode(&first.to_string(), &mut pending, &mut parts)
        .unwrap()
        .is_none());
    assert_eq!(pending.len(), 4);
    let last = json!({"req_id":1,"id":1,"result":{"_kepik_part":1,"total_bytes":2,"data":"}"}});
    assert!(
        matches!(decode(&last.to_string(), &mut pending, &mut parts), Ok(Some(Notice::Response { id:1, result:Ok(v), .. })) if v == json!({}))
    );
    assert!(!pending.contains_key(&1));
    let legacy = json!({"req_id":2,"result":{"events":[]}});
    assert!(
        matches!(decode(&legacy.to_string(), &mut pending, &mut parts), Ok(Some(Notice::Response { id:2, result:Ok(v), .. })) if v == legacy["result"])
    );
}

#[test]
fn malformed_or_unsolicited_parts_never_consume_pending_requests() {
    let start = json!({"_kepik_part":0,"total_bytes":2,"data":"{"});
    for (id, bad) in [
        (1, json!({"_kepik_part":0,"total_bytes":2,"data":"}"})),
        (1, json!({"_kepik_part":1,"total_bytes":3,"data":"}"})),
        (2, json!({"_kepik_part":1,"total_bytes":2,"data":"}"})),
        (1, json!({"session":{}})),
        (3, start.clone()),
    ] {
        let mut pending = Pending::new();
        let mut parts = kepik_types::ReplyParts::default();
        send(&mut pending, 1, "attach", json!({}));
        send(&mut pending, 2, "subagent_thread", json!({}));
        send(&mut pending, 3, "chat", json!({}));
        if id != 3 {
            let first = json!({"req_id":1,"id":1,"result":start});
            assert!(decode(&first.to_string(), &mut pending, &mut parts)
                .unwrap()
                .is_none());
        }
        let reply = json!({"req_id":id,"id":id,"result":bad});
        assert!(
            matches!(decode(&reply.to_string(), &mut pending, &mut parts), Err(reason) if reason == INVALID)
        );
        assert_eq!(pending.len(), 3);
    }
}

#[test]
fn a_part_cannot_pass_as_a_live_event_or_a_completed_snapshot() {
    let nested = json!({"_kepik_part":0,"total_bytes":2,"data":"{}"}).to_string();
    let part = json!({"_kepik_part":0,"total_bytes":nested.len(),"data":nested});
    for reply in [
        json!({"req_id":1,"id":1,"event":"text","result":part}),
        json!({"id":1,"event":"text","result":part}),
        json!({"req_id":1,"result":{"_kepik_part":0,"total_bytes":2,"data":"{}"}}),
        json!({"req_id":1,"id":1,"result":part}),
    ] {
        let mut pending = Pending::new();
        let mut parts = kepik_types::ReplyParts::default();
        send(&mut pending, 1, "attach", json!({}));
        assert!(
            matches!(decode(&reply.to_string(), &mut pending, &mut parts), Err(reason) if reason == INVALID)
        );
        assert!(pending.contains_key(&1));
    }
}

#[test]
fn desktop_conflicting_response_ids_are_not_accepted() {
    let mut pending = Pending::new();
    let mut parts = kepik_types::ReplyParts::default();
    send(&mut pending, 1, "chat", json!({}));
    let wrong = json!({"req_id":1,"id":2,"result":{"ok":true}});
    assert!(decode(&wrong.to_string(), &mut pending, &mut parts).is_err());
    assert!(pending.contains_key(&1));
    let empty = json!({"req_id":1});
    assert!(decode(&empty.to_string(), &mut pending, &mut parts).is_err());
}

#[test]
fn desktop_preserves_explicit_network_and_refuses_workspace_overrides() {
    let mut command = Command::new("unused");
    command
        .env("KEPIK_EXEC_NET", "full")
        .env("KEPIK_EFFECTS_WORKSPACE", "other");
    configure(
        &mut command,
        Some(Path::new("project")),
        "test-ui",
        None,
        None,
    );
    let cmd = command.as_std();
    assert_eq!(cmd.get_current_dir(), Some(Path::new("project")));
    let env = |name: &str| {
        cmd.get_envs()
            .find_map(|(k, v)| if k == name { v } else { None })
    };
    // An explicit operator choice passes through verbatim (the daemon is
    // the sole parser); workspace overrides are still refused.
    assert_eq!(env("KEPIK_EXEC_NET").unwrap(), "full");

    // With no explicit choice anywhere, the default stays isolated —
    // deterministically, via the injected inherited value.
    let mut bare = Command::new("unused");
    configure(&mut bare, Some(Path::new("project")), "test-ui", None, None);
    let bare_env = bare
        .as_std()
        .get_envs()
        .find_map(|(k, v)| if k == "KEPIK_EXEC_NET" { v } else { None });
    assert_eq!(bare_env.unwrap(), "isolated");

    // An inherited operator choice passes through verbatim.
    let mut inherited = Command::new("unused");
    configure(
        &mut inherited,
        Some(Path::new("project")),
        "test-ui",
        None,
        Some(OsStr::new("full")),
    );
    let inherited_env =
        inherited
            .as_std()
            .get_envs()
            .find_map(|(k, v)| if k == "KEPIK_EXEC_NET" { v } else { None });
    assert_eq!(inherited_env.unwrap(), "full");
    assert_eq!(env("KEPIK_EFFECTS").unwrap(), "project");
    assert!(env("KEPIK_EFFECTS_WORKSPACE").is_none());
    assert_eq!(env("KEPIK_DAEMON_BIND").unwrap(), "127.0.0.1:0");
    assert_eq!(env("KEPIK_DESKTOP_PIPE").unwrap(), "1");
}

#[test]
fn desktop_defaults_to_native_subagents_and_preserves_operator_values() {
    for (inherited, expected) in [
        (None, "1"),
        (Some("off"), "off"),
        (Some("0"), "0"),
        (Some(""), ""),
        (Some("invalid"), "invalid"),
    ] {
        let mut command = Command::new("unused");
        configure(
            &mut command,
            Some(Path::new("project")),
            "test-ui",
            inherited.map(OsStr::new),
            None,
        );
        let value = command
            .as_std()
            .get_envs()
            .find_map(|(key, value)| (key == SUBAGENTS).then_some(value));
        assert_eq!(value, Some(Some(OsStr::new(expected))));
    }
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
fn owned_daemon_respects_subagent_opt_out() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut command = test_command(home.path());
    command.env(SUBAGENTS, "off");
    let bridge = Bridge::launch(
        project.path().canonicalize().unwrap(),
        egui::Context::default(),
        Ok(command),
    );
    assert!(matches!(receive(&bridge), Notice::Ready));
    let capabilities = rpc(&bridge, "capabilities", json!({})).unwrap();
    assert_eq!(capabilities["effects_posture"], "project");
    let enabled = capabilities["enabled_tools"].as_array().unwrap();
    assert!(enabled.contains(&json!("read")));
    assert!(!enabled.contains(&json!("spawn")));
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
    let capabilities = rpc(&b, "capabilities", json!({})).unwrap();
    assert_eq!(capabilities["effects_posture"], "project");
    assert!(capabilities["enabled_tools"]
        .as_array()
        .unwrap()
        .contains(&json!("spawn")));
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
    configure(&mut command, Some(&root), "test-ui", None, None);
    let mut child = command.spawn().unwrap();
    let lease = child.stdin.take().unwrap();
    let (socket, _) = timeout(
        Duration::from_secs(10),
        handshake(
            child.stdout.take().unwrap(),
            Some(root.to_str().unwrap()),
            "test-ui",
            LaunchScope::default(),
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
    use std::io::Write;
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
        let (mut socket, request) = continuations::next_chat(&listener);
        let tools = request["tools"].as_array().unwrap();
        let mut spawns = tools
            .iter()
            .filter(|tool| tool["function"]["name"] == "spawn");
        let spawn = &spawns
            .next()
            .expect("Desktop must advertise native delegation")["function"];
        assert!(spawns.next().is_none());
        assert!(spawn["description"]
            .as_str()
            .unwrap()
            .contains("native subagent"));
        assert_eq!(spawn["parameters"]["required"], json!(["objective"]));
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
    // An override response must release `submitting` on both paths without
    // consuming the composer draft (regression: one click wedged the UI).
    app.draft = "keep me".into();
    app.submitting = Some(4242);
    assert!(app.locked());
    app.response(4242, "override_refusal", Ok(json!({"accepted": true})));
    assert!(app.submitting.is_none() && !app.locked());
    assert_eq!(app.draft, "keep me");
    app.submitting = Some(4243);
    app.response(4243, "override_refusal", Err("boom".into()));
    assert!(app.submitting.is_none() && !app.locked());
    assert_eq!(app.error, "boom");
    assert_eq!(app.draft, "keep me");
    // Indeterminate acks (override and plain chat alike) keep the text,
    // warn, and latch the override block until reattach reconciles.
    app.error.clear();
    app.submitting = Some(4244);
    app.response(
        4244,
        "override_refusal",
        Ok(json!({"accepted": true, "delivery": "indeterminate"})),
    );
    assert!(app.submitting.is_none());
    assert!(app.override_indeterminate_block);
    assert_eq!(app.draft, "keep me");
    app.override_indeterminate_block = false;
    app.error.clear();
    app.submitting = Some(4245);
    app.response(4245, "chat", Ok(json!({"delivery": "indeterminate"})));
    assert!(app.override_indeterminate_block);
    assert_eq!(app.draft, "keep me");
    app.override_indeterminate_block = false;
    // A stale ack must not clear a newer submission's lock.
    app.submitting = Some(4246);
    app.response(4246, "override_refusal", Ok(json!({"accepted": true})));
    assert!(app.submitting.is_none());
    app.submitting = Some(4247);
    app.response(4242, "override_refusal", Ok(json!({"accepted": true})));
    assert_eq!(app.submitting, Some(4247));
    app.submitting = None;
    // The note lane clears its draft only on an accepted ack.
    app.override_note_inflight = Some("keep me".into());
    app.submitting = Some(4248);
    for (n, kind) in [(5, "turn_start"), (6, "user"), (7, "turn_end")] {
        app.conversation.frame(
            &json!({"event":kind,"session":app.session,"turn_id":"test-note",
            "event_id":format!("e_journal_{}_{n}", app.session),"journal_n":n,
            "text":"keep me","reason":"done"}),
        );
    }
    app.response(
        4248,
        "override_refusal",
        Ok(
            json!({"accepted":true,"delivery":"accepted","session_id":app.session,
            "accepted_event_n":6,"accepted_event_id":format!("e_journal_{}_6",app.session)}),
        ),
    );
    assert!(app.draft.is_empty());
    assert!(app.override_note_inflight.is_none());
    // Note lane on error / indeterminate: the draft text stays in the
    // composer and only the in-flight marker is cleared.
    app.draft = "note text".into();
    app.override_note_inflight = Some("note text".into());
    app.submitting = Some(4249);
    app.response(4249, "override_refusal", Err("refused".into()));
    assert_eq!(app.draft, "note text");
    assert!(app.override_note_inflight.is_none());
    app.error.clear();
    app.override_note_inflight = Some("note text".into());
    app.submitting = Some(4250);
    app.response(
        4250,
        "override_refusal",
        Ok(json!({"delivery": "indeterminate"})),
    );
    assert_eq!(app.draft, "note text");
    assert!(app.override_indeterminate_block);
    assert!(app.override_note_inflight.is_none());
    // The target was removed above by edit_turn. An indeterminate
    // acknowledgement must never fall back to submitting the draft as chat.
    app.arm_override_note(turn.as_str().unwrap().into());
    app.submit();
    assert_eq!(app.draft, "note text");
    assert!(app.submitting.is_none());
    assert!(app.pending_override.is_none());
    assert!(app.override_note_inflight.is_none());
    // The indeterminate latch releases when the session reattaches and
    // reconciles (here: a real attach against the test daemon).
    assert!(app.override_indeterminate_block);
    app.attach(sid.as_str().unwrap());
    loop {
        match receive(&app.bridge) {
            Notice::Response { id, method, result } => {
                // A history refresh may still precede the attach response.
                let done = method == "attach";
                app.response(id, &method, result);
                if done {
                    break;
                }
            }
            Notice::Frame(_) => continue,
            _ => continue,
        }
    }
    assert!(!app.override_indeterminate_block);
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
