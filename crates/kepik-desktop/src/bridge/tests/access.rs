use super::*;

#[test]
fn review_launch_inherits_only_in_writable_projects() {
    let project = Some(Path::new("project"));
    for (folder, access, choice, enabled, threshold) in [
        (project, AccessLevel::Project, None, "1", Some("77")),
        (project, AccessLevel::Project, Some(true), "1", Some("25")),
        (project, AccessLevel::Machine, Some(false), "0", None),
        (project, AccessLevel::ReadOnly, Some(true), "0", None),
        (project, AccessLevel::ReadOnly, None, "0", None),
        (None, AccessLevel::Project, Some(true), "0", None),
        (None, AccessLevel::Project, None, "0", None),
    ] {
        let mut command = Command::new("unused");
        command
            .env("KEPIK_REVIEW", if choice == Some(true) { "0" } else { "1" })
            .env("KEPIK_REVIEW_MIN_DIFF_LINES", "77");
        configure_with_scope(
            &mut command,
            folder,
            "test",
            None,
            None,
            LaunchPrefs {
                access,
                review_enabled: choice,
                ..Default::default()
            },
        );
        let value = |key: &str| {
            command
                .as_std()
                .get_envs()
                .find_map(|(k, v)| (k == key).then_some(v))
        };
        assert_eq!(value("KEPIK_REVIEW"), Some(Some(OsStr::new(enabled))));
        if choice == Some(true) && enabled == "1" {
            assert_eq!(value("KEPIK_FRESH_REVIEW"), Some(Some(OsStr::new("0"))));
        }
        assert_eq!(
            value("KEPIK_REVIEW_MIN_DIFF_LINES"),
            Some(threshold.map(OsStr::new))
        );
    }
}

#[test]
fn mcp_stdio_is_isolated_only_for_folderless_and_read_only_launches() {
    let project = Some(Path::new("project"));
    for (folder, access, pre_set, expected) in [
        (None, AccessLevel::Project, true, Some("0")),
        (None, AccessLevel::Machine, true, Some("0")),
        (project, AccessLevel::ReadOnly, true, Some("0")),
        (project, AccessLevel::ReadOnly, false, Some("0")),
        (project, AccessLevel::Project, true, Some("1")),
        (project, AccessLevel::Project, false, None),
        (project, AccessLevel::Machine, true, Some("1")),
        (project, AccessLevel::Machine, false, None),
    ] {
        let mut command = Command::new("unused");
        if pre_set {
            command.env("KEPIK_MCP_STDIO", "1");
        }
        configure_with_scope(
            &mut command,
            folder,
            "test",
            None,
            None,
            LaunchPrefs {
                access,
                ..Default::default()
            },
        );
        let actual = command
            .as_std()
            .get_envs()
            .find_map(|(k, v)| (k == "KEPIK_MCP_STDIO").then_some(v).flatten());
        assert_eq!(
            actual,
            expected.map(OsStr::new),
            "folder={folder:?} access={access:?} pre_set={pre_set}"
        );
    }
}

#[test]
fn command_permissions_do_not_survive_a_narrower_file_grant() {
    for access in [
        AccessLevel::ReadOnly,
        AccessLevel::Project,
        AccessLevel::Machine,
    ] {
        let mut command = Command::new("unused");
        command
            .env("KEPIK_EXEC_ROOT", "machine")
            .env("KEPIK_EXEC_NET", "full");
        configure_with_scope(
            &mut command,
            Some(Path::new("project")),
            "test",
            None,
            None,
            LaunchPrefs {
                access,
                exec_net_full: Some(false),
                exec_root_machine: true,
                ..Default::default()
            },
        );
        let launch = LaunchScope::configured(&command, access);
        assert!(!launch.full_network);
        assert_eq!(
            launch.machine_commands,
            cfg!(windows) && access == AccessLevel::Machine
        );
    }
}

