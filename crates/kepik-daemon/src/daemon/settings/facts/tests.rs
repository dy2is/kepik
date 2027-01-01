use super::super::tests::paired;
use super::*;

#[tokio::test]
async fn unanswered_facts_are_not_permissions_or_capabilities() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = paired(dir.path());
    let meta = json!({"model":"org/vision-reasoner","connection":"go"});
    let model = meta["model"].as_str().unwrap();
    let current = || daemon.session_model(meta.as_object().unwrap(), model);
    let unknown = current();
    assert!(unknown.reasoning().is_none());
    assert_eq!(unknown.inputs().send, InputPolicy::default());
    let mut edit = json!({"op":"set_model_override","provider":"go","model":model,
        "override":{"vision":false,"audio":true,"file":true,"reasoning":true},"control":"test-ui"});
    daemon.providers_request(&edit).await.unwrap();
    let own = current();
    assert!(own.inputs().images_refused);
    assert_eq!(
        own.inputs().send,
        InputPolicy {
            vision: false,
            audio: true,
            video: false,
            file: true
        }
    );
    assert_eq!(
        own.describe_inputs()["audio"],
        json!({"value":true,"source":"person","sendable":true})
    );
    assert_eq!(
        own.reasoning().unwrap().levels(),
        &kepik_core::provider::chat_reasoning::ReasoningLevel::STANDARD
    );
    let other = daemon.session_model(meta.as_object().unwrap(), "org/other");
    assert_eq!(other.inputs().send, InputPolicy::default());
    edit["override"] = json!({"vision":null,"audio":null,"file":null,"reasoning":null});
    daemon.providers_request(&edit).await.unwrap();
    assert_eq!(current().inputs().send, InputPolicy::default());
    assert!(current().reasoning().is_none());
    edit["provider"] = json!("unknown");
    assert!(daemon.providers_request(&edit).await.is_err());
}

#[test]
fn old_facts_do_not_cross_provider_or_model_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = paired(dir.path());
    let mut meta = json!({"model":"m","connection":"go","model_facts":{
        "provider":"go","model":"m","reasoning_levels":["low"],"audio":true,"vision":false
    }});
    let prior = daemon.session_model(meta.as_object().unwrap(), "m");
    assert!(prior.reasoning().is_some());
    assert!(prior.inputs().send.audio);
    assert!(prior.inputs().send.vision);
    assert!(!prior.inputs().images_refused);
    assert_eq!(prior.describe_inputs()["vision"]["source"], "service");
    assert!(daemon
        .session_model(meta.as_object().unwrap(), "n")
        .reasoning()
        .is_none());
    meta["connection"] = json!("openrouter");
    assert!(
        !daemon
            .session_model(meta.as_object().unwrap(), "m")
            .inputs()
            .send
            .audio
    );
}

#[test]
fn disabling_tools_selects_text_history_without_changing_the_protocol() {
    let client =
        ProviderClient::with_direct_protocol("http://127.0.0.1:8080", "", ProviderProtocol::OpenAi)
            .unwrap();
    assert!(!ProviderClient::text_only_route(Some(&client), "brief"));
    let disabled = client.without_tools();
    assert!(ProviderClient::text_only_route(Some(&disabled), "brief"));
    assert_eq!(
        disabled.resolved_protocol("brief").unwrap(),
        ProviderProtocol::OpenAi
    );
}

#[test]
fn background_detection_never_replaces_a_newer_picker_result() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = paired(dir.path());
    let pool = daemon.provider_pool("go").unwrap();
    let result = |vision| kepik_core::provider::DiscoveredModels {
        models: vec![json!({"id":"m","vision":vision})],
        ..Default::default()
    };
    daemon.settings.add_detected("go", &pool, result(true));
    daemon.settings.add_detected("go", &pool, result(false));
    assert_eq!(daemon.reported_row("go", "m").unwrap()["vision"], true);
    assert!(daemon.reported_row("go", "missing").is_none());
}

#[tokio::test]
async fn native_levels_are_read_only_but_native_input_settings_are_editable() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = paired(dir.path());
    let mut p = json!({"op":"set_model_override","control":"test-ui","provider":"anthropic","model":"m",
        "override":{"reasoning_levels":["low","max"]}});
    assert!(daemon.settings_request(&p).await.is_err());
    p["override"] = json!({"audio":true,"file":true});
    daemon.settings_request(&p).await.unwrap();
    let meta = json!({"connection":"anthropic","model":"m"});
    let model = daemon.session_model(meta.as_object().unwrap(), "m");
    assert!(model.inputs().send.file);
    assert!(!model.inputs().send.audio);
    assert_eq!(model.describe_inputs()["audio"]["source"], "person");
    assert_eq!(model.describe_inputs()["audio"]["sendable"], false);
    assert_eq!(
        daemon
            .settings
            .project_models("anthropic", &[json!({"id":"m"})])[0]["reasoning_configurable"],
        false
    );
}

