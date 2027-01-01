use super::*;
use egui::accesskit::{Action, ActionRequest, Node, NodeId, Toggled};

fn app(ctx: &Context) -> (Desktop, bridge::fixture::Peer) {
    ctx.enable_accesskit();
    design::fonts(ctx);
    let (bridge, peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = false;
    app.theme.apply(ctx);
    app.accounts.info = json!({"presets":[
        {"id":"custom-lab","custom":true,"label":"Lab","origin":"http://127.0.0.1:1/v1"},
        {"id":"relay","label":"Relay","origin":"fixture"}
    ],"keys":["custom-lab","relay"],"custom_providers":true});
    (app, peer)
}

fn paint(ctx: &Context, app: &mut Desktop, events: Vec<Event>) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(700., 1800.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| app.paint(ctx))
}

/// The modal scrolls. Paint its actual content without the height cap to
/// count labels below the fold as well as those in the initial viewport.
fn full_page(ctx: &Context, app: &mut Desktop) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(580., 2400.))),
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        CentralPanel::default().show(ctx, |ui| app.model_facts(ui));
    })
}

fn node(out: &FullOutput, name: &str) -> Option<(NodeId, Node)> {
    let tree = out.platform_output.accesskit_update.as_ref()?;
    tree.nodes
        .iter()
        .find(|(_, n)| n.label() == Some(name))
        .cloned()
}

fn checked(out: &FullOutput, name: &str) -> bool {
    let (_, node) = node(out, name).unwrap_or_else(|| panic!("{name}"));
    node.toggled() == Some(Toggled::True)
}

fn click(ctx: &Context, app: &mut Desktop, name: &str) {
    paint(ctx, app, vec![]);
    let out = paint(ctx, app, vec![]);
    let (target, _) = node(&out, name).unwrap_or_else(|| panic!("{name}"));
    let request = ActionRequest {
        action: Action::Click,
        target,
        data: None,
    };
    paint(ctx, app, vec![Event::AccessKitActionRequest(request)]);
}

fn sees(out: &FullOutput, text: &str) -> usize {
    let is = |s: &&egui::epaint::ClippedShape| matches!(&s.shape, Shape::Text(t) if t.galley.text() == text);
    out.shapes.iter().filter(is).count()
}

fn wanted(value: Value) -> Patch {
    value.as_object().unwrap().clone()
}

#[test]
fn a_choice_covers_the_service_and_auto_brings_it_back() {
    let original = json!({"id":"m","vision":false,"reasoning_levels":["low","high"],
        "reasoning_origin":"reported"});
    let mut row = original.clone();
    apply(
        &mut row,
        &wanted(json!({"vision":true,"tools":false,"reasoning_levels":["max"]})),
    );
    assert_eq!(row["vision"], true);
    assert_eq!(row["reasoning_origin"], "manual");
    assert_eq!(
        row["reported"],
        json!({"vision":false,"tools":null,"reasoning_levels":["low","high"],"reasoning_origin":"reported"})
    );
    assert_eq!(service(&row, "vision"), false);
    assert!(chosen(&row, "tools") && service(&row, "tools").is_null());
    // Dropping one choice keeps the other, and an unknown fact is absent again.
    apply(&mut row, &wanted(json!({"vision":true})));
    assert!(row.get("tools").is_none());
    assert_eq!(row["reasoning_levels"], json!(["low", "high"]));
    apply(&mut row, &Patch::new());
    assert_eq!(row, original);
}

#[test]
fn automatic_restores_all_derived_values_including_unknowns() {
    let mut row = json!({"id":"m","reasoning":true,"reasoning_levels":["none","on"],
        "reasoning_field":"thinking","reasoning_origin":"manual",
        "overrides":{"reasoning_field":"thinking"},
        "reported":{"id":"not-this-row","reasoning":null,"reasoning_field":null,
            "reasoning_levels":["low","medium","high"],"reasoning_default":"low","reasoning_origin":"standard"}
    });
    assert!(service(&row, "reasoning").is_null());
    assert_eq!(service(&row, "reasoning_origin"), "standard");
    apply(&mut row, &Patch::new());
    assert_eq!(
        row,
        json!({"id":"m","reasoning_levels":["low","medium","high"],
        "reasoning_origin":"standard","reasoning_default":"low"})
    );
}

