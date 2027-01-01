//! The settings window as a person sees it: every action in view, every name whole.
use super::*;
use bridge::fixture::{pair, Peer};

fn app(ctx: &Context) -> (Desktop, Peer) {
    design::fonts(ctx);
    ctx.enable_accesskit();
    let (bridge, peer) = pair();
    let mut app = Desktop::with_bridge(ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = false;
    app.prefs.reduce_motion = true;
    (app, peer)
}

fn frame(ctx: &Context, app: &mut Desktop, size: Vec2, events: Vec<Event>) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| app.modal(ctx))
}

fn texts(out: &FullOutput) -> Vec<(String, Rect)> {
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(txt) => Some((
                txt.galley.job.text.clone(),
                Rect::from_min_size(txt.pos, txt.galley.size()).intersect(s.clip_rect),
            )),
            _ => None,
        })
        .collect()
}

fn enter() -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into()
}

#[test]
fn preview_stays_in_view_while_the_provider_form_scrolls() {
    for size in [
        vec2(1230., 810.),
        vec2(1200., 700.),
        vec2(460., 760.),
        vec2(460., 530.),
    ] {
        for message in ["", "Access denied. Check the key and server."] {
            let ctx = Context::default();
            let (mut app, _peer) = app(&ctx);
            app.panel = Some(Panel::Accounts);
            app.accounts.new_provider(&ctx);
            app.accounts.message = message.into();
            for _ in 0..3 {
                frame(&ctx, &mut app, size, vec![]);
            }
            let out = frame(&ctx, &mut app, size, vec![]);
            let label = tr("Preview models");
            let (_, seen) = texts(&out)
                .into_iter()
                .find(|(text, _)| text == label)
                .expect("preview button");
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            let button = nodes
                .iter()
                .find_map(|(_, n)| (n.label() == Some(label)).then(|| n.bounds()).flatten())
                .unwrap();
            assert!(seen.height() > 12., "{size:?} {seen:?}");
            assert!(button.y1 as f32 <= size.y - 8., "{size:?} {button:?}");
        }
    }
}

#[test]
fn enter_in_the_provider_form_asks_for_the_preview_only_with_an_address() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    let size = vec2(1200., 700.);
    app.panel = Some(Panel::Accounts);
    app.accounts.new_provider(&ctx);
    frame(&ctx, &mut app, size, vec![]);
    frame(&ctx, &mut app, size, vec![Event::Text("Lab".into())]);
    frame(&ctx, &mut app, size, enter());
    assert!(peer.next().is_none());
    // The name alone is not enough, so the caret moved on to the address.
    frame(&ctx, &mut app, size, vec![]);
    frame(
        &ctx,
        &mut app,
        size,
        vec![Event::Text("https://lab.example/v1".into())],
    );
    frame(&ctx, &mut app, size, enter());
    let (_, method, params) = peer.next().expect("Enter previews the models");
    assert_eq!(method, "settings");
    assert_eq!(params["op"], "preview_provider");
    assert_eq!(params["base_url"], "https://lab.example/v1");
    assert_eq!(params["label"], "Lab");
}

