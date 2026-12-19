use super::*;
use tempfile::tempdir;

fn desktop(home: &Path, project: Option<&Path>) -> Daemon {
    let mut config = DaemonConfig::loopback(home);
    if let Some(path) = project {
        config.enable_project_effects(path).unwrap();
    } else {
        config.folderless = true;
    }
    let mut daemon = Daemon::new(config).unwrap();
    daemon.settings = Arc::new(Settings::new(home, Some("test-ui".into())));
    daemon
}

fn completed_turn(journal: &mut Journal) {
    journal.emit("turn_start", json!({"turn_id":"t"})).unwrap();
    journal
        .emit("user", json!({"text":"First question"}))
        .unwrap();
    journal
        .emit("assistant", json!({"text":"First answer"}))
        .unwrap();
    journal
        .emit("turn_end", json!({"turn_id":"t","reason":"done"}))
        .unwrap();
}

#[test]
fn folderless_daemon_refuses_any_workspace_authority() {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    let mut launch = DaemonConfig::loopback(home.path());
    // An unbound effects-off daemon is not a read-only project.
    assert!(launch.validate_desktop_launch().is_err());
    launch.folderless = true;
    launch.validate_desktop_launch().unwrap();
    launch.bind = "127.0.0.1:8791".into();
    assert!(launch.validate_desktop_launch().is_err());
    launch.folderless = false;
    launch.enable_project_effects(project.path()).unwrap();
    assert!(launch.validate_desktop_launch().is_err());
    launch.bind = "127.0.0.1:0".into();
    launch.validate_desktop_launch().unwrap();
    for mode in ["read", "subagents", "spine", "project"] {
        let mut config = DaemonConfig::loopback(home.path());
        config.folderless = true;
        match mode {
            "read" => config.read_only_slice = true,
            "subagents" => config.subagents = true,
            "spine" => config.context_spine = true,
            _ => config.enable_project_effects(project.path()).unwrap(),
        }
        assert!(Daemon::new(config).is_err(), "accepted {mode}");
    }
}