#[test]
fn clicks_during_a_request_are_kept_and_a_refusal_shows_the_stored_value() {
    let mut edits = Edits::default();
    let row = json!({"id":"m"});
    edits.add("p", "m", wanted(json!({"vision":true,"audio":true})));
    let sent = edits.next().unwrap();
    assert_eq!(
        sent,
        json!({"op":"set_model_override","provider":"p","model":"m",
            "override":{"vision":true,"audio":true}})
    );
    edits.add("p", "m", wanted(json!({"vision":null,"tools":true})));
    edits.settle(true);
    assert_eq!(
        edits.next().unwrap()["override"],
        json!({"vision":null,"tools":true})
    );
    assert_eq!(edits.over("p", &row)["tools"], true);
    assert!(matches!(edits.over("other", &row), Cow::Borrowed(_)));
    edits.settle(false);
    assert!(edits.next().is_none());
    assert!(matches!(edits.over("p", &row), Cow::Borrowed(_)));
}

#[test]
fn details_of_a_built_in_provider_send_one_choice_and_say_where_values_come_from() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.accounts.models = vec![json!({"id":"m","vision":false,"tools":true})];
    app.picker.source = Some("relay".into());
    app.panel = Some(Panel::Models);
    app.open_model_facts("relay", "m");
    assert!(peer.next().is_none(), "the loaded list is reused");
    // The modal sizes its floating layer in a first, unpainted pass.
    paint(&ctx, &mut app, vec![]);
    let out = paint(&ctx, &mut app, vec![]);
    assert!(sees(&out, tr("Reported by the service")) > 0);
    let whole = full_page(&ctx, &mut app);
    assert_eq!(sees(&whole, tr("Reported by the service")), 2);
    assert_eq!(sees(&whole, tr("Set by you")), 0);
    let auto = format!("{}, {}", tr("Images"), from_service(tr("no")));
    assert!(checked(&out, &auto));

    let yes = format!("{}, {}", tr("Images"), tr("Yes"));
    click(&ctx, &mut app, &yes);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "settings");
    assert_eq!(
        params,
        json!({"op":"set_model_override","provider":"relay","model":"m","override":{"vision":true}})
    );
    // The page stays, shows the choice, and says what the service reported.
    let out = paint(&ctx, &mut app, vec![]);
    assert!(checked(&out, &yes) && !checked(&out, &auto));
    assert_eq!(sees(&out, tr("Set by you")), 1);
    assert_eq!(app.accounts.models[0]["vision"], false, "not confirmed yet");
    let row = json!({"id":"m","vision":true,"tools":true,"overrides":{"vision":true},
        "reported":{"vision":false}});
    peer.reply(
        id,
        &method,
        Ok(json!({"provider":"relay","model":"m","row":row})),
    );
    app.receive(&ctx);
    assert_eq!(app.accounts.models[0], row);
    assert!(app.accounts.info.get("row").is_none() && app.accounts.info.get("model").is_none());
    click(&ctx, &mut app, &auto);
    assert_eq!(
        peer.next().unwrap().2["override"],
        json!({"vision":null}),
        "Auto removes the choice"
    );
}

#[test]
fn an_unrelated_acknowledgement_cannot_replace_the_catalog_or_save_a_choice() {
    for ack in [
        json!({"model":"m","provider":"other","overrides":{},"row":null}),
        json!({"model":"other","provider":"relay","overrides":{},"row":null}),
        json!({"model":"m","provider":"relay","overrides":{},"row":{"id":"other"}}),
        json!({"overrides":{}}),
    ] {
        let ctx = Context::default();
        let (mut app, mut peer) = app(&ctx);
        app.accounts.models = vec![json!({"id":"m"})];
        app.panel = Some(Panel::Models);
        app.picker.source = Some("relay".into());
        app.open_model_facts("relay", "m");
        app.edit_model("relay", "m", wanted(json!({"vision":true})));
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Ok(ack));
        app.receive(&ctx);
        assert!(app.accounts.info.get("overrides").is_none());
        assert_eq!(app.accounts.models, [json!({"id":"m"})]);
        assert_eq!(
            app.accounts.message,
            tr("Could not save this choice. Try again.")
        );
        assert!(app.accounts.edits.next().is_none());
        assert!(peer.next().is_none());
    }
}

