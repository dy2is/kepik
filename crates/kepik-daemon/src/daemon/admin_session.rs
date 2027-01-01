//! A Windows administrator daemon owns exactly one existing conversation.
//! No TCP listener, session creation, global setting writes or inheritance.
use super::*;

pub(super) fn allows(
    sid: &str,
    request: &RpcRequest,
    gate_session: impl FnOnce() -> Option<String>,
) -> bool {
    let params = &request.params;
    if ["session_id", "sid", "session"].iter().any(|key| {
        params
            .get(*key)
            .is_some_and(|value| value.as_str() != Some(sid))
    }) {
        return false;
    }
    match request.method.as_str() {
        "ping" | "version" | "capabilities" | "theme" | "models" | "tools" | "check_update" => true,
        "settings" => match params["op"].as_str() {
            Some(
                "project_scope"
                | "status"
                | "history"
                | "library"
                | "cancel_pending"
                | "reference"
                | "steps"
                | "compatible_template",
            ) => true,
            // Desktop lists an existing connection without a session ID. Legacy
            // account actions share this op but belong on the standard worker.
            Some("connect") => !matches!(
                params["provider"].as_str(),
                Some("usage" | "forget_router" | "logout")
            ),
            Some("switch_model") => session_id_from(params, "switch_model").is_ok_and(|s| s == sid),
            _ => false,
        },
        // Desktop answers with a gate ID only. Resolve its owner from the
        // daemon's pending gates, independent of any client-provided ID.
        "approve" | "answer" => gate_session().as_deref() == Some(sid),
        "attach" | "detach" | "state" | "history" | "context" | "report" | "replay" | "chat"
        | "interrupt" | "queue" | "queue_cancel" | "queue_edit" | "override_refusal" | "model"
        | "reasoning" | "attachment_preview" | "upload_attachment" | "subagent_thread"
        | "edit_turn" | "recover" => {
            session_id_from(params, &request.method).is_ok_and(|session| session == sid)
        }
        _ => false,
    }
}

impl Daemon {
    /// Called only after Windows has authenticated both local pipe endpoints.
    #[cfg(windows)]
    pub async fn serve_admin_session(
        mut self,
        stream: tokio::net::windows::named_pipe::NamedPipeClient,
        sid: String,
    ) -> io::Result<()> {
        self.config.validate_desktop_launch()?;
        if self.config.workspace_access() != kepik_core::tools::WorkspaceAccess::MachineCommands
            || self.config.sandbox_exec_net() != kepik_core::NetworkMode::Full
            || self.config.read_only_slice
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // Existence and project identity are checked again by attach.
        self.open_client_journal(&sid)?;
        self.admin_session = Some(sid);
        let socket = WebSocketStream::from_raw_socket(
            stream,
            tokio_tungstenite::tungstenite::protocol::Role::Server,
            Some(
                WebSocketConfig::default()
                    .max_message_size(Some(MAX_WEBSOCKET_MESSAGE_BYTES))
                    .max_frame_size(Some(MAX_WEBSOCKET_MESSAGE_BYTES)),
            ),
        )
        .await;
        let daemon = Arc::new(self);
        let result = daemon.clone().serve_socket(socket).await;
        let drain = daemon.drain(std::time::Duration::from_secs(30)).await;
        result.and(drain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::Role;

    struct AdminSocket {
        client: WebSocketStream<tokio::io::DuplexStream>,
        server: tokio::task::JoinHandle<io::Result<()>>,
        next_id: u64,
    }

    impl AdminSocket {
        async fn open(mut daemon: Daemon, sid: &str) -> Self {
            daemon.admin_session = Some(sid.to_owned());
            let (client, server) = tokio::io::duplex(262144);
            let client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
            let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
            Self {
                client,
                server: tokio::spawn(Arc::new(daemon).serve_socket(server)),
                next_id: 0,
            }
        }

        async fn rpc(&mut self, method: &str, params: Value) -> Value {
            self.next_id += 1;
            let req = json!({"req_id":self.next_id,"method":method,"params":params});
            self.client
                .send(Message::Text(req.to_string().into()))
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Message::Text(text) = self.client.next().await.unwrap().unwrap() {
                        let reply: Value = serde_json::from_str(&text).unwrap();
                        if reply["req_id"] == self.next_id {
                            break reply;
                        }
                    }
                }
            })
            .await
            .unwrap()
        }

        async fn close(mut self) {
            self.client.close(None).await.unwrap();
            // Keep the read side open for the server's WebSocket close reply.
            tokio::time::timeout(std::time::Duration::from_secs(5), self.server)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
    }

