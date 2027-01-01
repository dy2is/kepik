use super::{Daemon, DaemonConfig};
use kepik_types::RpcRequest;
use serde_json::{json, Value};

async fn rpc(daemon: &Daemon, method: &str, params: Value) -> Value {
    let response = daemon
        .handle_request(RpcRequest::new(method, method, params))
        .await;
    assert!(response.error.is_none(), "{method}: {:?}", response.error);
    response.result.unwrap()
}

#[tokio::test]
async fn attach_and_model_updates_share_the_durable_selection_boundary() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
    rpc(
        &daemon,
        "new",
        json!({"cwd": workspace.path(), "session_id": "composer", "model": "gemini-4-neon"}),
    )
    .await;
    let attached = rpc(&daemon, "attach", json!({"session_id": "composer"})).await;
    let first = &attached["composer"];
    assert_eq!(first["effects_posture"], "off");
    assert_eq!(first["model"], attached["model"]);
    assert!(first.get("planned_effort").is_none());
    let mut events = daemon.subscribe_events();

    let mut previous_revision = first["model_revision"].as_u64().unwrap();
    for model in ["gpt-6.2-sol", "gemini-4-neon"] {
        let response = rpc(
            &daemon,
            "model",
            json!({"session_id": "composer", "model": model}),
        )
        .await;
        let composer = &response["composer"];
        let revision = composer["model_revision"].as_u64().unwrap();
        assert!(revision > previous_revision);
        assert_eq!(composer["model"], model);
        assert!(composer.get("planned_effort").is_none());
        let live = events.try_recv().unwrap();
        assert_eq!(live.event, "meta");
        assert_eq!(live.payload["composer"], *composer);
        assert_eq!(live.payload["context_boundary_n"], revision);

        for method in ["attach", "state"] {
            let snap = rpc(
                &daemon,
                method,
                json!({"session_id": "composer", "since_event_n": revision}),
            )
            .await;
            assert_eq!(snap["replay"], json!([]));
            assert_eq!(snap["composer"], *composer);
        }
        previous_revision = revision;
    }
}

#[tokio::test]
async fn staged_metadata_reports_posture_not_session_permissions() {
    let state = tempfile::tempdir().unwrap();
    let staged_root = tempfile::tempdir().unwrap();
    let other_workspace = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config.enable_staged_effects(staged_root.path()).unwrap();
    let daemon = Daemon::new(config).unwrap();
    rpc(
        &daemon,
        "new",
        json!({"cwd": other_workspace.path(), "session_id": "outside", "model": "fixture-model"}),
    )
    .await;
    let snapshot = rpc(&daemon, "attach", json!({"session_id": "outside"})).await;
    let revision = snapshot["composer"]["model_revision"].as_u64().unwrap();
    let unknown = json!({"value":null,"source":null,"sendable":true});
    assert_eq!(
        snapshot["composer"],
        json!({"effects_posture": "staged", "model": "fixture-model", "model_revision": revision,
          "inputs":{"vision":unknown,"video":unknown,"audio":unknown,"file":unknown}})
    );
}

#[tokio::test]
async fn controller_route_omits_main_chat_effort_from_composer_metadata() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::loopback(state.path());
    config
        .configure_deepthink(true, "D2", Some(scratch.path().to_owned()))
        .unwrap();
    config.configure_deepthink_controller(true).unwrap();
    let daemon = Daemon::new(config).unwrap();
    rpc(
        &daemon,
        "new",
        json!({"cwd": workspace.path(), "session_id": "controller", "model": "claude-opus-4-6"}),
    )
    .await;
    let snapshot = rpc(&daemon, "attach", json!({"session_id": "controller"})).await;
    assert!(daemon.deepthink_controller_routes_chat(|| false));
    assert_eq!(snapshot["composer"]["model"], "claude-opus-4-6");
    assert!(snapshot["composer"].get("planned_effort").is_none());
    assert_eq!(scratch.path().read_dir().unwrap().count(), 0);
}

#[tokio::test]
async fn same_model_provider_changes_and_return_to_default_reach_live_clients() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
    rpc(
        &daemon,
        "new",
        json!({"cwd":workspace.path(),"session_id":"switching","model":"shared"}),
    )
    .await;
    let mut events = daemon.subscribe_events();
    for provider in ["go", "openrouter", ""] {
        let response = daemon
            .send_model_choice("switching", "shared".into(), Some(provider.into()))
            .await
            .unwrap();
        let event = events.try_recv().unwrap();
        assert_eq!(event.event, "meta");
        assert_eq!(event.payload["provider"], provider);
        assert_eq!(event.payload["reasoning"]["provider"], provider);
        assert_eq!(response["provider"], provider);
        assert!(event.payload["connection_name"].is_string());
        assert_eq!(
            event.payload["connection_workspace_tools"],
            daemon.connection_workspace_tools(provider, "shared")
        );
        let attached = rpc(&daemon, "attach", json!({"session_id":"switching"})).await;
        assert_eq!(attached["reasoning"]["provider"], provider);
        assert_eq!(attached["composer"], response["composer"]);
    }
}

#[tokio::test]
async fn history_preserves_offsets_without_private_assistant_payloads() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
    rpc(
        &daemon,
        "new",
        json!({"cwd":workspace.path(),"session_id":"displays","model":"fixture"}),
    )
    .await;
    let mut journal = daemon.open_client_journal("displays").unwrap();
    let assistant = journal
        .emit(
            "assistant",
            json!({
                "text": "answer", "thinking": "private-body",
                "thinking_signature": "private-signature",
                "provider_artifacts": {"key":"private-artifact"},
                "tool_calls":[
                    {"id":"a","name":"read","arguments":{"path":"x"},"signature":"private-call"},
                    {"id":"b","name":"read","arguments":"private-malformed"}
                ]
            }),
        )
        .unwrap();
    let start = assistant.n().unwrap();
    journal
        .emit(
            "stream_thinking",
            json!({"event":"thinking","event_n":42,
        "payload":{"text":"private-old","response_id":"q","summary":false}}),
        )
        .unwrap();
    journal.emit("stream_thinking",json!({"event":"thinking","event_n":43,
        "payload":{"text":"display","response_id":"r","summary":false,"reasoning":"raw","signature":"private-secret"}})).unwrap();
    let result = rpc(
        &daemon,
        "history",
        json!({"session_id":"displays","start":start}),
    )
    .await;
    let rows = result["events"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["text"], "answer");
    assert_eq!(
        rows[0]["tool_calls"],
        json!([
            {"id":"a","name":"read","arguments":{"path":"x"}},
            {"id":"b","name":"read"}
        ])
    );
    assert_eq!(rows[0]["kind"], "assistant");
    assert_eq!(rows[0]["n"], start);
    assert_eq!(rows[1]["n"], start + 1);
    assert!(rows[1].get("payload").is_none());
    assert_eq!(rows[2]["payload"]["text"], "display");
    assert!(!result.to_string().contains("private-"));
}