#[test]
fn a_refused_choice_returns_to_the_stored_one_with_the_reason() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.accounts.models = vec![json!({"id":"m"})];
    app.picker.source = Some("relay".into());
    app.panel = Some(Panel::Models);
    app.open_model_facts("relay", "m");
    let no = format!("{}, {}", tr("Audio"), tr("No"));
    click(&ctx, &mut app, &no);
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Err("Too many choices.".into()));
    app.receive(&ctx);
    let out = paint(&ctx, &mut app, vec![]);
    assert!(!checked(&out, &no));
    assert_eq!(sees(&out, "Too many choices."), 1);
    assert!(peer.next().is_none(), "never retried on its own");
}

#[test]
fn fixed_provider_levels_stay_read_only_while_media_is_editable() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    let mut value = json!({"models":[{"id":"m","reasoning_levels":["low","high"]}],"preview_models":[{"id":"m"}]});
    let untouched = value.clone();
    apply_connection_policy(&mut value);
    assert_eq!(untouched, value);
    value["reasoning_configurable"] = json!(false);
    apply_connection_policy(&mut value);
    assert_eq!(value["preview_models"][0]["reasoning_configurable"], false);
    app.accounts.models = value["models"].as_array().unwrap().clone();
    app.panel = Some(Panel::Models);
    app.picker.source = Some("relay".into());
    app.open_model_facts("relay", "m");
    paint(&ctx, &mut app, vec![]);
    let out = paint(&ctx, &mut app, vec![]);
    let yes = |caption: &str| format!("{}, {}", tr(caption), tr("Yes"));
    assert!(node(&out, &yes("Images")).is_some());
    assert!(node(&out, &yes("Reasoning")).is_none());
    assert!(node(&out, tr("Advanced")).is_none());
    click(&ctx, &mut app, &yes("Audio"));
    assert_eq!(peer.next().unwrap().2["override"], json!({"audio":true}));
}

#[test]
fn levels_and_the_request_field_can_be_set_for_a_model_outside_the_loaded_list() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.accounts.info["overrides"] = json!({"custom-lab":{"m":{"reasoning_levels":["low"]}}});
    app.open_model_facts("custom-lab", "m");
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(params["op"], "connect");
    peer.reply(id, &method, Ok(json!({"models":[{"id":"other"}]})));
    app.receive(&ctx);
    let level = |name: &str| format!("{}, {}", tr("Reasoning levels"), tr(name));
    let out = paint(&ctx, &mut app, vec![]);
    assert!(checked(&out, &level("Low")) && !checked(&out, &level("Maximum")));
    assert!(node(&out, &level("On")).is_none());

    click(&ctx, &mut app, &level("Maximum"));
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(
        params["override"],
        json!({"reasoning_levels":["low","max"]})
    );
    // An unloaded list has no row to return. The account info has the choice.
    peer.reply(
        id,
        &method,
        Ok(json!({"provider":"custom-lab","model":"m","row":null,
            "overrides":{"custom-lab":{"m":{"reasoning_levels":["low","max"]}}}})),
    );
    app.receive(&ctx);
    let out = paint(&ctx, &mut app, vec![]);
    assert!(checked(&out, &level("Low")) && checked(&out, &level("Maximum")));

    let caption = tr("Request field for the reasoning level");
    let field = format!("{caption}, enable_thinking");
    assert!(node(&out, &field).is_none());
    click(&ctx, &mut app, tr("Advanced"));
    let out = paint(&ctx, &mut app, vec![]);
    let standard = format!("{caption}, {} (reasoning_effort)", tr("Auto"));
    assert!(checked(&out, &standard));
    click(&ctx, &mut app, &field);
    assert_eq!(
        peer.next().unwrap().2["override"],
        json!({"reasoning_field":"enable_thinking","reasoning_levels":null})
    );
}

