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
    assert_eq!(
        snapshot["composer"],
        json!({"effects_posture": "staged", "model": "fixture-model", "model_revision": revision})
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