    async fn machine(state: &std::path::Path, work: &std::path::Path, sid: &str) -> Daemon {
        let mut config = DaemonConfig::loopback(state);
        config.enable_machine_effects(work).unwrap();
        config.set_sandbox_exec_net(kepik_core::NetworkMode::Full);
        config.sandbox_exec_root_machine = cfg!(windows);
        let mut daemon = Daemon::new(config).unwrap();
        daemon.settings = Arc::new(settings::Settings::new(state, Some("test-ui".into())));
        for id in [sid, "elsewhere"] {
            let reply = daemon
                .handle_request(RpcRequest::new(
                    "new",
                    "new",
                    json!({"session_id":id, "model":"gpt-6.2-sol", "cwd":work}),
                ))
                .await;
            assert!(reply.error.is_none());
        }
        daemon
            .permissions_request(&json!({"session_id":sid,"mode":"ask"}))
            .await
            .unwrap();
        daemon
    }

    #[tokio::test]
    async fn admin_socket_attaches_one_chat_without_changing_its_saved_mode() {
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let sid = "sess_selected";
        let daemon = machine(state.path(), work.path(), sid).await;
        let mut socket = AdminSocket::open(daemon, sid).await;
        for (index, (method, params)) in [
            ("capabilities", json!({})),
            ("attach", json!({"session_id":sid})),
            ("attach", json!({"session_id":"elsewhere"})),
            (
                "set_session_permissions",
                json!({"session_id":sid,"mode":"full_access"}),
            ),
            ("new", json!({})),
            ("settings", json!({"op":"repeat","session_id":sid})),
            ("chat", json!({"session_id":"elsewhere"})),
        ]
        .into_iter()
        .enumerate()
        {
            let response = socket.rpc(method, params).await;
            let result = &response["result"];
            match index {
                0 => assert_eq!(result["effects_posture"], "machine"),
                1 => {
                    assert_eq!(result["permissions"]["administrator"], true);
                    assert_eq!(result["permissions"]["mode"], "full_access");
                    assert_eq!(result["permissions"]["override"], "ask");
                    assert_eq!(result["queue"], json!([]));
                    assert_eq!(result["pending_gates"], json!([]));
                }
                _ => assert_eq!(response["error"]["code"], "admin_scope"),
            }
        }
        socket.close().await;
        let normal = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        let saved = normal
            .permissions_request(&json!({"session_id":sid}))
            .await
            .unwrap();
        assert_eq!(saved["administrator"], false);
        assert_eq!(saved["mode"], "ask");
    }

    #[tokio::test]
    async fn admin_socket_opens_refreshes_and_switches_models_only_in_the_attached_chat() {
        // Keep the entire socket protocol exercise portable. Hosts without
        // DPAPI keep a newly saved account in the saving process only.
        exercise_admin_catalog(false).await;
    }

    #[tokio::test]
    #[cfg_attr(not(windows), ignore = "requires Windows DPAPI or WSL interop")]
    async fn admin_socket_reloads_the_standard_workers_protected_account() {
        exercise_admin_catalog(true).await;
    }

