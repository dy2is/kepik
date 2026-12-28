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
    let mut track = Rect::NOTHING;
    let mut other = Rect::NOTHING;
    let mut clicked = false;
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480., 120.))),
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
                    track = app.permission_selector(ui, false);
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
                let rail = Rail::layout(ui, true, admin, selected, 1.);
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
