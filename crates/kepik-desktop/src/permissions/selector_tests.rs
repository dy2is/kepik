use super::*;
use crate::bridge::fixture;

struct Frame {
    output: FullOutput,
    track: Rect,
    other: Rect,
    clicked: bool,
}

impl Frame {
    fn text(&self, label: &str) -> Option<Rect> {
        self.output.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                Some(Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
    }

    fn pill(&self) -> (Rect, Color32) {
        self.output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Rect(r)
                    if (r.rect.height() - (HEIGHT - 2. * INSET)).abs() < 0.5
                        && r.fill.a() == 255 =>
                {
                    Some((r.rect, r.fill))
                }
                _ => None,
            })
            .expect("active permission indicator")
    }
}

fn render(ctx: &Context, app: &mut Desktop, time: f64, events: Vec<Event>) -> Frame {
    render_at_width(ctx, app, time, events, 480.)
}

fn render_at_width(
    ctx: &Context,
    app: &mut Desktop,
    time: f64,
    events: Vec<Event>,
    width: f32,
) -> Frame {
    let mut track = Rect::NOTHING;
    let mut other = Rect::NOTHING;
    let mut clicked = false;
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 120.))),
            time: Some(time),
            events,
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let button = ui.button("Neighbor");
                clicked = button.clicked();
                other = button.rect;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    track = app.permission_selector(ui, width < 360.);
                });
            });
        },
    );
    Frame {
        output,
        track,
        other,
        clicked,
    }
}

fn click(pos: Pos2) -> Vec<Event> {
    let mut events = vec![Event::PointerMoved(pos)];
    for pressed in [true, false] {
        events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    events
}

fn key(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .to_vec()
}

fn setup(motion: bool) -> (Context, Desktop, fixture::Peer) {
    let ctx = Context::default();
    design::fonts(&ctx);
    ctx.enable_accesskit();
    let (bridge, peer) = fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = motion;
    (ctx, app, peer)
}

#[test]
fn permission_slider_animates_smoothly_and_snaps_with_reduced_motion() {
    for motion in [true, false] {
        let (ctx, mut app, mut peer) = setup(motion);
        let auto = PermissionMode::Auto.label();
        let full = PermissionMode::FullAccess.label();
        let rest = render(&ctx, &mut app, 0., vec![]);
        assert!(rest.text(full).is_none());
        assert_eq!(rest.pill().1, app.theme.accent);
        let start = render(
            &ctx,
            &mut app,
            0.1,
            click(rest.text(auto).unwrap().center()),
        );
        let opening = render(&ctx, &mut app, 0.145, vec![]);
        let open = render(&ctx, &mut app, 1., vec![]);
        assert_eq!(app.permissions.mode, PermissionMode::Auto);
        assert!(open.track.width() > rest.track.width());
        let target = open.text(full).unwrap().center();
        let pick = render(&ctx, &mut app, 1.1, click(target));
        assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
        assert!(app.permissions.is_override);
        let closing = render(&ctx, &mut app, 1.145, vec![]);
        let end = render(&ctx, &mut app, 2., vec![]);
        assert!(end.text(auto).is_none());
        assert!(end.text(full).is_some());
        assert_eq!(end.pill().1, app.theme.tertiary_container);
        for frame in [&rest, &start, &opening, &open, &pick, &closing, &end] {
            assert_eq!(frame.track.right(), rest.track.right());
            assert_eq!(frame.track.height(), HEIGHT);
            assert!(frame.track.contains_rect(frame.pill().0));
            assert_eq!(frame.other, rest.other);
        }
        if motion {
            assert_eq!(start.track, rest.track);
            assert!(
                rest.track.width() < opening.track.width()
                    && opening.track.width() < open.track.width()
            );
            assert_eq!(pick.track, open.track);
            assert!(
                end.track.width() < closing.track.width()
                    && closing.track.width() < open.track.width()
            );
            assert!(pick.pill().0.center().x < closing.pill().0.center().x);
            assert!(closing.pill().0.center().x < end.pill().0.center().x);
        } else {
            assert_eq!(start.track, open.track);
            assert_eq!(pick.track, end.track);
            assert_eq!(pick.pill(), end.pill());
            assert_eq!(closing.pill(), end.pill());
        }
        assert!(peer.next().is_none());
    }
}

#[test]
fn repeated_open_click_and_outside_dismissal_never_change_access_or_click_through() {
    let (ctx, mut app, mut peer) = setup(false);
    let first = render(&ctx, &mut app, 0., vec![]);
    let pos = first.text(PermissionMode::Auto.label()).unwrap().center();
    render(&ctx, &mut app, 0.1, click(pos));
    let repeated = render(&ctx, &mut app, 0.2, click(pos));
    assert_eq!(repeated.track, first.track);
    let open = render(&ctx, &mut app, 1., click(pos));
    assert!(open.track.width() > first.track.width());
    let outside = click(open.other.center());
    let dismiss = render(&ctx, &mut app, 2., outside.clone());
    assert!(!dismiss.clicked);
    assert_eq!(dismiss.track, first.track);
    assert!(render(&ctx, &mut app, 3., outside).clicked);
    assert_eq!(app.permissions.mode, PermissionMode::Auto);
    assert!(!app.permissions.is_override);
    assert!(peer.next().is_none());
}

#[test]
fn arrow_focus_and_escape_do_not_grant_permissions() {
    let (ctx, mut app, mut peer) = setup(false);
    let rest = render(&ctx, &mut app, 0., vec![]);
    render(&ctx, &mut app, 0.1, click(rest.track.center()));
    let id = expanded(&ctx).unwrap().id;
    let closed = render(&ctx, &mut app, 0.2, key(Key::Escape));
    assert_eq!(closed.track, rest.track);
    assert!(ctx.memory(|m| m.has_focus(id)));
    let open = render(&ctx, &mut app, 1., key(Key::Enter));
    let tree = open.output.platform_output.accesskit_update.unwrap();
    assert!(tree
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(tr("Collapse permissions"))
            && node.is_expanded() == Some(true)));
    for mode in PermissionMode::ALL {
        assert!(tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(mode.label()) && node.description().is_some()));
    }
    assert!(ctx.memory(|m| m.has_focus(id.with(PermissionMode::Auto.index()))));
    render(&ctx, &mut app, 1.1, key(Key::ArrowRight));
    assert!(ctx.memory(|m| m.has_focus(id.with(PermissionMode::FullAccess.index()))));
    assert_eq!(app.permissions.mode, PermissionMode::Auto);
    render(&ctx, &mut app, 1.2, key(Key::Space));
    assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
    assert!(expanded(&ctx).is_none());
    assert!(ctx.memory(|m| m.has_focus(id)));
    assert!(peer.next().is_none());
}