#[test]
fn chosen_levels_look_like_the_other_chosen_answers() {
    let ctx = Context::default();
    let (mut app, _peer) = app(&ctx);
    app.theme = Theme::new(Color32::BLUE, true, false);
    let set = json!({"vision":true,"reasoning_levels":["low"]});
    app.accounts.models =
        vec![json!({"id":"m","vision":true,"reasoning_levels":["low"],"overrides":set})];
    app.panel = Some(Panel::Models);
    app.picker.source = Some("relay".into());
    app.open_model_facts("relay", "m");
    full_page(&ctx, &mut app);
    let out = full_page(&ctx, &mut app);
    let behind = |text: &str| {
        let center = out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == text => Some((
                t.pos + t.galley.size() * 0.5,
                t.galley.job.sections[0].format.color,
            )),
            _ => None,
        });
        let (center, ink) = center.unwrap();
        let fills = out.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Rect(r) if r.rect.contains(center) && r.fill.a() > 0 => Some(r.fill),
            _ => None,
        });
        (fills.fold(None, |_, fill| Some(fill)).unwrap(), ink)
    };
    let t = app.theme;
    assert_eq!(behind(tr("Low")), (t.primary, t.on_primary));
    assert_eq!(behind(tr("Maximum")), (t.high, t.text));
}

#[test]
fn only_the_native_gemini_protocol_limits_levels_and_fixes_the_request_field() {
    for (source, model, protocol, native) in [
        ("google", "unknown", Value::Null, true),
        ("", "unknown", json!("gemini"), true),
        ("relay", "gemini-4-neon", Value::Null, false),
    ] {
        let ctx = Context::default();
        let (mut app, _peer) = app(&ctx);
        app.accounts.models = vec![json!({"id":model,"reasoning_protocol":protocol})];
        app.panel = Some(Panel::Models);
        app.picker.source = Some(source.into());
        app.open_model_facts(source, model);
        assert_eq!(app.accounts.provider, source);
        let out = full_page(&ctx, &mut app);
        let has = |level: &str| {
            node(
                &out,
                &format!("{}, {}", tr("Reasoning levels"), effort::label(level)),
            )
            .is_some()
        };
        for level in LEVELS {
            assert_eq!(
                has(level),
                !native || !matches!(level, "none" | "max"),
                "{source} {level}"
            );
        }
        assert_eq!(node(&out, tr("Advanced")).is_some(), !native);
    }
}

#[test]
fn configuring_a_default_gemini_session_uses_its_native_route_without_a_catalog() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.session = "here".into();
    app.model = "unlisted".into();
    app.route = "Default".into();
    app.effort = effort::Effort::from_snapshot(&json!({
        "session_id":"here","model":"unlisted","provider":"","configurable":true,
        "reasoning_protocol":"gemini"
    }));
    app.open_model_facts("", "unlisted");
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(params, json!({"op":"status"}));
    peer.reply(
        id,
        &method,
        Ok(json!({"overrides":{"compatible":{"unlisted":{"reasoning_levels":["low"]}}}})),
    );
    app.receive(&ctx);
    let out = full_page(&ctx, &mut app);
    assert!(node(&out, tr("Advanced")).is_none());
    let level = |id| format!("{}, {}", tr("Reasoning levels"), effort::label(id));
    assert!(checked(&out, &level("low")));
    assert!(node(&out, &level("max")).is_none());
    click(&ctx, &mut app, &level("high"));
    let (_, _, params) = peer.next().unwrap();
    assert_eq!(params["provider"], "");
    assert_eq!(params["session_id"], "here");
    assert_eq!(
        params["override"],
        json!({"reasoning_levels":["low","high"]})
    );
}

#[test]
fn the_reasoning_object_offers_on_even_when_the_service_is_silent() {
    for (field, has_on, graded) in [
        ("reasoning", true, true),
        ("reasoning_effort", false, true),
        ("thinking", true, false),
        ("enable_thinking", true, false),
    ] {
        let ctx = Context::default();
        let (mut app, _peer) = app(&ctx);
        app.accounts.models =
            vec![json!({"id":"m","reasoning_field":field,"overrides":{"reasoning_field":field}})];
        app.panel = Some(Panel::Models);
        app.picker.source = Some("relay".into());
        app.open_model_facts("relay", "m");
        let out = full_page(&ctx, &mut app);
        let has = |label: &str| {
            node(&out, &format!("{}, {}", tr("Reasoning levels"), tr(label))).is_some()
        };
        assert_eq!(has("On"), has_on, "{field}");
        assert_eq!(has("High"), graded, "{field}");
        assert!(has("No reasoning"), "{field}");
    }
}