#[test]
fn failed_custom_provider_requests_keep_the_input_masked_and_forget_it_on_close() {
    let ctx = Context::default();
    let (mut app, mut peer) = app(&ctx);
    let size = vec2(1200., 810.);
    let secret = "opaque-fixture";
    let masked = |out: FullOutput| {
        assert!(!texts(&out).iter().any(|(s, _)| s.contains(secret)));
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        assert!(!tree.nodes.iter().any(|(_, n)| {
            n.value().is_some_and(|s| s.contains(secret))
                || n.label().is_some_and(|s| s.contains(secret))
        }));
    };
    app.panel = Some(Panel::Accounts);
    app.accounts.new_provider(&ctx);
    frame(&ctx, &mut app, size, vec![]);
    frame(&ctx, &mut app, size, enter());
    frame(
        &ctx,
        &mut app,
        size,
        vec![Event::Text("https://lab.example/v1".into())],
    );
    ctx.memory_mut(|m| m.request_focus(Id::new(KEY_FIELD)));
    masked(frame(
        &ctx,
        &mut app,
        size,
        vec![Event::Text(secret.into())],
    ));
    masked(frame(&ctx, &mut app, size, enter()));
    let (id, method, params) = peer.next().expect("preview");
    assert!(params["op"] == "preview_provider" && params["key"] == secret);
    peer.reply(
        id,
        &method,
        Err(format!(
            "Access denied. Check the key and server.\n{secret}"
        )),
    );
    app.receive(&ctx);
    assert!(!app.accounts.message.is_empty() && !app.accounts.message.contains(secret));
    assert!(!app.error.contains(secret));
    masked(frame(&ctx, &mut app, size, vec![]));
    ctx.memory_mut(|m| m.request_focus(Id::new(KEY_FIELD)));
    masked(frame(&ctx, &mut app, size, enter()));
    let (id, method, params) = peer.next().expect("explicit retry");
    assert!(params["key"] == secret);
    peer.reply(
        id,
        &method,
        Ok(json!({"preview_id":"test","preview_models":[{"id":"m"}]})),
    );
    app.receive(&ctx);
    assert!(app.accounts.previewing());
    assert!(app.settings(json!({"op":"save_provider","preview_id":"test"})));
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Err(format!("failed: {secret}")));
    app.receive(&ctx);
    assert!(!app.accounts.message.is_empty() && !app.accounts.message.contains(secret));
    assert!(!app.error.contains(secret));
    masked(frame(&ctx, &mut app, size, vec![]));
    app.back();
    app.back();
    masked(frame(&ctx, &mut app, size, vec![]));
    assert!(app.accounts.entry.is_none());
    assert!(egui::text_edit::TextEditState::load(&ctx, Id::new(KEY_FIELD)).is_none());
}

#[test]
fn side_list_names_are_whole_in_both_languages() {
    let ctx = Context::default();
    design::fonts(&ctx);
    let _ = ctx.run(RawInput::default(), |ctx| {
        CentralPanel::default().show(ctx, |ui| {
            let p = ui.painter();
            // Selected names are the widest. Updates also carries a dot.
            let font = design::type_scale::emphasized(design::type_scale::label_large());
            for (panel, _, label) in RAIL {
                let room = RAIL_WIDTH - 16. - if panel == Panel::Updates { 56. } else { 42. };
                for label in [label, preferences::locale::french(label)] {
                    assert_eq!(design::elide(p, label, font.clone(), room), label);
                }
            }
        });
    });
    for label in ["Reset", "Confirm"] {
        for label in [label, preferences::locale::french(label)] {
            let out = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let size = vec2(RAIL_WIDTH - 16., 44.);
                    let t = Theme::new(Color32::BLUE, false, false);
                    control(ui, t, ic::ARROW_COUNTER_CLOCKWISE, label, Kind::Tonal, size);
                });
            });
            assert!(texts(&out).iter().any(|(text, _)| text == label), "{label}");
        }
    }
}

#[test]
fn side_list_reset_shows_one_word_and_announces_the_full_name() {
    let ctx = Context::default();
    let (mut app, _peer) = app(&ctx);
    app.panel = Some(Panel::Settings);
    let size = vec2(1200., 700.);
    frame(&ctx, &mut app, size, vec![]);
    let out = frame(&ctx, &mut app, size, vec![]);
    let seen = texts(&out);
    assert!(seen.iter().any(|(text, _)| text == tr("Reset")));
    assert!(
        !seen.iter().any(|(text, _)| text.ends_with('…')),
        "{seen:?}"
    );
    let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
    assert!(nodes
        .iter()
        .any(|(_, n)| n.label() == Some(tr("Reset preferences"))));
}

#[test]
fn a_chat_without_a_folder_never_shows_the_managed_path() {
    #[cfg(windows)]
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let id = "0123456789abcdef0123456789abcdef";
    let managed = data.unwrap().join("Kepik/Conversations").join(id);
    assert!(spaces::managed(&managed));
    let ctx = Context::default();
    let (mut app, _peer) = app(&ctx);
    app.panel = Some(Panel::Project);
    let size = vec2(1200., 700.);
    for (project, chosen) in [(managed, false), (PathBuf::from("Almanach"), true)] {
        app.project = Some(project);
        frame(&ctx, &mut app, size, vec![]);
        let seen = texts(&frame(&ctx, &mut app, size, vec![]));
        assert!(!seen.iter().any(|(text, _)| text.contains(id)));
        for (label, shown) in [
            (tr("No folder chosen"), !chosen),
            (tr("Open folder"), !chosen),
            (tr("Open another folder"), chosen),
            ("Almanach", chosen),
        ] {
            assert_eq!(seen.iter().any(|(text, _)| text == label), shown, "{label}");
        }
    }
}
