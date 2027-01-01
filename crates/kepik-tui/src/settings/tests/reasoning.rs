use super::*;
use crate::state::{ComposerEffectsPosture, ComposerEffort, ComposerMetadata};

fn open() -> Settings {
    let mut settings = Settings::new(Prefs::default(), "Test".into(), 120, true);
    settings.open_effort();
    settings
}

fn reply() -> Value {
    json!({"model":"my-model", "provider":"studio", "session_id":"abc", "supported":true,
        "levels":["none","low","high","max"],"default":"high","origin":"reported",
        "choices":["default","none","low","high","max"],"override":"default","effort":"high",
        "configurable":true})
}

fn composer() -> Option<ComposerMetadata> {
    Some(ComposerMetadata {
        model_revision: 10,
        effects_posture: ComposerEffectsPosture::Project,
        planned_effort: Some(ComposerEffort::Low),
        inputs: None,
    })
}

fn choose(s: &mut Settings, label: &str) -> Action {
    s.index = s
        .rows()
        .iter()
        .position(|row| row.label == label)
        .unwrap_or_else(|| panic!("Cannot find {label}"));
    key(s, KeyCode::Enter)
}

fn value(s: &Settings, name: &str) -> String {
    s.rows()
        .into_iter()
        .find(|r| r.label == name)
        .unwrap()
        .value
}

fn request(action: Action) -> Value {
    let Action::Request(params) = action else {
        panic!("Missing settings request")
    };
    params
}

fn setup(details: &Value) -> Settings {
    let mut settings = Settings::new(Prefs::default(), "Test".into(), 120, true);
    settings.provider = "studio".into();
    settings.update(&json!({"models":[details],"overrides":{}}));
    key(&mut settings, KeyCode::F(6));
    settings
}

#[test]
fn effort_uses_the_listed_choices_and_highlights_override_not_effective_level() {
    let mut s = open();
    let mut c = composer();
    assert!(s.receive_reasoning(&reply(), "abc", Some("my-model"), &mut c));
    assert_eq!(c.unwrap().planned_effort, Some(ComposerEffort::High));
    assert_eq!(s.index, 0);
    assert_eq!(value(&s, "Auto (High)"), "Selected");
    assert_eq!(value(&s, "High"), "");
    assert_eq!(
        s.rows()
            .iter()
            .map(|r| r.label.as_str())
            .collect::<Vec<_>>(),
        [
            "Auto (High)",
            "No reasoning",
            "Low",
            "High",
            "Maximum",
            "Set reasoning levels..."
        ]
    );
    assert!(matches!(choose(&mut s,"No reasoning"), Action::Effort(level) if level=="none"));
    assert_eq!(value(&s, "Auto (High)"), "Selected", "wait for the daemon");
    let mut changed = reply();
    changed["override"] = json!("none");
    changed["effort"] = json!("none");
    s.receive_reasoning(&changed, "abc", Some("my-model"), &mut c);
    assert_eq!(s.index, 1);
    assert_eq!(value(&s, "No reasoning"), "Selected");
    assert_eq!(c.unwrap().planned_effort, Some(ComposerEffort::None));
}

#[test]
fn unrelated_effort_cannot_select_another_session_or_change_the_composer() {
    for (field, value) in [("session_id", "other"), ("model", "other")] {
        let mut s = open();
        let mut changed = reply();
        changed[field] = json!(value);
        let mut c = composer();
        assert!(s.receive_reasoning(&changed, "abc", Some("my-model"), &mut c));
        assert_eq!(c, composer());
        assert_eq!(s.rows().len(), 1);
        assert!(s.message.contains("changed"));
        assert!(matches!(key(&mut s, KeyCode::Enter), Action::None));
    }
}

#[test]
fn effort_picker_handles_older_daemons_and_new_service_levels() {
    let mut s = open();
    let mut c = None;
    let legacy = json!({"model":"my-model","session_id":"abc","supported":true,"levels":["low","high"],"override":"off"});
    s.receive_reasoning(&legacy, "abc", Some("my-model"), &mut c);
    assert_eq!(value(&s, "Decided by the model"), "Selected");
    assert!(matches!(key(&mut s,KeyCode::Enter),Action::Effort(level) if level == "off"));
    assert_eq!(s.rows().len(), 4);
    let mut newer = reply();
    newer["choices"] = json!(["high", "none", "extended", "max"]);
    newer["origin"] = json!("manual");
    s.receive_reasoning(&newer, "abc", Some("my-model"), &mut c);
    assert!(s.effort_subtitle().contains("set by you"));
    assert_eq!(s.rows()[0].label, "High");
    assert!(matches!(choose(&mut s,"extended"), Action::Effort(level) if level=="extended"));
    assert!(matches!(key(&mut s, KeyCode::Esc), Action::Close));
}

