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
        "settings" => matches!(
            params["op"].as_str(),
            Some("project_scope" | "status" | "history" | "library")
        ),
        // Desktop answers with a gate ID only. Resolve its owner from the
        // daemon's pending gates, independent of any client-provided ID.
        "approve" | "answer" => gate_session().as_deref() == Some(sid),
        "attach" | "detach" | "state" | "history" | "context" | "report" | "replay" | "chat"
        | "interrupt" | "queue" | "queue_cancel" | "queue_edit" | "override_refusal" | "model"
        | "reasoning" | "attachment_preview" | "upload_attachment" | "subagent_thread"
        | "recover" => session_id_from(params, &request.method).is_ok_and(|session| session == sid),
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

    #[tokio::test]
    async fn admin_socket_attaches_one_chat_without_changing_its_saved_mode() {
        use tokio_tungstenite::tungstenite::protocol::Role;
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.enable_machine_effects(work.path()).unwrap();
        config.set_sandbox_exec_net(kepik_core::NetworkMode::Full);
        config.sandbox_exec_root_machine = cfg!(windows);
        let mut daemon = Daemon::new(config).unwrap();
        let sid = "sess_selected";
        for id in [sid, "elsewhere"] {
            let reply = daemon
                .handle_request(RpcRequest::new(
                    "new",
                    "new",
                    json!({"session_id":id, "model":"gpt-6.2-sol", "cwd":work.path()}),
                ))
                .await;
            assert!(reply.error.is_none());
        }
        daemon
            .permissions_request(&json!({"session_id":sid,"mode":"ask"}))
            .await
            .unwrap();
        daemon.admin_session = Some(sid.to_owned());
        let (client, server) = tokio::io::duplex(262144);
        let mut socket = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let task = tokio::spawn(Arc::new(daemon).serve_socket(server));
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
            let req = json!({"req_id":index,"method":method,"params":params});
            socket
                .send(Message::Text(req.to_string().into()))
                .await
                .unwrap();
            let response = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
                        let reply: Value = serde_json::from_str(&text).unwrap();
                        if reply["req_id"] == index {
                            break reply;
                        }
                    }
                }
            })
            .await
            .unwrap();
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
        socket.close(None).await.unwrap();
        // Keep the read side open for the server's WebSocket close reply.
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drop(socket);
        let normal = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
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
        for method in ["attach", "chat", "queue", "interrupt", "recover"] {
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
        assert!(permit("settings", json!({"op":"project_scope"})));
        assert!(!permit("settings", json!({"op":"continue_in_project"})));
        assert!(!permit("settings", json!({"op":"repeat"})));
    }
}
