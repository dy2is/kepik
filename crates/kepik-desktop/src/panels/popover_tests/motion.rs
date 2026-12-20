//! Exercise the real frame loop and bridge queue with a clock-controlled picker.
use super::*;
use eframe::App;

struct Window {
    ctx: Context,
    app: Desktop,
    peer: bridge::fixture::Peer,
    time: f64,
    size: Vec2,
}

impl Window {
    fn open(size: Vec2, motion: bool) -> (Self, FullOutput) {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let (mut app, peer) = test_app(&ctx);
        app.prefs.channel = updates::Channel::Off;
        app.prefs.reduce_motion = !motion;
        app.theme.motion = motion;
        app.theme.apply(&ctx);
        app.accounts.info = json!({"default_available":true,"default_model":"demo"});
        app.route = "Default".into();
        let mut w = Window {
            ctx,
            app,
            peer,
            time: 0.,
            size,
        };
        w.frame(vec![]);
        w.frame(vec![]);
        w.click(w.app.model_anchor.unwrap().center());
        let (id, method, _) = w.peer.next().expect("models request");
        assert_eq!(method, "models");
        let models = (1..=4)
            .map(|i| json!({"id":format!("probe-{i}")}))
            .collect::<Vec<_>>();
        w.peer.reply(id, &method, Ok(json!({"models":models})));
        w.frame(vec![]);
        w.time += 0.6;
        w.frame(vec![]);
        let open = w.frame(vec![]);
        assert!(visible(&open, "Probe 1").is_some());
        assert_eq!(w.app.panel, Some(Panel::Models));
        (w, open)
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.time += 1. / 60.;
        let mut frame = eframe::Frame::_new_kittest();
        self.ctx.run(
            RawInput {
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            },
            |ctx| self.app.update(ctx, &mut frame),
        )
    }

    fn pointer(&mut self, pos: Pos2, pressed: bool) -> FullOutput {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ])
    }

    fn click(&mut self, pos: Pos2) -> FullOutput {
        self.pointer(pos, true);
        self.pointer(pos, false)
    }

    fn escape(&mut self) -> FullOutput {
        self.frame(vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])
    }
}

fn visible(out: &FullOutput, label: &str) -> Option<Pos2> {
    out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.job.text == label => {
            let center = t.pos + t.galley.size() * 0.5;
            s.clip_rect.contains(center).then_some(center)
        }
        _ => None,
    })
}

#[test]
fn picker_body_travels_with_the_top_and_leaves_no_controls_or_paint() {
    for route in [
        "escape", "outside", "footer", "accounts", "external", "model",
    ] {
        let (mut w, open) = Window::open(vec2(1230., 810.), true);
        let anchor = w.app.model_anchor.unwrap();
        let initial = visible(&open, "Probe 1").unwrap();
        let close = match route {
            "outside" => w.pointer(pos2(1100., 120.), true),
            "footer" => {
                let rect = elevated_surface_rect(&open, w.app.theme.raised, None, None).unwrap();
                w.click(pos2(rect.left() + 28., anchor.center().y))
            }
            "accounts" => w.click(visible(&open, tr("Add connection")).unwrap()),
            "external" => {
                w.app.close_popover();
                w.frame(vec![])
            }
            "model" => {
                w.click(visible(&open, "Probe 2").unwrap());
                let (id, method, _) = w.peer.next().expect("switch request");
                assert_eq!(method, "model");
                w.peer.reply(
                    id,
                    &method,
                    Ok(json!({"accepted":true,"session_id":"s_pop","model":"probe-2"})),
                );
                w.frame(vec![])
            }
            _ => w.escape(),
        };
        assert_eq!(
            w.app.panel,
            (route == "accounts").then_some(Panel::Accounts),
            "{route}"
        );
        assert_eq!(
            close.viewport_output[&ViewportId::ROOT].repaint_delay,
            std::time::Duration::ZERO
        );
        let mut previous = initial;
        for i in 1..=2 {
            let out = if route == "outside" && i == 1 {
                w.pointer(pos2(1100., 120.), false)
            } else {
                w.frame(vec![])
            };
            let row = visible(&out, "Probe 1")
                .unwrap_or_else(|| panic!("{route} lost its visible first row on frame {i}"));
            assert!(
                row.y > previous.y && row.y < anchor.top(),
                "{route} frame {i}: {previous:?} -> {row:?}"
            );
            previous = row;
            if route == "accounts" && i == 2 {
                let old = out
                    .shapes
                    .iter()
                    .position(
                        |s| matches!(&s.shape, Shape::Text(t) if t.galley.job.text == "Probe 1"),
                    )
                    .unwrap();
                let scrim = out.shapes.iter().position(|s| matches!(&s.shape, Shape::Rect(r) if r.rect.size() == w.size && r.fill != w.app.theme.base && r.fill.a() > 0 && r.fill.a() < 255)).expect("successor scrim");
                assert!(old < scrim, "exiting rows must stay behind the successor");
            }
            let tree = out.platform_output.accesskit_update.as_ref().unwrap();
            assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some("Probe 1")));
            assert_eq!(
                out.viewport_output[&ViewportId::ROOT].repaint_delay,
                std::time::Duration::ZERO
            );
        }
        for _ in 0..18 {
            if w.app.outgoing.is_none() {
                break;
            }
            let out = w.frame(vec![]);
            if w.app.outgoing.is_none() {
                assert!(visible(&out, "Probe 1").is_none());
                assert!(visible(&out, tr("Add connection")).is_none());
            }
        }
        assert!(w.app.outgoing.is_none());
        if route != "accounts" {
            assert!(composer_has_or_queued_focus(&w.ctx, &w.app), "{route}");
        }
        if !matches!(route, "accounts" | "model") {
            assert!(w.peer.next().is_none(), "unexpected request after {route}");
        }
    }
}

