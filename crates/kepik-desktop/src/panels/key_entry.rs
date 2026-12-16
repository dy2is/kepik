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