#[test]
fn unconfirmed_access_stays_visible_until_an_explicit_keyboard_retry_is_acknowledged() {
    let (ctx, mut app, mut peer) = setup(false);
    app.session = "active".into();
    app.draft = "keep this draft".into();
    app.set_session_permission_mode(PermissionMode::FullAccess);
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Err("permission request failed".into()));
    app.receive(&ctx);
    assert_eq!(app.permissions.mode, PermissionMode::Auto);
    assert!(!app.error.is_empty());
    app.error.clear(); // Dismiss the banner without confirming a grant.
    let frame = |app: &mut Desktop, time, events| render_at_width(&ctx, app, time, events, 196.);
    let folded = frame(&mut app, 0., vec![]);
    let action = folded.text(tr("Check access")).expect("retry action");
    assert!(folded.pill().0.contains_rect(action));
    assert_eq!(folded.pill().1, app.theme.error_container);
    assert!(folded.text(ic::WARNING_CIRCLE).is_some());
    assert!(!app.ready_to_send());
    let tree = folded.output.platform_output.accesskit_update.unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.description() == Some(tr("Choose an access mode again before sending."))
    }));

    frame(&mut app, 0.1, click(action.center()));
    let toggle = expanded(&ctx).unwrap().id;
    frame(&mut app, 0.2, key(Key::Escape));
    assert!(ctx.memory(|m| m.has_focus(toggle)));
    frame(&mut app, 0.3, key(Key::Enter));
    assert!(ctx.memory(|m| m.has_focus(toggle.with(PermissionMode::Auto.index()))));
    assert!(peer.next().is_none());
    app.error = "unrelated warning".into();
    frame(&mut app, 0.4, key(Key::Space));
    let (id, method, params) = peer.next().expect("explicitly confirm Auto");
    assert_eq!(method, "set_session_permissions");
    assert_eq!(params, json!({"session_id":"active","mode":"auto"}));
    assert!(!app.ready_to_send());
    peer.reply(
        id,
        &method,
        Ok(json!({"session_id":"active","mode":"auto","override":"auto"})),
    );
    app.receive(&ctx);
    let confirmed = frame(&mut app, 0.5, vec![]);
    assert!(confirmed.text(tr("Check access")).is_none());
    assert!(confirmed.text(PermissionMode::Auto.label()).is_some());
    assert!(app.ready_to_send());
    assert_eq!(app.error, "unrelated warning");
    assert_eq!(app.draft, "keep this draft");
    assert!(peer.next().is_none());
}