#[test]
fn original_trigger_toggles_the_picker_without_opening_accounts() {
    for size in [vec2(1230., 810.), vec2(460., 530.)] {
        let (mut w, _) = Window::open(size, true);
        w.click(w.app.model_anchor.unwrap().center());
        assert_eq!(w.app.panel, None, "trigger at {size:?}");
        assert!(w.app.outgoing.is_some());
        assert!(w.peer.next().is_none());

        w.app.model.clear();
        w.app.session.clear();
        w.app.accounts.info = json!({"keys":["openai","anthropic"]});
        w.time += 0.6;
        w.frame(vec![]);
        w.frame(vec![]);
        let choose = w.app.model_anchor.unwrap().center();
        w.click(choose);
        assert_eq!(w.app.panel, Some(Panel::Models));
        w.time += 0.6;
        w.frame(vec![]);
        w.frame(vec![]);
        w.click(choose);
        assert_eq!(w.app.panel, None, "empty model trigger at {size:?}");
        assert!(w.peer.next().is_none());
    }
}

#[test]
fn reopening_reverses_the_current_surface_and_reduced_motion_leaves_no_exit() {
    let (mut w, _) = Window::open(vec2(1230., 810.), true);
    w.escape();
    w.frame(vec![]);
    assert!(w.app.outgoing.is_some());
    let out = w.click(w.app.model_anchor.unwrap().center());
    assert!(w.app.outgoing.is_none(), "two copies of the picker");
    assert!(visible(&out, "Probe 1").is_none());
    assert!(
        visible(&out, tr("Waiting for Kepik…")).is_some(),
        "must reverse above zero"
    );
    assert_eq!(w.peer.next().unwrap().1, "models");
    assert!(w.peer.next().is_none());

    let (mut w, _) = Window::open(vec2(460., 530.), false);
    w.escape();
    let closed = w.frame(vec![]);
    assert!(w.app.outgoing.is_none());
    assert!(visible(&closed, "Probe 1").is_none());
}

#[test]
fn accounts_handoff_cancels_the_catalog_and_ignores_the_late_result() {
    let (mut w, open) = Window::open(vec2(1230., 810.), true);
    let add = visible(&open, tr("Add connection")).unwrap();
    w.click(visible(&open, ic::ARROW_CLOCKWISE).unwrap());
    let (catalog, method, _) = w.peer.next().unwrap();
    assert_eq!(method, "models");
    w.frame(vec![]);
    w.click(add);
    assert_eq!(w.app.panel, Some(Panel::Accounts));
    let (_, method, params) = w.peer.next().unwrap();
    assert_eq!(method, "settings");
    assert_eq!(params, json!({"op":"cancel_pending","request_id":catalog}));
    let (id, method, params) = w.peer.next().unwrap();
    assert_eq!(params, json!({"op":"status"}));
    w.peer
        .reply(catalog, "models", Ok(json!({"models":[{"id":"stale"}]})));
    w.peer.reply(id, &method, Ok(json!({})));
    w.frame(vec![]);
    assert!(w.app.accounts.models.is_empty());
    assert!(w.peer.next().is_none());
}

#[test]
fn dismiss_press_does_not_activate_the_control_behind_it() {
    let (mut w, open) = Window::open(vec2(1230., 810.), true);
    let gear = visible(&open, ic::GEAR).expect("settings");
    w.click(gear);
    assert_eq!(w.app.panel, None);
    assert!(w.peer.next().is_none());
}

#[test]
fn adjacent_trigger_can_switch_popovers_and_replace_an_unfinished_exit() {
    let (mut w, _) = Window::open(vec2(1230., 810.), true);
    let button = w.app.folder_anchor.unwrap().center();
    w.click(button);
    assert_eq!(w.app.panel, Some(Panel::Folder));
    assert_eq!(
        w.app.outgoing.as_ref().map(|o| o.panel),
        Some(Panel::Models)
    );
    w.frame(vec![]);
    w.escape();
    assert_eq!(w.app.panel, None);
    assert!(!design::motion::Presence::is_mounted(
        &w.ctx,
        popover_presence_id(Panel::Models)
    ));
    assert!(w.peer.next().is_none());
}

#[test]
fn delayed_model_change_keeps_the_rows_through_exit_but_disables_them() {
    let (mut w, open) = Window::open(vec2(1230., 810.), true);
    let initial = visible(&open, "Probe 1").unwrap();
    w.click(visible(&open, "Probe 2").unwrap());
    let (id, method, _) = w.peer.next().expect("switch request");
    assert_eq!(method, "model");
    for i in 0..6 {
        let out = w.frame(vec![]);
        assert!(visible(&out, tr("Waiting for Kepik…")).is_some());
        assert_eq!(visible(&out, "Probe 1"), Some(initial), "waiting frame {i}");
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let row = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Probe 1"))
            .unwrap();
        assert!(row.1.is_disabled());
    }
    w.click(initial);
    assert!(w.peer.next().is_none());
    w.peer.reply(
        id,
        &method,
        Ok(json!({"accepted":true,"session_id":"s_pop","model":"probe-2"})),
    );
    w.frame(vec![]);
    let exit = w.frame(vec![]);
    assert_eq!(w.app.panel, None);
    assert!(visible(&exit, "Probe 1").unwrap().y > initial.y);
}