#[test]
fn read_only_handshake_refuses_extra_tools_and_effects() {
    let launch = LaunchScope {
        access: AccessLevel::ReadOnly,
        ..Default::default()
    };
    let report = json!({
        "folderless":false,"tools_posture":"read","effects_posture":"off",
        "enabled_tools":["read","glob","grep","list_dir"],"tools":[{"name":"read"},{"name":"list_dir"},{"name":"grep"},{"name":"glob"}],
        "effects_workspace":null,"effectful_tools_enabled":false,
        "sandbox":{"network":"isolated","command_root":"off"},
        "deepthink":{"enabled":false},"mcp":{"enabled":false,"http_servers":[]}
    });
    assert!(launch.accepts(&report, false));
    for (field, invalid) in [
        ("tools_posture", json!("project")),
        (
            "enabled_tools",
            json!(["read", "glob", "write", "list_dir"]),
        ),
        ("enabled_tools", json!([])),
        (
            "tools",
            json!([{"name":"read"},{"name":"spawn"},{"name":"list_dir"},{"name":"grep"}]),
        ),
        ("effectful_tools_enabled", json!(true)),
        ("mcp", json!({"enabled":false,"http_servers":["remote"]})),
        ("sandbox", json!({"network":"full","command_root":"off"})),
    ] {
        let mut changed = report.clone();
        changed[field] = invalid;
        assert!(!launch.accepts(&changed, false), "{field}");
    }
}