#[test]
fn every_choice_retries_a_refused_default_and_admin_is_never_a_silent_click() {
    for (choice, admin_first) in [
        (tr("Admin on send"), true),
        (tr("Admin"), false),
        (PermissionMode::Ask.label(), false),
    ] {
        let (ctx, mut app, mut peer) = setup(false);
        app.project = Some(PathBuf::from("Project"));
        app.elevation = crate::elevation::State::standard_windows_fixture();
        app.prefs.admin_for_new_chats = admin_first;
        app.draft = "keep this draft".into();
        app.sync_global_permissions();
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Err("permission sync denied".into()));
        app.receive(&ctx);
        app.error.clear();

        let folded = render(&ctx, &mut app, 0., vec![]);
        render(&ctx, &mut app, 0.1, click(folded.track.center()));
        let open = render(&ctx, &mut app, 1., vec![]);
        assert!(peer.next().is_none());
        let target = open.text(choice).expect("visible choice").center();
        render(&ctx, &mut app, 2., click(target));
        let (id, method, params) = peer.next().expect("retry the default");
        assert_eq!(method, "permissions", "{choice}");
        assert_eq!(params["scope"], "global");
        assert_eq!(app.admin_selected(), choice != PermissionMode::Ask.label());
        assert!(!app.ready_to_send() && !app.elevation.blocking());

        // Another refusal is announced again. Only an explicit mode no
        // longer depends on the default that Admin on send still follows.
        peer.reply(id, &method, Err("permission sync denied".into()));
        app.receive(&ctx);
        assert!(!app.error.is_empty() && peer.next().is_none());
        assert_eq!(
            app.ready_to_send(),
            choice == PermissionMode::Ask.label(),
            "{choice}"
        );
        app.sync_global_permissions();
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Ok(json!({"scope":"global","mode":"auto"})));
        app.receive(&ctx);
        assert!(app.error.is_empty() && app.ready_to_send());
        assert_eq!(app.draft, "keep this draft");
    }
}