    async fn exercise_admin_catalog(cross_process_store: bool) {
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let sid = "sess_selected";
        let daemon = machine(state.path(), work.path(), sid).await;
        let settings = Arc::clone(&daemon.settings);
        let mut socket = AdminSocket::open(daemon, sid).await;
        let mut switch = json!({
            "op":"switch_model", "provider":"minimax-plan", "control":"test-ui",
            "session_id":sid, "model":"MiniMax-M4", "cwd":work.path()
        });
        let before = socket.rpc("settings", switch.clone()).await;
        assert_eq!(before["error"]["code"], NOT_ATTACHED_CODE);
        let attached = socket.rpc("attach", json!({"session_id":sid})).await;
        assert_eq!(attached["result"]["permissions"]["administrator"], true);

        if cross_process_store {
            let mut config = DaemonConfig::loopback(state.path());
            config.folderless = true;
            let mut standard = Daemon::new(config).unwrap();
            standard.settings = Arc::new(settings::Settings::new(
                state.path(),
                Some("standard".into()),
            ));
            let account = standard
                .settings_request(&json!({
                    "op":"save_key", "provider":"minimax-plan", "control":"standard",
                    "key":"sk-cp-fixture", "cwd":null
                }))
                .await
                .unwrap();
            assert!(!account.to_string().contains("sk-cp-fixture"));
            assert!(state.path().join("account-keys.dpapi").is_file());
        } else {
            settings.fixture_key("minimax-plan", "sk-cp-fixture");
        }
        let missing_login = socket
            .rpc(
                "settings",
                json!({
                    "op":"connect", "provider":"chatgpt", "control":"test-ui"
                }),
            )
            .await;
        assert_eq!(missing_login["error"]["code"], "settings");
        assert!(missing_login["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Connect ChatGPT"));

        // Desktop opens the picker without a model or session ID.
        let mut connect = json!({"op":"connect","provider":"minimax-plan","control":"test-ui"});
        for refresh in [false, true] {
            if refresh {
                connect["refresh"] = json!(true);
                connect["manual_reload"] = json!(true);
            }
            let catalog = socket.rpc("settings", connect.clone()).await;
            assert_eq!(catalog["result"]["models"][0]["id"], "MiniMax-M4");
            assert!(!catalog.to_string().contains("sk-cp-fixture"));
        }
        let cancel = json!({"op":"cancel_pending","request_id":999,"control":"test-ui"});
        assert_eq!(socket.rpc("settings", cancel).await["result"], json!({}));

        let mut missing = switch.clone();
        missing.as_object_mut().unwrap().remove("session_id");
        let mut other = switch.clone();
        other["session_id"] = json!("elsewhere");
        for request in [missing, other] {
            let denied = socket.rpc("settings", request).await;
            assert_eq!(denied["error"]["code"], "admin_scope");
        }
        let mut unpaired = switch.clone();
        unpaired["control"] = json!("wrong");
        let denied = socket.rpc("settings", unpaired).await;
        assert_eq!(denied["error"]["code"], "settings");

        let selected = socket.rpc("settings", switch.clone()).await;
        assert_eq!(selected["result"]["accepted"], true);
        assert_eq!(selected["result"]["session_id"], sid);
        assert_eq!(selected["result"]["provider"], "minimax-plan");
        assert_eq!(selected["result"]["model"], "MiniMax-M4");
        let detached = socket.rpc("detach", json!({"session_id":sid})).await;
        assert_eq!(detached["result"]["detached"], true);
        switch["model"] = json!("MiniMax-M3.1-Flash");
        let after = socket.rpc("settings", switch).await;
        assert_eq!(after["error"]["code"], NOT_ATTACHED_CODE);
        socket.close().await;

        let normal = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        let chosen = normal.open_client_journal(sid).unwrap().meta();
        assert_eq!(chosen["model"], "MiniMax-M4");
        assert_eq!(chosen["connection"], "minimax-plan");
        let untouched = normal.open_client_journal("elsewhere").unwrap().meta();
        assert_eq!(untouched["model"], "gpt-6.2-sol");
        assert!(!untouched.contains_key("connection"));
        let saved = normal
            .permissions_request(&json!({"session_id":sid}))
            .await
            .unwrap();
        assert_eq!(saved["administrator"], false);
        assert_eq!(saved["mode"], "ask");
    }

    #[test]
    fn admin_channel_binds_attachments_and_effects_to_one_existing_session() {
        let permit = |method: &str, params: Value| {
            let req = serde_json::from_value(json!({"req_id": 1,"method":method,"params":params}))
                .unwrap();
            allows("selected", &req, || None)
        };
        for method in ["approve", "answer"] {
            let req = RpcRequest::new("q", method, json!({"gate_id":"g1", "decision":"deny"}));
            assert!(allows("selected", &req, || Some("selected".to_owned())));
            assert!(!allows("selected", &req, || Some("other".to_owned())));
            assert!(!allows("selected", &req, || None));
        }
        for method in [
            "attach",
            "chat",
            "queue",
            "interrupt",
            "recover",
            "edit_turn",
        ] {
            assert!(permit(method, json!({"session_id":"selected"})));
            assert!(!permit(method, json!({"session_id":"other"})));
            assert!(!permit(
                method,
                json!({"session_id":"selected","sid":"other"})
            ));
            assert!(!permit(method, json!({})));
        }
        for method in [
            "new",
            "fork",
            "fork_at_turn",
            "permissions",
            "set_session_permissions",
            "shutdown",
            "unknown",
        ] {
            assert!(!permit(method, json!({"session_id":"selected"})));
        }
        for op in [
            "project_scope",
            "steps",
            "reference",
            "compatible_template",
            "cancel_pending",
        ] {
            assert!(permit("settings", json!({"op":op})));
        }
        for provider in ["usage", "forget_router", "logout"] {
            assert!(!permit(
                "settings",
                json!({"op":"connect", "provider":provider})
            ));
        }
        for op in [
            "save_key",
            "add_account",
            "save_provider",
            "preview_provider",
            "remove_account",
            "set_model_override",
            "start",
        ] {
            for method in ["settings", "providers"] {
                assert!(!permit(method, json!({"op":op})), "{method} {op}");
            }
        }
        assert!(!permit("settings", json!({"op":"continue_in_project"})));
        assert!(!permit("settings", json!({"op":"repeat"})));
    }
}