#[tokio::test]
async fn gemini_levels_come_from_the_documentation_until_the_person_sets_them() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = paired(dir.path());
    let model = "gemini-4-neon";
    let state = |model: &str, effort: &str| {
        let meta = json!({"connection":"google","model":model,"reasoning_effort":effort});
        daemon.describe_reasoning("s", meta.as_object().unwrap())
    };
    let documented = state(model, "xhigh");
    assert_eq!(
        documented["choices"],
        json!(["default", "low", "medium", "high", "xhigh"])
    );
    assert_eq!(documented["default"], "high");
    assert_eq!(documented["effort"], "xhigh");
    assert_eq!(documented["origin"], "verified");
    assert_eq!(documented["configurable"], true);
    assert!(documented["field"].is_null());
    // A level the model does not list is never shown as set.
    assert_eq!(state(model, "minimal")["override"], "default");
    let unknown = state("gemini-2.5-pro", "high");
    assert_eq!(unknown["reasoning_protocol"], "gemini");
    assert_eq!(unknown["supported"], false);
    assert_eq!(unknown["choices"], json!([]));

    let listed = [json!({"id":model}), json!({"id":"gemini-2.5-pro"})];
    let rows = daemon.settings.project_models("google", &listed);
    assert_eq!(rows[0]["reasoning_protocol"], "gemini");
    assert_eq!(rows[1]["reasoning_protocol"], "gemini");
    assert_eq!(
        rows[0]["reasoning_levels"],
        json!(["low", "medium", "high", "xhigh"])
    );
    assert_eq!(rows[0]["reasoning_default"], "high");
    assert_eq!(rows[0]["reasoning_origin"], "verified");
    assert!(rows[0].get("reasoning_field").is_none());
    assert!(rows[1].get("reasoning_levels").is_none());
    // The same name on another service proves nothing about it.
    let other = daemon.settings.project_models("go", &listed);
    assert!(other[0].get("reasoning_protocol").is_none());
    assert!(other[0].get("reasoning_levels").is_none());

    let set = |model: &str, change: Value| {
        let edit = json!({"op":"set_model_override","control":"test-ui","provider":"google",
            "model":model,"override":change});
        let daemon = daemon.clone();
        async move { daemon.settings_request(&edit).await }
    };
    let unlisted = "gemini-4-neon-unlisted";
    let reply = set(unlisted, json!({"reasoning":true})).await.unwrap();
    assert_eq!(reply["row"]["reasoning_protocol"], "gemini");
    assert_eq!(reply["row"]["reasoning"], true);
    assert!(reply["row"]["reasoning_levels"].is_null());
    assert_eq!(state(unlisted, "high")["choices"], json!([]));
    set(unlisted, json!({"reasoning_levels":["low"]}))
        .await
        .unwrap();
    assert_eq!(state(unlisted, "low")["choices"], json!(["default", "low"]));
    set(model, json!({"reasoning":true})).await.unwrap();
    assert_eq!(state(model, "high")["choices"], documented["choices"]);
    for refused in [
        json!({"reasoning_levels":["none","low"]}),
        json!({"reasoning_levels":["max"]}),
        json!({"reasoning_levels":["on"]}),
        json!({"reasoning_field":"reasoning_effort"}),
    ] {
        assert!(set(model, refused.clone()).await.is_err(), "{refused}");
    }
    set(model, json!({"reasoning_levels":["minimal","low"]}))
        .await
        .unwrap();
    let own = state(model, "minimal");
    assert_eq!(own["choices"], json!(["default", "minimal", "low"]));
    assert_eq!(own["effort"], "minimal");
    assert_eq!(own["origin"], "manual");
    let row = daemon.settings.project_models("google", &listed)[0].take();
    assert_eq!(row["reasoning_origin"], "manual");
    assert_eq!(
        row["reported"]["reasoning_levels"],
        rows[0]["reasoning_levels"]
    );
    assert!(row.get("reasoning_field").is_none());

    set("gemini-2.5-pro", json!({"reasoning_levels":["low"]}))
        .await
        .unwrap();
    assert_eq!(
        state("gemini-2.5-pro", "low")["choices"],
        json!(["default", "low"])
    );

    // "Does not reason" removes the documented levels from the route as well.
    set(model, json!({"reasoning_levels":null,"reasoning":false}))
        .await
        .unwrap();
    assert_eq!(state(model, "high")["supported"], false);
    daemon.settings.fixture_key("google", "synthetic-key");
    let meta = json!({"connection":"google","model":model});
    let route = || {
        daemon
            .turn_route("s", meta.as_object().unwrap(), model)
            .unwrap()
            .client
    };
    assert!(route().chat_reasoning(model).is_none());
    set(model, json!({"reasoning":null})).await.unwrap();
    assert_eq!(state(model, "high")["origin"], "verified");
    assert_eq!(route().chat_reasoning(model).unwrap().levels().len(), 4);
}