#[test]
fn chosen_access_is_sendable_after_its_own_acknowledgement_while_the_default_stays_refused() {
    let root = Some(PathBuf::from("Project"));
    let snapshot = |sid: &str| {
        json!({
            "session":{"session_id":sid,"folderless":false,"cwd":"Project","model":"chosen"},
            "attached":true,"running":false,"recovery_required":false,
            "replay":[],"live_tail":[],
            "permissions":{"session_id":sid,"mode":"full_access","override":"default"}
        })
    };
    let notice = tr("Could not confirm the new defaults. This chat keeps the access you chose.");
    for attached in [true, false] {
        let (ctx, mut app, mut peer) = setup(false);
        app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
        app.prefs.set_permission_mode(PermissionMode::Ask);
        app.activate_blank("@first", root.clone(), false);
        if attached {
            app.accept_snapshot(&snapshot("chat"), root.clone(), false);
        }
        app.draft = "first".into();
        app.sync_global_permissions();
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Err("refused".into()));
        app.receive(&ctx);
        assert!(!app.ready_to_send() && app.access_unconfirmed());

        // Choose Ask, which is also the default the daemon refuses.
        let folded = render(&ctx, &mut app, 0., vec![]);
        render(&ctx, &mut app, 0.1, click(folded.track.center()));
        let open = render(&ctx, &mut app, 1., vec![]);
        let ask = open.text(PermissionMode::Ask.label()).unwrap().center();
        render(&ctx, &mut app, 2., click(ask));
        let mut own = attached.then(|| {
            let (id, method, params) = peer.next().unwrap();
            assert_eq!(method, "set_session_permissions");
            assert_eq!(params, json!({"session_id":"chat","mode":"ask"}));
            id
        });
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "permissions");
        peer.reply(id, &method, Err("refused".into()));
        app.receive(&ctx);
        // An attached chat still waits for its own acknowledgement below.
        assert_eq!(app.error == notice, !attached);
        assert_eq!(app.ready_to_send(), !attached);
        if !attached {
            // Going through another mode must not follow the default again.
            app.set_session_permission_mode(PermissionMode::FullAccess);
            app.set_session_permission_mode(PermissionMode::Ask);
            assert!(app.permissions.is_override && app.ready_to_send());
            app.submit();
            let (id, method, _) = peer.next().unwrap();
            assert_eq!(method, "new");
            peer.reply(id, &method, Ok(json!({"session":{"session_id":"chat"}})));
            app.receive(&ctx);
            let (id, method, _) = peer.next().unwrap();
            assert_eq!(method, "attach");
            peer.reply(id, &method, Ok(snapshot("chat")));
            app.receive(&ctx);
        }
        assert!(!app.ready_to_send());
        app.submit();
        while let Some((id, method, params)) = peer.next() {
            assert_ne!(method, "chat", "sent before the chat mode was confirmed");
            if method == "set_session_permissions" {
                assert_eq!(params["mode"], "ask");
                own = Some(id);
            }
        }
        peer.reply(
            own.expect("the chat pins its own mode"),
            "set_session_permissions",
            Ok(json!({"session_id":"chat","mode":"ask","override":"ask"})),
        );
        app.receive(&ctx);
        assert!(app.permissions.error.is_empty() && !app.access_unconfirmed());
        if attached {
            assert_eq!(app.error, notice);
            assert!(app.ready_to_send());
            app.submit();
        }
        let (_, method, params) = peer.next().expect("one confirmed send");
        assert_eq!(method, "chat");
        assert_eq!(params, json!({"session_id":"chat","text":"first"}));
        assert!(peer.next().is_none());

        // The choice belongs to that chat. Another draft follows the default.
        app.submitting = None;
        app.activate_blank("@second", root.clone(), false);
        app.draft = "second".into();
        assert!(!app.ready_to_send() && app.access_unconfirmed());
        app.submit();
        assert!(peer.next().is_none());

        app.set_session_permission_mode(PermissionMode::Ask);
        app.error = notice.into();
        app.sync_global_permissions();
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Ok(json!({"scope":"global","mode":"ask"})));
        app.receive(&ctx);
        assert!(app.error.is_empty() && app.ready_to_send());
    }
}

#[test]
fn reversing_before_reveal_rejects_an_invisible_option() {
    let (ctx, mut app, mut peer) = setup(true);
    let rest = render(&ctx, &mut app, 0., vec![]);
    let fold = rest.track.right_center() - vec2(14., 0.);
    render(&ctx, &mut app, 0.1, click(fold));
    let partial = render(&ctx, &mut app, 0.14, vec![]);
    assert!(partial.text(PermissionMode::FullAccess.label()).is_none());
    let id = expanded(&ctx).unwrap().id;
    let hidden = ctx
        .read_response(id.with(PermissionMode::FullAccess.index()))
        .unwrap();
    let between = render(&ctx, &mut app, 0.145, click(hidden.rect.center()));
    assert!(expanded(&ctx).is_some());
    let reverse = render(&ctx, &mut app, 0.145, click(fold));
    assert_eq!(reverse.track, between.track);
    assert!(expanded(&ctx).is_none());
    let end = render(&ctx, &mut app, 1., vec![]);
    assert_eq!(end.track, rest.track);
    assert_eq!(app.permissions.mode, PermissionMode::Auto);
    assert!(peer.next().is_none());
}