#[test]
fn field_change_resets_only_incompatible_manual_levels() {
    let graded = json!({"overrides":{"reasoning_levels":["low","max"]}});
    let toggle = json!({"overrides":{"reasoning_levels":["none","on"]}});
    for field in ["enable_thinking", "thinking"] {
        assert_eq!(
            field_change(&graded, json!(field)),
            wanted(json!({"reasoning_field":field,"reasoning_levels":null}))
        );
        assert_eq!(
            field_change(&toggle, json!(field)),
            wanted(json!({"reasoning_field":field}))
        );
    }
    assert_eq!(
        field_change(&toggle, json!("reasoning_effort")),
        wanted(json!({"reasoning_field":"reasoning_effort","reasoning_levels":null}))
    );
    assert_eq!(
        field_change(&toggle, Value::Null),
        wanted(json!({"reasoning_field":null}))
    );
    assert_eq!(
        field_change(&graded, json!("reasoning")),
        wanted(json!({"reasoning_field":"reasoning"}))
    );
}

#[test]
fn the_last_level_removed_returns_to_auto_and_unknown_levels_are_offered() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.accounts.models = vec![
        json!({"id":"m","reasoning":true,"reasoning_levels":["ultra"],
        "overrides":{"reasoning_levels":["ultra"]},"reported":{"reasoning_levels":["low","turbo"]}}),
    ];
    app.picker.source = Some("relay".into());
    app.panel = Some(Panel::Models);
    app.open_model_facts("relay", "m");
    let out = paint(&ctx, &mut app, vec![]);
    let caption = tr("Reasoning levels");
    assert!(checked(&out, &format!("{caption}, ultra")));
    assert!(!checked(&out, &format!("{caption}, turbo")));
    let auto = from_service(&format!("{}, turbo", tr("Low")));
    assert!(!checked(&out, &format!("{caption}, {auto}")));
    click(&ctx, &mut app, &format!("{caption}, ultra"));
    assert_eq!(
        peer.next().unwrap().2["override"],
        json!({"reasoning_levels":null})
    );
}

#[test]
fn a_model_said_not_to_reason_offers_no_levels() {
    let ctx = Context::default();
    let (mut app, _peer) = app(&ctx);
    app.accounts.models = vec![json!({"id":"m","reasoning":false})];
    app.picker.source = Some("relay".into());
    app.panel = Some(Panel::Models);
    app.open_model_facts("relay", "m");
    paint(&ctx, &mut app, vec![]);
    let out = full_page(&ctx, &mut app);
    assert_eq!(
        sees(&out, tr("Set Reasoning to Yes to choose its levels.")),
        1
    );
    assert!(node(&out, tr("Advanced")).is_none());
}

#[test]
fn back_from_the_details_returns_to_the_loaded_list() {
    let ctx = Context::default();
    let (mut app, _peer) = app(&ctx);
    app.accounts.models = vec![json!({"id":"m"})];
    app.picker.source = Some("relay".into());
    app.panel = Some(Panel::Models);
    app.open_model_facts("relay", "m");
    app.back();
    assert_eq!(app.panel, Some(Panel::Accounts));
    assert!(app.accounts.entry.is_none() && app.accounts.catalog);
    // The default connection has no page of its own to return to.
    app.picker.source = Some(String::new());
    app.accounts.models = vec![json!({"id":"m"})];
    app.panel = Some(Panel::Models);
    app.open_model_facts("", "m");
    assert_eq!(app.accounts.provider, "compatible");
    app.back();
    assert!(app.accounts.provider.is_empty() && !app.accounts.catalog);
}