#[tokio::test]
async fn folderless_creation_replay_and_branching_keep_a_null_root() {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    let d = desktop(home.path(), None);
    let capabilities = d.capabilities_report();
    assert_eq!(capabilities["folderless"], true);
    assert_eq!(capabilities["tools"], json!([]));
    assert_eq!(capabilities["enabled_tools"], json!([]));
    assert_eq!(capabilities["effects_workspace"], Value::Null);
    assert!(d.current_mcp_hub().is_none());
    for params in [
        json!({"model":"fixture","cwd":null}),
        json!({"model":"fixture","cwd":null,"control":"wrong"}),
        json!({"model":"fixture","control":"test-ui"}),
        json!({"model":"fixture","cwd":project.path(),"control":"test-ui"}),
    ] {
        assert!(d.new_session(&params).is_err());
    }
    let reply = d
        .handle_request(RpcRequest::new(
            "x",
            "new",
            json!({
                "control":"test-ui","cwd":null,"model":"fixture"
            }),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(reply["session"]["folderless"], true);
    let sid = reply["session"]["session_id"].as_str().unwrap();
    let mut journal = d.open_client_journal(sid).unwrap();
    assert_eq!(journal.meta()["cwd"], Value::Null);
    assert_eq!(journal.meta()["folderless"], true);
    completed_turn(&mut journal);
    drop(d);
    let d = desktop(home.path(), None);
    let attached = d.attach(&json!({"session_id":sid})).unwrap();
    assert_eq!(attached["session"]["folderless"], true);
    assert!(attached["replay"].to_string().contains("First answer"));
    let recent = d
        .settings_request(&json!({"op":"history","control":"test-ui","cwd":null}))
        .await
        .unwrap();
    assert_eq!(recent["sessions"][0]["title"], "First question");
    assert!(d
        .settings_request(&json!({"op":"reference","control":"test-ui","cwd":null}))
        .await
        .is_err());
    for method in SWARM_RPC_METHODS.iter().copied().chain(["subagent_thread"]) {
        let r = d
            .handle_request(RpcRequest::new("x", method, json!({"session_id":sid})))
            .await;
        assert_eq!(r.error.unwrap().code, "no_project");
    }
    let branch = d
        .fork_session(
            &json!({"session_id":sid,"turn_id":"t","boundary":"after"}),
            true,
        )
        .await
        .unwrap();
    let child = d
        .open_client_journal(branch["session_id"].as_str().unwrap())
        .unwrap();
    assert!(child.is_folderless().unwrap());
    assert_eq!(child.meta()["cwd"], Value::Null);
    assert_eq!(child.meta()["parent"], sid);
    let p = desktop(home.path(), Some(project.path()));
    assert!(p.sessions().is_empty());
    assert!(p.attach(&json!({"session_id":sid})).is_err());
    assert!(p
        .fork_session(&json!({"session_id":sid}), false)
        .await
        .is_err());
    assert!(p.load_actor_state(sid).is_err());
}

#[tokio::test]
async fn folderless_continuation_requires_pairing_project_and_idle_source() {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    let wrong = tempdir().unwrap();
    let d = desktop(home.path(), None);
    let p = desktop(home.path(), Some(project.path()));
    for daemon in [&d, &p] {
        daemon.settings.fixture_key("go", "fixture-key");
    }
    let mut select =
        json!({"control":"test-ui","op":"connect","provider":"go","model":"fixture","cwd":null});
    d.settings_request(&select).await.unwrap();
    select["op"] = json!("start");
    d.settings.fixture_key("go", "changed-after-catalog");
    assert!(d.settings_request(&select).await.is_err());
    assert!(d.sessions().is_empty());
    select["op"] = json!("connect");
    d.settings_request(&select).await.unwrap();
    select["op"] = json!("start");
    let start = d.settings_request(&select).await.unwrap();
    let sid = start["session_id"].as_str().unwrap();
    let mut source = d.open_client_journal(sid).unwrap();
    let repeat = d
        .settings_request(&json!({"control":"test-ui","op":"repeat","session_id":sid,"cwd":null}))
        .await
        .unwrap();
    let fresh = d
        .open_client_journal(repeat["session_id"].as_str().unwrap())
        .unwrap();
    assert!(fresh.is_folderless().unwrap());
    assert_eq!(fresh.meta(), source.meta());
    assert_eq!(fresh.meta()["connection"], "go");
    assert_eq!(fresh.meta()["model"], "fixture");
    assert!(!fresh.events()[0].fields.contains_key("connection_identity"));
    assert!(!source.events()[0]
        .fields
        .contains_key("connection_identity"));

    let root = project.path().canonicalize().unwrap();
    let mut request = json!({"op":"project_scope","cwd":root});
    assert!(p.settings_request(&request).await.is_err());
    request["control"] = json!("test-ui");
    assert_eq!(
        p.settings_request(&request).await.unwrap()["effects_workspace"],
        json!(root)
    );
    assert!(p.capabilities_report()["effects_workspace"].is_null());
    let mut request = json!({"op":"continue_in_project","session_id":sid,"cwd":root});
    assert!(p.settings_request(&request).await.is_err());
    request["control"] = json!("test-ui");
    assert!(super::tests::paired(home.path())
        .settings_request(&request)
        .await
        .is_err());
    assert!(d.settings_request(&request).await.is_err());
    request["cwd"] = json!(wrong.path());
    assert!(p.settings_request(&request).await.is_err());
    request["cwd"] = json!(root);
    // An unavailable profile may not borrow another provider's credentials.
    // Keep an empty active entry so this fixture ignores environment keys.
    p.settings.fixture_key("openai", "unrelated-fixture-key");
    p.settings.fixture_key("go", "");
    assert!(p.settings_request(&request).await.is_err());
    p.settings.fixture_key("go", "different-fixture-key");
    let busy = source.try_acquire_turn_lease().unwrap();
    assert!(p.settings_request(&request).await.is_err());
    drop(busy);
    assert!(p.sessions().is_empty());

    source
        .emit(
            "meta",
            json!({"reasoning_effort":"high","untrusted":"ignore"}),
        )
        .unwrap();
    completed_turn(&mut source);
    source.emit("mount", json!({"path":"excluded"})).unwrap();
    source
        .emit("queue_added", json!({"text":"never run","qid":"q"}))
        .unwrap();
    let before = std::fs::read(source.events_path()).unwrap();
    let reply = p.settings_request(&request).await.unwrap();
    assert_eq!(reply["source_session_id"], sid);
    let child_id = reply["session_id"].as_str().unwrap();
    assert_ne!(sid, child_id);
    assert_eq!(std::fs::read(source.events_path()).unwrap(), before);
    assert!(d.open_client_journal(child_id).is_err());
    assert!(d.load_actor_state(child_id).is_err());
    let child = p.open_client_journal(child_id).unwrap();
    assert!(!child.is_folderless().unwrap());
    let meta = child.meta();
    assert_eq!(meta["cwd"], json!(project.path().canonicalize().unwrap()));
    assert_eq!(meta["continued_from"], sid);
    assert_eq!(meta["continued_event_count"], source.event_count());
    assert_eq!(meta["parent"], sid);
    assert!(!meta.contains_key("untrusted"));
    assert!(!child.events()[0].fields.contains_key("connection_identity"));
    for key in ["model", "connection", "reasoning_effort"] {
        assert_eq!(meta[key], source.meta()[key]);
    }
    assert!(p
        .selected_client(child_id, &meta, "fixture")
        .unwrap()
        .is_some());
    p.settings.fixture_key("go", "rotated-fixture-key");
    assert!(p
        .selected_client(child_id, &meta, "fixture")
        .unwrap()
        .is_some());
    p.settings.fixture_key("go", "");
    assert!(p.selected_client(child_id, &meta, "fixture").is_err());
    let rows = child.read_all().unwrap();
    assert_eq!(
        rows.iter().filter_map(|row| row.kind()).collect::<Vec<_>>(),
        ["meta", "turn_start", "user", "assistant", "turn_end"]
    );
    assert!(!child.turn_is_open());
    let ordinary = child.fork("ordinary", None).unwrap();
    assert!(!ordinary.meta().contains_key("continued_from"));
    assert!(!ordinary.meta().contains_key("continued_event_count"));
    assert_eq!(ordinary.meta()["parent"], child_id);
    drop(p);
    let p = desktop(home.path(), Some(project.path()));
    let snapshot = p.attach(&json!({"session_id":child_id})).unwrap();
    assert_eq!(snapshot["session"]["folderless"], false);
    assert!(snapshot["replay"].to_string().contains("First answer"));
    request["session_id"] = json!(child_id);
    assert!(p.settings_request(&request).await.is_err());
    request["session_id"] = json!(sid);
    p.settings.fixture_key("go", "fixture-key");
    source.emit("user", json!({"text":"unfinished"})).unwrap();
    assert!(p.settings_request(&request).await.is_err());
}

#[tokio::test]
async fn folderless_continuation_rechecks_the_current_scope_and_model_before_account_selection() {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    let d = desktop(home.path(), None);
    let p = desktop(home.path(), Some(project.path()));
    p.settings.fixture_key("go", "fixture-key");
    p.settings.fixture_key("openai", "unrelated-fixture-key");
    p.settings.fixture_key("openrouter", "another-profile");
    let active = || p.provider_pool("go").unwrap().active.unwrap();
    let original = active();
    for (id, change) in [
        ("missing", json!({"model":null})),
        ("placeholder", json!({"model":"default"})),
        ("rebound", json!({"cwd":project.path()})),
        ("unknown", json!({"connection":"unknown-provider"})),
        ("another", json!({"connection":"openrouter"})),
        ("changed-model", json!({"model":"fixture-2"})),
    ] {
        let mut source = Journal::new(home.path(), id).unwrap();
        source
            .emit(
                "meta",
                json!({
                    "cwd":null,"folderless":true,"connection":"go","model":"fixture"
                }),
            )
            .unwrap();
        completed_turn(&mut source);
        d.attach(&json!({"session_id":id})).unwrap();
        source.emit("meta", change).unwrap();
        let before = std::fs::read(source.events_path()).unwrap();
        assert!(d.open_client_journal(id).is_err());
        let result = p
            .settings_request(&json!({
                "control":"test-ui","op":"continue_in_project",
                "session_id":id,"cwd":project.path().canonicalize().unwrap()
            }))
            .await;
        assert!(result.is_err(), "unexpected continuation for {id}");
        assert_eq!(std::fs::read(source.events_path()).unwrap(), before);
        assert!(p.sessions().is_empty());
        assert_eq!(active(), original);
    }
}

#[tokio::test]
async fn folderless_recovery_owns_the_turn_and_never_promotes_queued_work() {
    let home = tempdir().unwrap();
    let mut d = desktop(home.path(), None);
    d.config.provider_base_url.clear();
    d.config.provider_api_key.clear();
    let sid = d
        .new_session(&json!({"control":"test-ui","cwd":null,"model":"fixture"}))
        .unwrap()
        .session_id;
    let mut journal = d.open_client_journal(&sid).unwrap();
    journal.emit("turn_start", json!({"turn_id":"t1"})).unwrap();
    journal
        .emit("user", json!({"turn_id":"t1","text":"Keep this question"}))
        .unwrap();
    journal
        .emit("provider_request", json!({"turn_id":"t1","request_id":"r"}))
        .unwrap();
    journal.emit("queue_added", json!({
        "qid":"q1", "cqid":"q1", "state":"queued", "queued_ts":1, "queued_by":"client",
        "text":"Never send on recovery", "has_media":false, "origin_session":sid, "replayed":false
    })).unwrap();
    let snap = d.attach(&json!({"session_id":sid})).unwrap();
    assert_eq!(snap["recovery_required"], true);
    assert_eq!(snap["queue"][0]["state"], "queued");
    let event = snap["recovery"]["last_event_n"].as_u64().unwrap();
    let request = json!({
        "session_id":sid, "control":"test-ui",
        "expected_turn_id":snap["recovery"]["turn_id"], "expected_event_n":event
    });
    let before = journal.read_all().unwrap();
    let lease = journal.try_acquire_turn_lease().unwrap();
    let held = d.recover(&request).await.unwrap_err();
    assert_eq!(held.kind(), std::io::ErrorKind::WouldBlock);
    drop(lease);
    for (field, invalid) in [
        ("control", Value::Null),
        ("control", json!("wrong")),
        ("expected_turn_id", json!("t0")),
        ("expected_event_n", json!(event - 1)),
        ("expected_last_event_n", json!(event - 1)),
        ("settlements", json!({"x":"unknown"})),
    ] {
        let mut bad = request.clone();
        bad[field] = invalid;
        assert!(d.recover(&bad).await.is_err(), "{field}");
    }
    journal.refresh().unwrap();
    assert_eq!(journal.read_all().unwrap(), before);
    let reply = d
        .handle_request(RpcRequest::new("x", "recover", request.clone()))
        .await
        .result
        .unwrap();
    assert_eq!(
        reply,
        json!({
            "session_id":sid,"turn_id":"t1","acknowledged":true,"closed_open_turn":true,
            "through_n":event+1,"settlements":[],"recovery_required":false
        })
    );
    assert!(d.recover(&request).await.is_err());
    journal.refresh().unwrap();
    let after = journal.read_all().unwrap();
    assert_eq!(after.len(), before.len() + 2);
    assert_eq!(&after[..before.len()], before.as_slice());
    assert_eq!(after[before.len()].kind(), Some("turn_end"));
    assert_eq!(
        after[before.len()].get("reason"),
        Some(&json!("interrupted"))
    );
    assert_eq!(
        after[before.len() + 1].kind(),
        Some(kepik_core::RECOVERY_ACKNOWLEDGED_KIND)
    );
    let reopened = desktop(home.path(), None)
        .attach(&json!({"session_id":sid}))
        .unwrap();
    assert_eq!(reopened["recovery_required"], false);
    assert_eq!(reopened["queue"], snap["queue"]);
    assert!(reopened["replay"]
        .to_string()
        .contains("Keep this question"));
}

#[tokio::test]
async fn folderless_recovery_rechecks_the_attached_reply_under_lease() {
    let home = tempdir().unwrap();
    let d = desktop(home.path(), None);
    let sid = d
        .new_session(&json!({"control":"test-ui","cwd":null,"model":"fixture"}))
        .unwrap()
        .session_id;
    let mut journal = d.open_client_journal(&sid).unwrap();
    journal.emit("turn_start", json!({"turn_id":"t1"})).unwrap();
    let user = journal
        .emit("user", json!({"turn_id":"t1","text":"First"}))
        .unwrap();
    let mut request = json!({"session_id":sid,"control":"test-ui","expected_turn_id":"t1","expected_event_n":user.n()});
    d.ensure_session_actor(&sid).unwrap();
    journal
        .emit("turn_end", json!({"turn_id":"t1","reason":"done"}))
        .unwrap();
    journal.emit("turn_start", json!({"turn_id":"t2"})).unwrap();
    let latest = journal
        .emit("user", json!({"turn_id":"t2","text":"Second"}))
        .unwrap();
    assert!(d.recover(&request).await.is_err());
    request["expected_event_n"] = json!(latest.n());
    assert!(d.recover(&request).await.is_err());
    // An unexpected workspace effect is outside chat recovery's authority.
    let action = journal
        .emit(
            "action",
            json!({"turn_id":"t2","call_id":"c","tool":"read"}),
        )
        .unwrap();
    request["expected_turn_id"] = json!("t2");
    request["expected_event_n"] = json!(action.n());
    let before = journal.read_all().unwrap();
    assert!(d.recover(&request).await.is_err());
    journal.refresh().unwrap();
    assert_eq!(journal.read_all().unwrap(), before);
    assert!(journal.turn_is_open());
}

#[tokio::test]
async fn folderless_scope_is_immutable_even_when_the_session_is_cached() {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    let d = desktop(home.path(), None);
    let p = desktop(home.path(), Some(project.path()));
    let sid = d
        .new_session(&json!({"control":"test-ui","cwd":null,"model":"fixture"}))
        .unwrap()
        .session_id;
    let mut journal = d.open_client_journal(&sid).unwrap();
    d.ensure_session_actor(&sid).unwrap();
    journal.emit("meta", json!({"cwd":project.path()})).unwrap();
    let before = std::fs::read(journal.events_path()).unwrap();
    assert!(d.load_actor_state(&sid).is_err());
    assert!(p.load_actor_state(&sid).is_err());
    assert!(d
        .send_actor_queue(&sid, Some("ignored".into()), None, None, None)
        .await
        .is_err());
    assert!(d
        .send_actor_set_model(&sid, "fixture2".into())
        .await
        .is_err());
    assert!(d
        .send_actor_chat(&sid, "ignored".into(), None, None, None)
        .await
        .is_err());
    assert_eq!(std::fs::read(journal.events_path()).unwrap(), before);
    for (id, meta) in [
        ("implicit", json!({"cwd":null})),
        ("bad", json!({"folderless":false,"cwd":null})),
        ("missing", json!({"folderless":true})),
        ("mixed", json!({"folderless":true,"cwd":project.path()})),
    ] {
        Journal::new(home.path(), id)
            .unwrap()
            .emit("meta", meta)
            .unwrap();
        assert!(d.open_client_journal(id).is_err());
        assert!(p.open_client_journal(id).is_err());
    }
}
