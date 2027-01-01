//! Exercise the real key editor and its undo state using an in-memory bridge.
use super::*;
use bridge::fixture::{pair, Peer};

fn frame(ctx: &Context, app: &mut Desktop, events: Vec<Event>) {
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 770.))),
            events,
            ..Default::default()
        },
        |ctx| app.modal(ctx),
    );
}

fn open_key(ctx: &Context, app: &mut Desktop, provider: &str) {
    app.panel = Some(Panel::Accounts);
    app.accounts.provider = provider.into();
    app.accounts.entry = Some(Entry::Key(String::new()));
    ctx.data_mut(|d| d.insert_temp(Id::new("account-entry-focus"), true));
    frame(ctx, app, vec![]);
    frame(ctx, app, vec![]);
}

fn has_field_state(ctx: &Context) -> bool {
    egui::text_edit::TextEditState::load(ctx, Id::new(KEY_FIELD)).is_some()
}

fn editing() -> (Context, Desktop, Peer) {
    let ctx = Context::default();
    design::fonts(&ctx);
    let (bridge, peer) = pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = false;
    open_key(&ctx, &mut app, "openai");
    ctx.memory_mut(|m| m.request_focus(Id::new(KEY_FIELD)));
    frame(
        &ctx,
        &mut app,
        vec![Event::Text("synthetic-field-value".into())],
    );
    assert!(matches!(&app.accounts.entry, Some(Entry::Key(key)) if key == "synthetic-field-value"));
    assert!(has_field_state(&ctx));
    (ctx, app, peer)
}

fn undo_in_fresh_form(ctx: &Context, app: &mut Desktop) {
    open_key(ctx, app, "anthropic");
    ctx.memory_mut(|m| m.request_focus(Id::new(KEY_FIELD)));
    frame(
        ctx,
        app,
        vec![Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND | Modifiers::CTRL,
        }],
    );
    assert!(matches!(&app.accounts.entry, Some(Entry::Key(key)) if key.is_empty()));
}

#[test]
fn disconnect_discards_the_key_undo_state_before_the_next_modal_frame() {
    let (ctx, mut app, mut peer) = editing();
    peer.push(Notice::Offline("connection closed".into()));
    app.receive(&ctx);
    assert!(app.accounts.entry.is_none() && !has_field_state(&ctx));
    assert!(peer.next().is_none());

    let (bridge, mut next) = pair();
    app.bridge = bridge;
    app.offline = false;
    app.online = true;
    undo_in_fresh_form(&ctx, &mut app);
    assert!(next.next().is_none());
}

#[test]
fn a_replaced_socket_or_settings_worker_drops_the_key_and_undo_state() {
    for (worker, offline) in [(false, false), (true, false), (true, true)] {
        let (ctx, mut app, peer) = editing();
        let (bridge, settings) = pair();
        app.standard_settings = crate::standard_settings::Worker::with_bridge(bridge);
        let target = if worker { &settings } else { &peer };
        target.push(if offline {
            Notice::Offline("lost".into())
        } else {
            Notice::Frame(json!({"event":bridge::RECONNECTED}))
        });
        app.receive(&ctx);
        assert!(app.accounts.entry.is_none() && !has_field_state(&ctx));
        assert!(app.online);
    }
}

#[test]
fn switching_from_the_key_form_to_a_popover_drops_the_value() {
    let (ctx, mut app, _peer) = editing();
    app.panel = Some(Panel::Models);
    frame(&ctx, &mut app, vec![]);
    assert!(app.accounts.entry.is_none() && !has_field_state(&ctx));
}

#[test]
fn opening_a_key_entry_resets_undo_before_drawing_the_field() {
    let (ctx, mut app, mut peer) = editing();
    // Simulate an interrupted form that never got its normal closing frame.
    app.accounts = Accounts::default();
    ctx.data_mut(|d| d.insert_temp(Id::new("account-entry-focus"), true));
    assert!(begin_entry(&ctx, true));
    assert!(!has_field_state(&ctx));
    undo_in_fresh_form(&ctx, &mut app);
    assert!(peer.next().is_none());
}

#[test]
fn closing_the_panel_outside_the_form_discards_key_state() {
    let (ctx, mut app, mut peer) = editing();
    app.panel = None;
    frame(&ctx, &mut app, vec![]);
    assert!(app.accounts.entry.is_none() && !has_field_state(&ctx));
    assert!(peer.next().is_none());
}

fn save(ctx: &Context, app: &mut Desktop, peer: &mut Peer) -> u64 {
    let enter = [true, false].map(|pressed| Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    frame(ctx, app, enter.into());
    let (id, method, params) = peer.next().expect("save the key");
    assert_eq!(
        (method.as_str(), &params["op"]),
        ("settings", &json!("save_key"))
    );
    id
}

#[test]
fn a_refused_key_stays_in_the_form_with_a_visible_error() {
    let (ctx, mut app, mut peer) = editing();
    let id = save(&ctx, &mut app, &mut peer);
    // Enter released focus. Check interactivity during the draw, before
    // egui swaps the current and previous widget maps at the end of the pass.
    let draw = |app: &mut Desktop, events, enabled: bool| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 770.))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.modal(ctx);
                let field = ctx.read_response(Id::new(KEY_FIELD)).unwrap();
                assert_eq!(field.enabled(), enabled);
            },
        )
    };
    let _ = draw(&mut app, vec![Event::Text("ignored".into())], false);
    assert!(app.accounts.saving_key());
    peer.reply(id, "settings", Err("rejected synthetic-field-value".into()));
    app.receive(&ctx);
    let _ = draw(&mut app, vec![], true);
    let shapes = draw(&mut app, vec![], true).shapes;
    assert!(matches!(&app.accounts.entry, Some(Entry::Key(key)) if key == "synthetic-field-value"));
    assert!(ctx.memory(|m| m.has_focus(Id::new(KEY_FIELD))));
    let text = tr("Could not save the key. Check the key and your local vault.");
    let ink = shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(line) if line.galley.job.text == text => {
                Some(line.galley.job.sections[0].format.color)
            }
            _ => None,
        })
        .expect("visible refusal");
    assert_eq!(ink, app.theme.error);
    assert!(!shapes.iter().any(|s| matches!(
        &s.shape,
        Shape::Text(line) if line.galley.job.text.contains("synthetic")
    )));
}

#[test]
fn a_saved_key_leaves_nothing_behind() {
    let (ctx, mut app, mut peer) = editing();
    let id = save(&ctx, &mut app, &mut peer);
    peer.reply(id, "settings", Ok(json!({})));
    app.receive(&ctx);
    assert!(app.accounts.entry.is_none());
    frame(&ctx, &mut app, vec![]);
    assert!(!has_field_state(&ctx));
}

#[test]
fn leaving_or_reconnecting_during_a_save_discards_the_key() {
    for leave in [true, false] {
        let (ctx, mut app, mut peer) = editing();
        let id = save(&ctx, &mut app, &mut peer);
        if leave {
            app.back();
        } else {
            app.reset_connection();
        }
        frame(&ctx, &mut app, vec![]);
        assert!(app.accounts.entry.is_none(), "leave={leave}");
        frame(&ctx, &mut app, vec![]);
        assert!(!has_field_state(&ctx));
        // A late refusal must not bring the form back.
        peer.reply(id, "settings", Err("late".into()));
        app.receive(&ctx);
        frame(&ctx, &mut app, vec![]);
        assert!(app.accounts.entry.is_none());
    }
}