#[test]
fn the_active_session_uses_the_confirmed_inputs_even_after_leaving_the_editor() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.session = "here".into();
    app.model = "m".into();
    app.custom_route = Some("custom-lab".into());
    app.accounts.provider = "custom-lab".into();
    app.edit_model("custom-lab", "m", wanted(json!({"audio":true})));
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(params["session_id"], "here");
    app.accounts.provider = "relay".into();
    app.accounts.models = vec![json!({"id":"m","audio":false})];
    let inputs = json!({"audio":{"value":true,"source":"person","sendable":false}});
    peer.reply(id, &method, Ok(json!({
        "provider":"custom-lab","model":"m","row":{"id":"m","audio":true},
        "reasoning":{"session_id":"here","model":"m","supported":true,"choices":["default","low"],"override":"low"},
        "composer":{"inputs":inputs}
    })));
    app.receive(&ctx);
    assert_eq!(app.inputs, inputs);
    assert_eq!(app.effort_label(), tr("Low"));
    assert_eq!(app.accounts.models[0]["audio"], false);
    assert!(app.accounts.info.get("reasoning").is_none());
    assert!(app.accounts.info.get("composer").is_none());
    assert!(peer.next().is_none());

    app.edit_model("relay", "m", wanted(json!({"video":true})));
    let (id, method, params) = peer.next().unwrap();
    assert!(params.get("session_id").is_none());
    peer.reply(
        id,
        &method,
        Ok(json!({
            "provider":"relay","model":"m","row":{"id":"m","video":true},
            "reasoning":{"session_id":"elsewhere","model":"m","override":"high"},
            "composer":{"inputs":{}}
        })),
    );
    app.receive(&ctx);
    assert_eq!(app.accounts.models[0]["video"], true);
    assert_eq!(app.inputs, inputs);
    assert_eq!(app.effort_label(), tr("Low"));
    assert!(peer.next().is_none());
}

#[test]
fn device_switch_with_the_same_model_id_takes_the_new_providers_inputs() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.session = "here".into();
    app.model = "m".into();
    app.custom_route = Some("custom-other".into());
    app.inputs = json!({"vision":{"value":true}});
    let meta = json!({"session":"here","event":"meta","model":"m","provider":"custom-lab",
        "connection_name":"Custom · Lab","connection_workspace_tools":false,
        "composer":{"inputs":{"vision":{"value":false}}},
        "reasoning":{"session_id":"here","model":"m","provider":"custom-lab","override":"high"}
    });
    let mut elsewhere = meta.clone();
    elsewhere["session"] = json!("there");
    peer.push(Notice::Frame(elsewhere));
    app.receive(&ctx);
    assert_eq!(app.custom_route.as_deref(), Some("custom-other"));
    assert_eq!(app.inputs["vision"]["value"], true);
    app.load_effort();
    let (old, method, _) = peer.next().unwrap();
    peer.push(Notice::Frame(meta));
    app.receive(&ctx);
    assert_eq!(app.custom_route.as_deref(), Some("custom-lab"));
    assert_eq!(app.route, "Custom · Lab");
    assert_eq!(app.connection_workspace_tools, Some(false));
    assert_eq!(app.inputs["vision"]["value"], false);
    assert_eq!(app.effort_label(), tr("High"));
    assert!(peer.next().is_none());

    let mut delayed =
        json!({"session_id":"here","model":"m","provider":"custom-other","override":"low"});
    peer.reply(old, &method, Ok(delayed.clone()));
    delayed["event"] = json!("reasoning");
    peer.push(Notice::Frame(delayed.clone()));
    app.receive(&ctx);
    assert_eq!(app.effort_label(), tr("High"));
    delayed["provider"] = json!("custom-lab");
    delayed["composer"] = json!({"inputs":{"vision":{"value":true},"audio":{"value":true}}});
    peer.push(Notice::Frame(delayed.clone()));
    app.receive(&ctx);
    assert_eq!(app.effort_label(), tr("Low"));
    assert_eq!(app.inputs, delayed["composer"]["inputs"]);
    // An older daemon sends the levels alone.
    delayed.as_object_mut().unwrap().remove("composer");
    peer.push(Notice::Frame(delayed));
    app.receive(&ctx);
    assert_eq!(app.inputs["audio"]["value"], true);

    peer.push(Notice::Frame(
        json!({"session":"here","event":"meta","provider":"","model":"m"}),
    ));
    app.receive(&ctx);
    assert!(app.custom_route.is_none() && app.inputs.is_null());
    assert_eq!(app.route, "Default");
    assert_eq!(app.connection_workspace_tools, None);
    assert_eq!(peer.next().unwrap().1, "reasoning");
}