#[test]
fn unsupported_but_configurable_effort_opens_model_details_without_starting_a_session() {
    let mut s = open();
    let mut c = composer();
    let response = json!({"model":"my-model","session_id":"abc","provider":"studio","supported":false,
        "configurable":true,"choices":[],"effort":null});
    assert!(s.receive_reasoning(&response, "abc", Some("my-model"), &mut c));
    assert_eq!(c.unwrap().planned_effort, None);
    assert_eq!(request(key(&mut s, KeyCode::Enter)), json!({"op":"status"}));
    assert_eq!(s.page_title(), "Model details");
    s.update(&json!({"overrides":{"studio":{"my-model":{"vision":false}}}}));
    assert_eq!(value(&s, "Images"), "No");
    let pending = request(choose(&mut s, "  High"));
    assert_eq!(
        pending,
        json!({"op":"set_model_override","provider":"studio","model":"my-model",
        "override":{"reasoning_levels":["high"]}})
    );
    let ack = json!({"provider":"studio","model":"my-model","row":null,
        "overrides":{"studio":{"my-model":{"vision":false,"reasoning_levels":["high"]}}},
        "reasoning":reply()});
    assert!(!s.receive_reasoning(&ack, "abc", Some("my-model"), &mut c));
    assert!(s.update(&ack).is_none());
    assert_eq!(c.unwrap().planned_effort, Some(ComposerEffort::High));
    assert!(matches!(key(&mut s, KeyCode::Esc), Action::None));
    assert_eq!(s.page_title(), "Reasoning");
    assert_eq!(value(&s, "Auto (High)"), "Selected");
}

/// The daemon's confirmation for the model `id` with these stored choices.
fn saved(s: &mut Settings, row: &Value, stored: &Value) {
    let id = row["id"].as_str().unwrap();
    let ack = json!({"provider":"studio","model":id,"row":row,"overrides":{"studio":{id:stored}}});
    assert!(s.update(&ack).is_none());
}

#[test]
fn model_settings_save_each_change_at_once_and_only_the_touched_key() {
    let row = json!({"id":"exact/Model","vision":true,"reported":{"vision":false},
        "overrides":{"vision":true},"chat":true});
    let mut s = setup(&row);
    let sent = |action, patch: Value| {
        assert_eq!(
            request(action),
            json!({"op":"set_model_override","model":"exact/Model","provider":"studio","override":patch})
        );
    };
    assert_eq!(value(&s, "Images"), "Yes");
    sent(choose(&mut s, "Images"), json!({"vision":false}));
    assert_eq!(value(&s, "Images"), "No", "shown while the request runs");
    // A refusal or a lost connection puts the stored value back.
    s.refused("Not saved".into());
    assert_eq!(value(&s, "Images"), "Yes");
    choose(&mut s, "Images");
    s.update(&json!({"provider":"studio","model":"other","row":null,"overrides":{}}));
    assert!(s.message.contains("confirmation"));
    assert_eq!(value(&s, "Images"), "Yes");

    choose(&mut s, "Images");
    saved(&mut s, &row, &json!({"vision":false}));
    assert_eq!(value(&s, "Images"), "No");
    sent(choose(&mut s, "Images"), json!({"vision":null}));
    let row = json!({"id":"exact/Model","vision":false});
    saved(&mut s, &row, &json!({}));
    assert_eq!(value(&s, "Images"), "Auto");
    assert!(s
        .rows()
        .iter()
        .any(|r| r.label == "Images" && r.hint.contains("service: No")));

    sent(
        choose(&mut s, "  Maximum"),
        json!({"reasoning_levels":["max"]}),
    );
    saved(&mut s, &row, &json!({"reasoning_levels":["max"]}));
    sent(
        choose(&mut s, "  Low"),
        json!({"reasoning_levels":["low","max"]}),
    );
    saved(&mut s, &row, &json!({"reasoning_levels":["low","max"]}));
    // Leaving the page loses nothing, and nothing is left to save.
    key(&mut s, KeyCode::Esc);
    key(&mut s, KeyCode::F(6));
    assert_eq!(value(&s, "  Low"), "On");
    assert!(!s.rows().iter().any(|r| r.label.contains("Save")));
    sent(
        choose(&mut s, "Reasoning levels"),
        json!({"reasoning_levels":null}),
    );
}