#[test]
fn releasing_a_press_in_another_chat_does_not_transfer_the_choice() {
    let (ctx, mut app, mut peer) = setup(false);
    let rest = render(&ctx, &mut app, 0., vec![]);
    let open = render(&ctx, &mut app, 0.1, click(rest.track.center()));
    let mut press = click(
        open.text(PermissionMode::FullAccess.label())
            .unwrap()
            .center(),
    );
    let release = press.pop().unwrap();
    render(&ctx, &mut app, 0.5, press);
    app.session = "another-chat".into();
    render(&ctx, &mut app, 0.6, vec![release]);
    assert!(expanded(&ctx).is_none());
    assert_eq!(app.permissions.mode, PermissionMode::Auto);
    assert!(peer.next().is_none());
}

#[test]
fn new_draft_does_not_inherit_a_permission_press_in_the_same_project() {
    switch_during_permission_choice(false);
}

#[test]
fn new_draft_does_not_inherit_permission_key_focus_in_the_same_project() {
    switch_during_permission_choice(true);
}

fn switch_during_permission_choice(keyboard: bool) {
    let (ctx, mut app, mut peer) = setup(false);
    let root = Some(PathBuf::from("Project"));
    app.activate_blank("@first", root.clone(), false);
    app.library.set_running("working", true);
    app.draft = "first question".into();
    app.set_session_permission_mode(PermissionMode::Ask);
    let rest = render(&ctx, &mut app, 0., vec![]);
    let open = render(&ctx, &mut app, 0.1, click(rest.track.center()));
    let full = PermissionMode::FullAccess;
    let delayed = if keyboard {
        let id = expanded(&ctx).unwrap().id;
        render(&ctx, &mut app, 0.2, key(Key::Escape));
        render(&ctx, &mut app, 0.3, key(Key::Enter));
        render(&ctx, &mut app, 0.4, key(Key::ArrowRight));
        render(&ctx, &mut app, 0.5, key(Key::ArrowRight));
        assert!(ctx.memory(|m| m.has_focus(id.with(full.index()))));
        key(Key::Space)
    } else {
        let mut press = click(open.text(full.label()).unwrap().center());
        let release = press.pop().unwrap();
        render(&ctx, &mut app, 0.5, press);
        vec![release]
    };
    assert_eq!(app.permissions.mode, PermissionMode::Ask);
    // Ctrl+N keeps this project while another conversation is running.
    app.new_conversation(&ctx);
    assert_eq!(peer.next().unwrap().1, "library");
    let second = app.scratch.clone();
    assert!(app.session.is_empty() && second != "@first" && app.project == root);
    render(&ctx, &mut app, 0.6, delayed);
    assert!(expanded(&ctx).is_none());
    assert_eq!(app.permissions.mode, PermissionMode::Auto);
    assert!(!app.permissions.is_override && !app.admin_selected());
    app.draft = "second question".into();
    app.resume(&ctx, "@first", root);
    assert_eq!(app.draft, "first question");
    assert_eq!(app.drafts[&second], "second question");
    assert_eq!(app.permissions.mode, PermissionMode::Ask);
    assert!(app.permissions.is_override && app.library.is_running("working"));
    assert!(peer.next().is_none());
}

#[test]
fn folded_admin_label_requires_the_confirmed_chat_and_online_connection() {
    let (ctx, mut app, mut peer) = setup(false);
    app.session = "other".into();
    app.elevation.bind("bound");
    let other = render(&ctx, &mut app, 0., vec![]);
    assert!(other.text(tr("Admin")).is_none());
    app.session = "bound".into();
    let verified = render(&ctx, &mut app, 0.1, vec![]);
    assert!(verified.text(tr("Admin")).is_some());
    assert!(verified.text(ic::LOCK).is_some());
    assert!(verified.text(tr("Admin on send")).is_none());
    app.online = false;
    let offline = render(&ctx, &mut app, 0.2, vec![]);
    assert!(offline.text(tr("Admin")).is_none());
    assert!(peer.next().is_none());
}