#[test]
fn a_switch_reply_keeps_the_level_without_a_second_request_for_the_same_connection() {
    for (session, model, source, matches) in [
        ("here", "m", "custom-lab", true),
        ("here", "m", "custom-old", false),
        ("other", "m", "custom-lab", false),
        ("here", "old", "custom-lab", false),
    ] {
        let ctx = Context::default();
        let (mut app, mut peer) = app(&ctx);
        app.session = "here".into();
        app.model = "other".into();
        assert!(app.settings(
            json!({"op":"switch_model","provider":"custom-lab","model":"m","session_id":"here"})
        ));
        let (id, method, _) = peer.next().unwrap();
        peer.reply(
            id,
            &method,
            Ok(json!({
                "accepted":true,"session_id":"here","model":"m","provider":"custom-lab",
                "connection_name":"Custom · Lab","custom_provider_id":"custom-lab",
                "composer":{"inputs":{"video":{"value":true}}},
                "reasoning":{"session_id":session,"model":model,"provider":source,
                    "supported":true,"choices":["default","low"],"override":"low"}
            })),
        );
        app.receive(&ctx);
        assert_eq!(app.inputs["video"]["value"], true);
        assert_eq!(app.has_effort(), matches);
        if matches {
            assert_eq!(app.effort_label(), tr("Low"));
            assert!(app.effort.pending.is_none());
        } else {
            assert_eq!(peer.next().unwrap().1, "reasoning");
        }
    }
}

#[test]
fn saving_a_preview_refreshes_only_the_chat_using_that_provider() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.session = "here".into();
    app.model = "m".into();
    app.custom_route = Some("custom-lab".into());
    for id in ["other", "custom-lab"] {
        assert!(app.settings(json!({"op":"save_provider","preview_id":"test"})));
        let (nr, method, _) = peer.next().unwrap();
        peer.reply(nr, &method, Ok(json!({"saved_provider":id})));
        app.receive(&ctx);
        if id == "other" {
            assert!(peer.next().is_none());
        } else {
            let (_, method, params) = peer.next().unwrap();
            assert_eq!(method, "reasoning");
            assert_eq!(params["session_id"], "here");
        }
    }
}

#[test]
fn refreshing_a_session_without_a_row_never_borrows_inputs_from_another_chat() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.session = "s".into();
    app.model = "m".into();
    app.custom_route = Some("custom-lab".into());
    app.inputs = json!({"vision":{"value":false,"source":"service","sendable":true}});
    app.edit_model("custom-lab", "m", wanted(json!({"vision":true})));
    let (id, method, _) = peer.next().unwrap();
    peer.reply(
        id,
        &method,
        Ok(json!({
            "provider":"custom-lab","model":"m","row":null,
            "reasoning":{"session_id":"stale","model":"m","override":"high"},
            "composer":{"inputs":{"wrong":true}}
        })),
    );
    app.receive(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "reasoning");
    assert_eq!(params["session_id"], "s");
    assert!(app.inputs.get("wrong").is_none());
    let inputs = json!({"vision":{"value":true,"source":"person","sendable":true}});
    peer.reply(
        id,
        &method,
        Ok(json!({"session_id":"s","model":"m","composer":{"inputs":inputs}})),
    );
    app.receive(&ctx);
    assert_eq!(app.inputs, inputs);
}

#[test]
fn a_change_to_the_model_in_use_updates_its_notices_and_levels() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    app.session = "s".into();
    app.model = "m".into();
    app.custom_route = Some("custom-lab".into());
    app.inputs = json!({"vision":{"value":false,"source":"service","sendable":true}});
    app.accounts.provider = "custom-lab".into();
    let mut save = |app: &mut Desktop, row: Value| {
        app.edit_model("custom-lab", "m", wanted(json!({"vision":true})));
        let (id, method, _) = peer.next().unwrap();
        peer.reply(
            id,
            &method,
            Ok(json!({"provider":"custom-lab","model":"m","row":row})),
        );
        app.receive(&ctx);
        let (_, method, _) = peer.next().unwrap();
        assert_eq!(method, "reasoning");
        app.inputs["vision"].clone()
    };
    let row =
        json!({"id":"m","vision":true,"overrides":{"vision":true},"reported":{"vision":false}});
    assert_eq!(
        save(&mut app, row),
        json!({"value":true,"source":"person","sendable":true})
    );
    assert_eq!(
        save(&mut app, json!({"id":"m"})),
        json!({"value":null,"source":null,"sendable":true})
    );
}