#[test]
fn preview_collects_per_model_overrides_until_save_and_cannot_start_a_chat() {
    let mut s = Settings::new(Prefs::default(), "Test".into(), 120, true);
    s.update(&json!({"profiles":{},"custom_providers":true,"overrides":{}}));
    choose(&mut s, "Add custom provider");
    for (field, value) in [
        ("Provider name", "Test"),
        ("API base URL", "https://unit.invalid/v1"),
    ] {
        choose(&mut s, field);
        s.event(&Event::Paste(value.into()), 80, 24);
        key(&mut s, KeyCode::Enter);
    }
    assert_eq!(
        request(choose(&mut s, "Preview models"))["op"],
        "preview_provider"
    );
    s.update(&json!({"preview_id":"test","preview_models":[{"id":"a"},{"id":"b"}]}));
    for (model, fields) in [
        ("a", &["Video", "Audio", "PDF files"][..]),
        ("b", &["Images", "Tools", "Reasoning"][..]),
    ] {
        choose(&mut s, model);
        for field in fields {
            assert_eq!(value(&s, field), "Auto");
            assert!(matches!(choose(&mut s, field), Action::None));
            assert_eq!(value(&s, field), "Yes");
        }
        key(&mut s, KeyCode::Esc);
    }
    assert_eq!(
        request(choose(&mut s, "Save provider")),
        json!({"op":"save_provider","preview_id":"test",
        "replace":false,"overrides":{"a":{"video":true,"audio":true,"file":true},
        "b":{"vision":true,"tools":true,"reasoning":true}}})
    );
    key(&mut s, KeyCode::Esc);
    assert_eq!(
        request(choose(&mut s, "Preview models"))["op"],
        "preview_provider"
    );
    s.update(&json!({"preview_id":"updated","preview_models":[{"id":"a"}]}));
    assert_eq!(
        request(choose(&mut s, "Save provider"))["overrides"],
        json!({"a":{"video":true,"audio":true,"file":true}})
    );
}

#[test]
fn effort_and_model_details_are_readable_at_compact_and_tall_sizes() {
    let mut s = open();
    s.receive_reasoning(&reply(), "abc", Some("my-model"), &mut None);
    let details = setup(&json!({"id":"exact/Model","vision":false,"audio":true,"chat":true}));
    for (w, h) in [(80, 24), (120, 40)] {
        let picker = screen(&s, w, h, GlyphTier::UnicodeSafe);
        let facts = screen(&details, w, h, GlyphTier::UnicodeSafe);
        println!("{w}x{h}\n{picker}\n{facts}");
        for label in [
            "Reasoning",
            "my-model",
            "reported by the service",
            "Selected",
            "No reasoning",
            "Maximum",
            "Set reasoning levels...",
        ] {
            assert!(picker.contains(label), "{label} missing at {w}x{h}");
        }
        for label in [
            "Model details",
            "exact/Model",
            "Yes cannot add support",
            "Images",
            "service: No",
            "Auto",
            "PDF files",
        ] {
            assert!(facts.contains(label), "{label} missing at {w}x{h}");
        }
    }
}

#[test]
fn native_routes_show_connection_owned_levels_and_leave_media_editable() {
    let mut s = setup(&json!({"id":"native", "reasoning_configurable":false,"tools":true}));
    assert_eq!(value(&s, "Reasoning"), "Automatic");
    assert!(!s.rows().iter().any(|r| r.label == "Reasoning levels"));
    assert!(matches!(choose(&mut s, "Reasoning"), Action::None));
    assert_eq!(
        request(choose(&mut s, "Audio"))["override"],
        json!({"audio":true})
    );

    let mut direct = open();
    let mut state = reply();
    state["provider"] = json!("");
    state["row"] = json!({"id":"my-model","tools":true});
    state["composer"] =
        json!({"inputs":{"vision":{"source":"service","value":false,"sendable":true}}});
    let mut metadata = composer();
    direct.receive_reasoning(&state, "abc", Some("my-model"), &mut metadata);
    assert_eq!(
        metadata.unwrap().inputs.unwrap().images.accepted,
        Some(false)
    );
    choose(&mut direct, "Set reasoning levels...");
    direct.update(&json!({"overrides":{}}));
    for label in ["Images", "Tools"] {
        assert!(direct
            .rows()
            .iter()
            .any(|row| row.label == label && row.hint.contains("Reported by the service")));
    }
    assert_eq!(
        request(choose(&mut direct, "Video"))["provider"],
        "compatible"
    );
}