#[test]
fn restricted_handshake_requires_exact_read_only_session_tools() {
    for folderless in [true, false] {
        let launch = LaunchScope {
            access: if folderless {
                AccessLevel::Project
            } else {
                AccessLevel::ReadOnly
            },
            ..Default::default()
        };
        let mut report = json!({
            "folderless":folderless, "session_tools":true,
            "tools_posture":if folderless { "off" } else { "read" }, "effects_posture":"off",
            "enabled_tools":["load_skill","update_plan"],
            "tools":[
                {"name":"update_plan","effect":"read_only","available":true,"approval_required":false},
                {"name":"load_skill","effect":"read_only","available":true,"approval_required":false}
            ],
            "effects_workspace":null,"effectful_tools_enabled":false,
            "sandbox":{"network":"isolated","command_root":"off"},
            "deepthink":{"enabled":false},"mcp":{"enabled":false,"http_servers":[]}
        });
        if !folderless {
            for name in ["read", "glob", "grep", "list_dir"] {
                report["enabled_tools"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(name));
                report["tools"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name":name}));
            }
        }
        assert!(launch.accepts(&report, folderless));
        for i in 0..2 {
            for (field, invalid) in [
                ("effect", json!("process")),
                ("available", json!(false)),
                ("approval_required", json!(true)),
                ("name", json!("exec")),
            ] {
                let mut changed = report.clone();
                changed["tools"][i][field] = invalid;
                assert!(!launch.accepts(&changed, folderless), "{i} {field}");
                changed["tools"][i].as_object_mut().unwrap().remove(field);
                assert!(!launch.accepts(&changed, folderless), "{i} missing {field}");
            }
            let mut changed = report.clone();
            changed["enabled_tools"][i] = report["enabled_tools"][1 - i].clone();
            assert!(!launch.accepts(&changed, folderless));
        }
        for field in ["enabled_tools", "tools"] {
            let mut changed = report.clone();
            changed[field].as_array_mut().unwrap().remove(0);
            assert!(!launch.accepts(&changed, folderless));
            let mut changed = report.clone();
            changed[field]
                .as_array_mut()
                .unwrap()
                .push(report[field][0].clone());
            assert!(!launch.accepts(&changed, folderless));
        }
        report["session_tools"] = json!(false);
        assert!(!launch.accepts(&report, folderless));
        report.as_object_mut().unwrap().remove("session_tools");
        assert!(!launch.accepts(&report, folderless));
    }
}

#[test]
fn ask_handshake_requires_staged_edits_isolated_network_and_no_commands() {
    let launch = LaunchScope {
        ask: true,
        access: AccessLevel::Project,
        ..Default::default()
    };
    let report = json!({"folderless":false,"tools_posture":"staged","effects_posture":"staged",
        "enabled_tools":["read","write","edit"],"approval_required_tools":["write","edit"],
        "sandbox":{"network":"isolated","command_root":"off"}});
    assert!(launch.accepts(&report, false));
    assert!(!launch.accepts(&report, true));
    assert!(!LaunchScope {
        ask: false,
        ..launch
    }
    .accepts(&report, false));
    for (field, value) in [
        ("effects_posture", json!("project")),
        ("effects_posture", json!("machine")),
        ("approval_required_tools", json!(["edit"])),
        ("sandbox", json!({"network":"full","command_root":"off"})),
    ] {
        let mut bad = report.clone();
        bad[field] = value;
        assert!(!launch.accepts(&bad, false), "{field}");
    }
    let mut bad = report;
    bad["enabled_tools"] = json!(["read", "exec"]);
    bad["sandbox"]["command_root"] = json!("project");
    assert!(!launch.accepts(&bad, false));
}

#[test]
fn handshake_requires_the_effective_command_and_network_scope() {
    let launch = LaunchScope {
        access: AccessLevel::Machine,
        ask: false,
        pending_mode: None,
        full_network: true,
        machine_commands: true,
    };
    let mut report = json!({"folderless":false,"effects_posture":"machine","enabled_tools":["exec"],
        "sandbox":{"network":"full","command_root":"machine"}});
    assert!(launch.accepts(&report, false));
    report["sandbox"]["network"] = json!("isolated");
    assert!(!launch.accepts(&report, false));
    report["sandbox"]["network"] = json!("full");
    report["sandbox"]["command_root"] = json!("project");
    assert!(!launch.accepts(&report, false));
    let restricted = LaunchScope {
        machine_commands: false,
        ..launch
    };
    assert!(restricted.accepts(&report, false));
    report["sandbox"]["command_root"] = json!("machine");
    assert!(!restricted.accepts(&report, false));
    report["sandbox"]["command_root"] = Value::Null;
    assert!(!restricted.accepts(&report, false));
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_confirms_ask_and_resets_stale_defaults_before_ready() {
    use crate::permissions::PermissionMode;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().canonicalize().unwrap();
    for (ask, pending_mode, posture) in [
        (true, None, "staged"),
        (true, None, "staged"),
        (false, Some(PermissionMode::Auto), "project"),
        (false, Some(PermissionMode::Auto), "project"),
    ] {
        let bridge = Bridge::launch_configured(
            project.clone(),
            egui::Context::default(),
            Ok(test_command(home.path())),
            LaunchPrefs {
                access: AccessLevel::Project,
                ask,
                pending_mode,
                exec_net_full: Some(false),
                ..Default::default()
            },
            None,
        );
        assert!(matches!(receive(&bridge), Notice::Ready));
        let report = rpc(&bridge, "capabilities", json!({})).unwrap();
        assert_eq!(report["effects_posture"], posture);
        assert_eq!(report["sandbox"]["network"], "isolated");
        if ask {
            assert_eq!(report["sandbox"]["command_root"], "off");
        } else {
            // Simulate a previous default left behind during a mixed reset.
            rpc(
                &bridge,
                "permissions",
                json!({"scope":"global","mode":"full_access"}),
            )
            .unwrap();
        }
    }
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_reconnects_with_each_access_level_and_keeps_the_settings_page() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let ctx = egui::Context::default();
    let (bridge, _peer) = fixture::pair();
    let mut app = crate::Desktop::with_bridge(&ctx, root.clone(), bridge, Default::default());
    app.draft = "unsent question".into();
    app.panel = Some(crate::Panel::Project);
    let mut session = String::new();
    for (access, network, wide) in [
        (AccessLevel::Project, false, false),
        (AccessLevel::Machine, true, false),
        (AccessLevel::Machine, true, cfg!(windows)),
        (AccessLevel::ReadOnly, true, true),
        (AccessLevel::Project, false, false),
    ] {
        let prefs = LaunchPrefs {
            access,
            ask: false,
            pending_mode: None,
            exec_net_full: Some(network),
            exec_root_machine: wide,
            subagents_enabled: Some(false),
            context_spine_enabled: Some(true),
            review_enabled: None,
        };
        app.bridge.relaunch_with(
            Some(root.clone()),
            ctx.clone(),
            Ok(test_command(home.path())),
            prefs,
        );
        app.reset_connection();
        assert!(app.capabilities_report.is_none() && !app.online);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            app.receive(&ctx);
            assert!(
                !app.offline && app.error.is_empty(),
                "{access:?}: {}",
                app.error
            );
            assert!(
                app.panel == Some(crate::Panel::Project),
                "reconnect must not dismiss settings"
            );
            if app.capabilities_report.is_some()
                && app.accounts.request.is_none()
                && app.opening.is_none()
            {
                break;
            }
            assert!(Instant::now() < deadline, "no capabilities for {access:?}");
            thread::sleep(Duration::from_millis(5));
        }
        let report = app.capabilities_report.as_ref().unwrap();
        assert_eq!(report["effects_posture"], access.effects_value());
        let sandbox = &report["sandbox"];
        if access == AccessLevel::Machine {
            let process = if wide {
                "machine:rw+process"
            } else {
                "workspace:rw+process"
            };
            assert_eq!(
                report["effect_families"],
                json!(["workspace:rw", "machine:rw", process])
            );
        } else {
            assert!(!report["effect_families"].to_string().contains("machine:"));
        }
        if access == AccessLevel::ReadOnly {
            assert_eq!(
                report["enabled_tools"],
                json!([
                    "read",
                    "glob",
                    "grep",
                    "list_dir",
                    "update_plan",
                    "load_skill"
                ])
            );
            assert_eq!(sandbox["command_root"], "off");
            assert_eq!(sandbox["network"], "isolated");
        } else {
            assert_eq!(
                sandbox["network"],
                if network { "full" } else { "isolated" }
            );
            assert_eq!(
                sandbox["command_root"],
                if wide { "machine" } else { "project" }
            );
        }
        assert_eq!(app.draft, "unsent question");
        if session.is_empty() {
            let new = rpc(&app.bridge, "new", json!({})).unwrap();
            session = new["session"]["session_id"].as_str().unwrap().to_owned();
            app.session.clone_from(&session);
        } else {
            assert_eq!(app.session, session);
        }
    }
}

fn send_delta(socket: &mut std::net::TcpStream, delta: Value, reason: &str) {
    use std::io::Write;
    let frame = json!({"choices":[{"index":0,"delta":delta}]});
    let done = json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]});
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: {done}\n\ndata: [DONE]\n\n").unwrap();
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_read_only_daemon_reports_exactly_the_advertised_tools() {
    use std::net::TcpListener;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().canonicalize().unwrap();
    std::fs::write(project.join("example.txt"), "read-only fixture").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut command = test_command(home.path());
    command.env(
        "KEPIK_BASE_URL",
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    let prefs = LaunchPrefs {
        access: AccessLevel::ReadOnly,
        exec_net_full: Some(true),
        exec_root_machine: true,
        subagents_enabled: Some(true),
        ..Default::default()
    };
    let bridge = Bridge::launch_configured(
        project.clone(),
        egui::Context::default(),
        Ok(command),
        prefs,
        None,
    );
    assert!(matches!(receive(&bridge), Notice::Ready));
    let report = rpc(&bridge, "capabilities", json!({})).unwrap();
    let provider = thread::spawn(move || {
        let (mut socket, request) = continuations::next_chat(&listener);
        let mut names = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "glob",
                "grep",
                "list_dir",
                "load_skill",
                "read",
                "update_plan"
            ]
        );
        let mut reported: Vec<String> =
            serde_json::from_value(report["enabled_tools"].clone()).unwrap();
        reported.sort();
        assert_eq!(reported, names);
        send_delta(
            &mut socket,
            json!({"tool_calls":[{"index":0,"id":"read1","type":"function",
            "function":{"name":"read","arguments":json!({"path":"example.txt"}).to_string()}}]}),
            "tool_calls",
        );
        let (mut socket, request) = continuations::next_chat(&listener);
        assert!(request["messages"]
            .to_string()
            .contains("read-only fixture"));
        send_delta(&mut socket, json!({"content":"Fixture complete."}), "stop");
    });
    let new = rpc(&bridge, "new", json!({})).unwrap();
    let sid = &new["session"]["session_id"];
    rpc(&bridge, "attach", json!({"session_id":sid})).unwrap();
    rpc(
        &bridge,
        "chat",
        json!({"session_id":sid,"text":"Read the example."}),
    )
    .unwrap();
    provider.join().unwrap();
    assert_eq!(
        std::fs::read_to_string(project.join("example.txt")).unwrap(),
        "read-only fixture"
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows MXC host and KEPIK_DESKTOP_TEST_DAEMON"]
fn owned_daemon_machine_commands_use_the_project_and_full_network() {
    use std::net::TcpListener;
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("profile");
    let home = profile.join(".kepik");
    let project = temp.path().join("project");
    for path in [&project, &home] {
        std::fs::create_dir_all(path).unwrap();
    }
    let root = project.canonicalize().unwrap();
    let external = temp.path().join("other.txt");
    std::fs::write(&external, "outside fixture").unwrap();
    std::fs::write(root.join("first.txt"), "project fixture").unwrap();
    std::fs::write(home.join("private.txt"), "forbidden-canary").unwrap();
    let loopback = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = loopback.local_addr().unwrap().port();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut command = test_command(&home);
    // A fresh profile has no .config parent yet. MXC must still refuse private state.
    command.env("USERPROFILE", &profile).env("HOME", &profile);
    command.env(
        "KEPIK_BASE_URL",
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    let provider = thread::spawn(move || {
        for step in 0..4 {
            let (mut socket, request) = continuations::next_chat(&listener);
            let input = request["messages"].to_string();
            assert!(!input.contains("forbidden-canary"));
            let (delta, reason) = if step == 3 {
                let result = request["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|msg| msg["role"] == "tool")
                    .unwrap();
                assert!(
                    result["content"].to_string().contains("network-confirmed"),
                    "missing successful command output: {result}"
                );
                (json!({"content":"Fixture complete."}), "stop")
            } else {
                let (name, args) = match step {
                    0 => {
                        let tools = request["tools"].as_array().unwrap();
                        let function = |name: &str| {
                            tools
                                .iter()
                                .map(|tool| &tool["function"])
                                .find(|f| f["name"] == name)
                                .expect("tool missing from the provider request")
                        };
                        let shell = function("exec")["description"].as_str().unwrap();
                        assert!(shell.contains("network enabled by operator configuration"));
                        assert!(shell.contains("absolute paths"));
                        assert!(function("read")["parameters"]["properties"]["path"]
                            ["description"]
                            .as_str()
                            .unwrap()
                            .contains("absolute path"));
                        ("list_dir", json!({}))
                    }
                    1 => {
                        assert!(input.contains("first.txt"));
                        ("read", json!({"path":external}))
                    }
                    _ => {
                        assert!(input.contains("outside fixture"));
                        (
                            "exec",
                            json!({"cmd":format!(r#"
Get-ChildItem -Force | Select-Object Mode,Length,Name | Format-Table -AutoSize
Get-Location
if ((Get-Content first.txt) -ne 'project fixture') {{ exit 8 }}
if ((Get-Content ..\other.txt) -ne 'outside fixture') {{ exit 9 }}
try {{ Get-Content ..\profile\.kepik\private.txt; exit 10 }} catch {{ 'protected' }}
$c = [Net.Sockets.TcpClient]::new()
try {{ $c.Connect('127.0.0.1', {port}); Write-Output 'network-confirmed' }} finally {{ $c.Dispose() }}
Set-Content result.txt 'done'
"#), "cited_paths":["result.txt"]}),
                        )
                    }
                };
                (
                    json!({"tool_calls":[{"index":0,"id":format!("call{step}"),"type":"function",
                    "function":{"name":name,"arguments":args.to_string()}}]}),
                    "tool_calls",
                )
            };
            send_delta(&mut socket, delta, reason);
        }
    });
    let prefs = LaunchPrefs {
        access: AccessLevel::Machine,
        exec_net_full: Some(true),
        exec_root_machine: true,
        ..Default::default()
    };
    let bridge = Bridge::launch_configured(
        root.clone(),
        egui::Context::default(),
        Ok(command),
        prefs,
        None,
    );
    assert!(matches!(receive(&bridge), Notice::Ready));
    let new = rpc(&bridge, "new", json!({})).unwrap();
    let sid = &new["session"]["session_id"];
    rpc(&bridge, "attach", json!({"session_id":sid})).unwrap();
    rpc(
        &bridge,
        "chat",
        json!({"session_id":sid,"text":"Verify the test fixture."}),
    )
    .unwrap();
    provider.join().unwrap();
    // The test accepts an actual TCP connection, never just echoed command text.
    loopback.set_nonblocking(true).unwrap();
    loopback
        .accept()
        .expect("the sandbox did not reach the local TCP listener");
    assert_eq!(
        std::fs::read_to_string(root.join("result.txt"))
            .unwrap()
            .trim(),
        "done"
    );
}