#[test]
fn compact_admin_on_send_is_readable_and_keyboard_focus_does_not_elevate() {
    let (ctx, mut app, mut peer) = setup(false);
    app.theme = design::Theme::new(Color32::BLUE, true, false);
    app.project = Some(PathBuf::from("Project"));
    app.elevation = crate::elevation::State::standard_windows_fixture();
    app.prefs.admin_for_new_chats = true;
    app.draft = "same draft".into();
    // Simulate the remaining space beside other controls in a narrow footer.
    let frame = |app: &mut Desktop, time, events| render_at_width(&ctx, app, time, events, 196.);
    let folded = frame(&mut app, 0., vec![]);
    let caption = tr("Admin on send");
    let text = folded.text(caption).expect("complete pending label");
    assert!(folded.pill().0.contains_rect(text));
    assert!(folded.text(ic::HOURGLASS_SIMPLE).is_some());
    assert!(folded.text(ic::LOCK).is_none());
    frame(&mut app, 0.1, click(text.center()));
    let id = expanded(&ctx).unwrap().id;
    assert_eq!(frame(&mut app, 0.2, key(Key::Escape)).track, folded.track);
    let open = frame(&mut app, 0.3, key(Key::Enter));
    assert!(open.track.width() > folded.track.width());
    assert_eq!(open.track.right(), folded.track.right());
    assert!(ctx.memory(|m| m.has_focus(id.with(ADMIN))));
    let tree = open.output.platform_output.accesskit_update.unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.label() == Some(caption)
            && node
                .description()
                .is_some_and(|s| s.contains(tr(crate::elevation::ADMIN_COMMANDS)))
    }));
    frame(&mut app, 0.4, key(Key::ArrowLeft));
    assert!(ctx.memory(|m| m.has_focus(id.with(PermissionMode::FullAccess.index()))));
    let closed = frame(&mut app, 0.5, key(Key::Escape));
    assert!(ctx.memory(|m| m.has_focus(id)));
    assert_eq!(closed.text(caption), Some(text));
    assert!(app.admin_selected() && !app.admin_active());
    assert_eq!(app.elevation.pending(), None);
    assert_eq!(app.draft, "same draft");
    assert!(peer.next().is_none());
}

#[test]
fn windows_action_has_a_distinct_compact_pending_and_verified_state() {
    let ctx = Context::default();
    design::fonts(&ctx);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(360., 200.))),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        CentralPanel::default().show(ctx, |ui| {
            assert_eq!(ui.available_width(), 344.);
            for admin in [
                Admin::Hidden,
                Admin::Available,
                Admin::OnSend,
                Admin::Active,
            ] {
                let selected = admin.current(PermissionMode::Auto);
                let rail = Rail::layout(ui, true, admin, selected, 1., false);
                assert!(rail.track.width() <= 344.);
                assert_eq!(rail.count, if admin == Admin::Hidden { 3 } else { 4 });
                assert_eq!(
                    rail.labels[ADMIN],
                    if admin == Admin::OnSend {
                        tr("Admin on send")
                    } else {
                        tr("Admin")
                    }
                );
                assert_eq!(
                    rail.icons[ADMIN],
                    if admin == Admin::OnSend {
                        ic::HOURGLASS_SIMPLE
                    } else {
                        ic::LOCK
                    }
                );
                assert_eq!(
                    selected == ADMIN,
                    matches!(admin, Admin::OnSend | Admin::Active)
                );
                for (i, cell) in rail.cells[..rail.count].iter().enumerate() {
                    assert!(rail.track.contains_rect(*cell));
                    assert!(cell.width() >= 24.);
                    assert!(!cell.intersects(rail.fold));
                    let text = ui.painter().layout_no_wrap(
                        rail.labels[i].into(),
                        type_scale::emphasized(type_scale::label_medium()),
                        Color32::WHITE,
                    );
                    let icon = if rail.icons[i].is_empty() { 0. } else { ICON };
                    assert!(
                        text.size().x + icon + 4. <= cell.width(),
                        "clipped {:?}",
                        rail.labels[i]
                    );
                }
            }
        });
    });
    assert_eq!(PermissionMode::ALL.len(), 3);
    assert_eq!(PermissionMode::parse("admin"), None);
}