#[test]
fn an_acknowledgement_after_close_matches_the_active_model_and_revision() {
    let mut c = composer();
    for sid in ["old", "abc"] {
        let mut previous = reply();
        previous["composer"] = json!({"model":"my-model","model_revision":9,"effects_posture":"project",
            "planned_effort":"high"});
        Settings::update_composer(&previous, sid, "my-model", &mut c);
        assert_eq!(c, composer());
    }
    Settings::update_composer(&reply(), "abc", "other", &mut c);
    Settings::update_composer(&reply(), "old", "my-model", &mut c);
    assert_eq!(c, composer());
    Settings::update_composer(&reply(), "abc", "my-model", &mut c);
    assert_eq!(c.unwrap().planned_effort, Some(ComposerEffort::High));
}

#[test]
fn gemini_offers_only_levels_its_fixed_field_can_send() {
    let assert_levels = |s: &Settings| {
        let labels: Vec<_> = s.rows().into_iter().map(|r| r.label).collect();
        let levels: Vec<_> = labels
            .iter()
            .filter(|l| l.starts_with("  "))
            .map(String::as_str)
            .collect();
        assert_eq!(
            levels,
            ["  Minimal", "  Low", "  Medium", "  High", "  Very high"]
        );
        assert!(!labels.iter().any(|label| label.contains("Request field")));
    };
    let row = json!({"id":"model","reasoning_levels":["none","high","max","on","deep"]});
    let mut google = setup(&row);
    google.provider = "google".into();
    assert_levels(&google);
    assert_eq!(
        request(choose(&mut google, "  High"))["override"],
        json!({"reasoning_levels":["high"]})
    );

    let mut default = open();
    let response = json!({"model":"model","session_id":"abc","provider":"","supported":false,
        "reasoning_protocol":"gemini","configurable":true,"choices":[]});
    assert!(default.receive_reasoning(&response, "abc", Some("model"), &mut composer()));
    assert_eq!(
        request(key(&mut default, KeyCode::Enter)),
        json!({"op":"status"})
    );
    default.update(&json!({"overrides":{}}));
    assert_levels(&default);
    assert_eq!(request(choose(&mut default, "  Low"))["provider"], "");
    default.update(&json!({"model":"model","provider":"","row":null,
        "overrides":{"compatible":{"model":{"reasoning_levels":["low"]}}}}));
    assert_eq!(value(&default, "Reasoning levels"), "Manual");
    assert_levels(&default);

    let compatible = setup(&json!({"id":"gemini-4-neon"}));
    assert_eq!(value(&compatible, "Advanced · Request field"), "Auto");
}

#[test]
fn every_request_field_is_offered_and_levels_it_cannot_send_return_to_auto() {
    let row = json!({"id":"model","reasoning_levels":["low","deep"]});
    let mut s = setup(&row);
    let field = "Advanced · Request field";
    let level = |s: &Settings, name: &str| s.rows().iter().any(|r| r.label == name);
    assert!(level(&s, "  deep"), "a level the service lists");
    assert!(!level(&s, "  Reasoning on"));
    choose(&mut s, "  High");
    saved(&mut s, &row, &json!({"reasoning_levels":["high"]}));
    for (expected, on) in [("reasoning_effort", false), ("reasoning", true)] {
        let patch = request(choose(&mut s, field))["override"].clone();
        assert_eq!(patch, json!({"reasoning_field":expected}));
        assert_eq!(
            s.rows()[s.index].label,
            field,
            "the cursor stays on its row"
        );
        assert_eq!(level(&s, "  Reasoning on"), on);
        saved(
            &mut s,
            &row,
            &json!({"reasoning_levels":["high"],"reasoning_field":expected}),
        );
    }
    let hint = |s: &Settings| {
        let rows = s.rows();
        rows.into_iter().find(|r| r.label == field).unwrap().hint
    };
    assert!(hint(&s).contains("return to Auto"), "{}", hint(&s));
    assert_eq!(
        request(choose(&mut s, field))["override"],
        json!({"reasoning_field":"thinking","reasoning_levels":null})
    );
    saved(&mut s, &row, &json!({"reasoning_field":"thinking"}));
    assert!(!level(&s, "  High"), "this field has no levels");
    assert!(!hint(&s).contains("return to Auto"));
    assert_eq!(
        request(choose(&mut s, "  Reasoning on"))["override"],
        json!({"reasoning_levels":["on"]})
    );
}

