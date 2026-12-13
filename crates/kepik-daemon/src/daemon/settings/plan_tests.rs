use super::tests::paired;
use super::*;

#[tokio::test]
async fn plan_choices_bind_to_the_specific_key_and_never_switch_to_metered_api() {
    let root = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    {
        let mut keys = d.settings.keys.lock().unwrap();
        keys.insert("minimax".into(), "sk-api-fixture".into());
        keys.insert("minimax-plan".into(), "sk-api-fixture".into());
    }
    let connect = json!({"control":"test-ui","op":"connect","provider":"minimax-plan"});
    assert!(d.settings_request(&connect).await.is_err());
    let mut manual = connect.clone();
    manual["model"] = json!("MiniMax-M4");
    assert!(d.settings_request(&manual).await.is_err());
    let save = json!({"control":"test-ui","op":"save_key","provider":"minimax-plan","key":"sk-api-fixture"});
    assert!(d.settings_request(&save).await.is_err());
    d.settings
        .keys
        .lock()
        .unwrap()
        .insert("minimax-plan".into(), "sk-cp-fixture".into());
    let info = d.settings_request(&connect).await.unwrap();
    assert!(!info.to_string().contains("fixture"));
    assert_eq!(info["models"][0]["id"], "MiniMax-M4");
    assert_eq!(info["models"][1]["id"], "MiniMax-M3.1-Flash");
    let start = json!({"control":"test-ui","op":"start","provider":"minimax-plan","model":"MiniMax-M4","cwd":cwd.path()});
    let mut wrong = start.clone();
    wrong["provider"] = json!("minimax");
    assert!(d.settings_request(&wrong).await.is_err());
    let reply = d.settings_request(&start).await.unwrap();
    let sid = reply["session_id"].as_str().unwrap();
    let meta = d.open_client_journal(sid).unwrap().meta();
    assert_eq!(meta["connection"], "minimax-plan");
    assert!(!json!(meta).to_string().contains("fixture"));
    assert!(d
        .selected_client(sid, &meta, "MiniMax-M4")
        .unwrap()
        .is_some());
    d.settings
        .keys
        .lock()
        .unwrap()
        .insert("minimax-plan".into(), "sk-api-fixture".into());
    assert!(d.selected_client(sid, &meta, "MiniMax-M4").is_err());
    assert!(d.compatible_client("minimax").is_ok());
}

#[tokio::test]
async fn subscription_choices_are_explicit_and_do_not_need_a_remote_catalog() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    for (provider, key, model) in [
        ("alibaba-plan", "sk-sp-fixture", "qwen3.7-plus"),
        ("qwen-plan", "sk-sp-fixture", "qwen4-max"),
        ("kimi", "fixture", "k3.1-pro"),
        ("kimi-cn", "fixture", "k3.1-pro"),
    ] {
        d.settings
            .keys
            .lock()
            .unwrap()
            .insert(provider.into(), key.into());
        let reply = d
            .settings_request(&json!({"control":"test-ui","op":"connect","provider":provider}))
            .await
            .unwrap();
        let preset = reply["presets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == provider)
            .unwrap();
        assert_eq!(preset["plan"], true);
        assert!(preset["billing"].is_string());
        assert_eq!(reply["models"][0]["id"], model);
        assert!(!reply.to_string().contains("fixture"));
    }
}

#[tokio::test]
async fn restricted_plan_is_removable_but_cannot_be_used_or_migrated() {
    let root = tempfile::tempdir().unwrap();
    let d = paired(root.path());
    d.settings
        .keys
        .lock()
        .unwrap()
        .insert("zai".into(), "fixture".into());
    let mut request = json!({"control":"test-ui","op":"connect","provider":"zai","model":"glm-5.4","key":"fixture"});
    for op in ["connect", "save_key", "start"] {
        request["op"] = json!(op);
        assert!(d.settings_request(&request).await.is_err());
    }
    assert!(d
        .selected_client(
            "s_test",
            json!({"connection":"zai"}).as_object().unwrap(),
            "glm-5.4"
        )
        .is_err());
    request["op"] = json!("forget_key");
    d.settings_request(&request).await.unwrap();
    assert!(d.settings.saved("zai").is_none());
    assert!(d.settings.saved("zai-api").is_none());
}