#[test]
fn a_live_state_updates_the_open_picker_and_the_composer_but_not_the_cursor() {
    let mut view = crate::state::ViewState::new(80, 24);
    view.model = Some("my-model".into());
    view.composer = composer();
    let mut s = open();
    s.receive_reasoning(&reply(), "abc", Some("my-model"), &mut None);
    s.index = 3;
    view.settings = Some(s);
    let mut state = reply();
    state["override"] = json!("low");
    state["effort"] = json!("low");
    state["choices"] = json!(["default", "low", "high"]);
    state["composer"] =
        json!({"inputs":{"vision":{"source":"person","value":true,"sendable":true}}});
    let open_page = |view: &crate::state::ViewState| view.settings.clone().unwrap();
    // The frame as the daemon sends it, to a client that follows "abc".
    let live = |view: &mut crate::state::ViewState, state: &Value| {
        let frame = kepik_types::WireEvent::live("abc", 0, "reasoning", state.clone());
        crate::ProjectionReducer::default().reduce(&frame, view, &crate::Theme::load());
    };
    for other in ["session_id", "model"] {
        let mut foreign = state.clone();
        foreign[other] = json!("other");
        live(&mut view, &foreign);
        assert_eq!(view.composer, composer());
        assert_eq!(value(&open_page(&view), "Auto (High)"), "Selected");
    }
    live(&mut view, &state);
    let shown = open_page(&view);
    assert_eq!(value(&shown, "Low"), "Selected");
    assert_eq!(shown.rows()[shown.index].label, "High");
    let metadata = view.composer.unwrap();
    assert_eq!(metadata.planned_effort, Some(ComposerEffort::Low));
    assert_eq!(metadata.inputs.unwrap().images.accepted, Some(true));

    // A choice in flight waits for its own reply.
    view.settings.as_mut().unwrap().waiting = true;
    live(&mut view, &reply());
    assert_eq!(value(&open_page(&view), "Low"), "Selected");
}

#[test]
fn a_new_provider_survives_a_lost_connection() {
    let mut s = Settings::new(Prefs::default(), "Test".into(), 120, true);
    s.update(&json!({"profiles":{},"custom_providers":true}));
    assert!(Settings::connection_lost(Some(s.clone())).is_none());
    choose(&mut s, "Add custom provider");
    choose(&mut s, "Provider name");
    s.event(&Event::Paste("My lab".into()), 80, 24);
    key(&mut s, KeyCode::Enter);
    s.waiting = true;
    let s = Settings::connection_lost(Some(s)).unwrap();
    assert!(!s.waiting && s.message.contains("kept"));
    assert!(s.rows().iter().any(|row| row.hint == "My lab"));
}

#[test]
fn reasoning_disabled_explains_why_levels_are_inactive() {
    let mut s =
        setup(&json!({"id":"model","overrides":{"reasoning":false,"reasoning_levels":["high"]}}));
    assert_eq!(value(&s, "  High"), "Inactive");
    assert_eq!(value(&s, "  Low"), "Unavailable");
    assert!(matches!(choose(&mut s, "  Low"), Action::None));
    assert!(s.rows()[s.index].hint.contains("Auto or Yes"));
    assert_eq!(
        request(choose(&mut s, "Reasoning"))["override"],
        json!({"reasoning":null})
    );
    assert_eq!(value(&s, "  High"), "On");
    saved(
        &mut s,
        &json!({"id":"model"}),
        &json!({"reasoning_levels":["high"]}),
    );
    assert_eq!(
        request(choose(&mut s, "  Low"))["override"],
        json!({"reasoning_levels":["low","high"]})
    );
}
