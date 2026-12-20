//! Exercise the real painted surfaces together, without a daemon or a display.
use super::*;
use std::time::{Duration, Instant};

fn shell(count: usize) -> (Context, Desktop, bridge::fixture::Peer) {
    let (bridge, mut peer) = bridge::fixture::pair();
    let ctx = Context::default();
    fonts(&ctx);
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    if count > 0 {
        app.model = "fixture".into();
        app.refresh_sessions();
        for start in (0..count).step_by(200) {
            let (id, method, params) = peer.next().unwrap();
            let end = (start + 200).min(count);
            assert_eq!(params["offset"], start);
            let rows: Vec<_> = (start..end)
                .map(|i| {
                    json!({
                        "session_id":format!("s-{i}"), "title":format!("Conversation {i}"),
                        "cwd":format!("/fixtures/project-{i}"),
                        "updated_at_ms":1_790_000_000_000_i64 - i as i64
                    })
                })
                .collect();
            peer.reply(
                id,
                &method,
                Ok(json!({
                    "sessions":rows, "snapshot":"fixture", "total":count,
                    "next_offset":(end<count).then_some(end)
                })),
            );
            app.receive(&ctx);
        }
    }
    (ctx, app, peer)
}

fn frame(ctx: &Context, app: &mut Desktop, n: usize, width: f32, events: Vec<Event>) -> FullOutput {
    ctx.run(
        RawInput {
            time: Some(n as f64 / 60.),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 810.))),
            events,
            focused: false,
            ..Default::default()
        },
        |ctx| app.paint(ctx),
    )
}

#[test]
fn minimized_frames_drain_events_and_restore_the_workspace() {
    let (ctx, mut app, peer) = shell(0);
    let _ = frame(&ctx, &mut app, 0, 1230., vec![]);
    let mut input = RawInput::default();
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .minimized = Some(true);
    peer.push(Notice::Offline("Connection lost".into()));
    let output = ctx.run(input, |ctx| {
        app.receive(ctx);
        app.paint(ctx);
    });
    assert!(output.shapes.is_empty());
    assert!(app.offline);
    assert_eq!(app.error, "Connection lost");
    let restored = frame(&ctx, &mut app, 2, 1230., vec![]);
    assert!(!restored.shapes.is_empty());
}

#[test]
fn idle_window_stops_requesting_frames_after_layout_and_hover() {
    for (count, width) in [(0, 1230.), (150, 1230.), (0, 460.)] {
        let (ctx, mut app, _peer) = shell(count);
        let mut n = 0;
        for (expanded, text) in [
            (false, ""),
            (false, "Draft"),
            (true, "Expanded draft"),
            (true, ""),
            (false, ""),
        ] {
            app.draft = text.into();
            if app.editor.expanded != expanded {
                app.editor.toggle();
            }
            for step in 0..80 {
                let events = match step {
                    1 => vec![Event::PointerMoved(pos2(width * 0.5, 335.))],
                    24 => vec![Event::PointerGone],
                    _ => vec![],
                };
                n += 1;
                let output = frame(&ctx, &mut app, n, width, events);
                if step >= 74 {
                    assert!(output.viewport_output[&ViewportId::ROOT].repaint_delay > Duration::ZERO,
                        "Continuously repainting {count} rows at {width}, expanded={expanded}, draft={text:?}, causes={:?}", ctx.repaint_causes());
                }
            }
        }
    }
}

#[test]
#[ignore = "Release-mode CPU timing on synthetic data, no fixed time threshold"]
fn desktop_frame_cost() {
    for (count, turns) in [(0, 0), (150, 0), (1500, 0), (150, 1000)] {
        let (ctx, mut app, _peer) = shell(count);
        if turns > 0 {
            app.session = "fixture".into();
            let mut replay = Vec::new();
            for i in 0..turns {
                let id = format!("t{i}");
                for (event, text) in [
                    ("turn_start", ""),
                    ("user", "Check the latest changes"),
                    (
                        "assistant",
                        "The **latest** changes are in the local working copy.",
                    ),
                    ("turn_end", ""),
                ] {
                    replay.push(json!({"event":event, "session":"fixture", "turn_id":id, "text":text, "reason":"done"}));
                }
            }
            app.conversation.attach(
                &json!({"session":{"session_id":"fixture"},"running":false,"replay":replay}),
            );
            assert!(!app.conversation.is_empty());
        }
        let mut times = Vec::new();
        let mut immediate = 0;
        for n in 0..360 {
            let pointer = pos2(20. + ((n * 17) % 1150) as f32, 175. + (n % 450) as f32);
            let start = Instant::now();
            let out = frame(&ctx, &mut app, n, 1230., vec![Event::PointerMoved(pointer)]);
            std::hint::black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
            if n >= 60 {
                times.push(start.elapsed().as_micros());
            }
        }
        for n in 360..480 {
            let out = frame(&ctx, &mut app, n, 1230., vec![]);
            if n >= 420
                && out.viewport_output[&ViewportId::ROOT]
                    .repaint_delay
                    .is_zero()
            {
                immediate += 1;
            }
        }
        times.sort_unstable();
        println!(
            "rows={count} turns={turns} median_us={} p95_us={} idle_repaints={immediate}/60",
            times[150], times[285]
        );
    }
}

#[test]
fn dismissed_picker_keeps_the_pending_switch_without_closing_a_new_panel() {
    for via_settings in [true, false] {
        let (ctx, mut app, mut peer) = shell(0);
        app.panel = Some(Panel::Models);
        app.session = "active".into();
        app.model = "current".into();
        if via_settings {
            assert!(app.settings(json!({"op":"start","provider":"fixture","model":"next"})));
        } else {
            app.model_switch = app.request("model", json!({"session_id":"active","model":"next"}));
        }
        let (id, method, _) = peer.next().unwrap();
        app.close_popover();
        assert!(
            app.locked(),
            "a committed model switch must still be tracked"
        );
        app.panel = Some(Panel::Help);
        app.focus = false;
        peer.reply(
            id,
            &method,
            Ok(json!({"session_id":"active","model":"next",
            "connection_name":"fixture","accepted":true})),
        );
        app.receive(&ctx);
        assert_eq!(app.model, "next");
        assert_eq!(app.panel, Some(Panel::Help));
        assert!(!app.focus);
    }
}

#[test]
fn creating_a_conversation_leaves_a_later_panel_and_its_focus_alone() {
    for named in [false, true] {
        let (ctx, mut app, mut peer) = shell(0);
        app.panel = Some(Panel::Models);
        if named {
            assert!(app.settings(json!({"op":"start","provider":"fixture","model":"next"})));
        } else {
            app.opening = app.request("new", json!({"model":"next"}));
            app.carry_draft = true;
        }
        let (id, method, _) = peer.next().unwrap();
        app.close_popover();
        app.panel = Some(Panel::Help);
        app.focus = false;
        let reply = if named {
            json!({"session_id":"created"})
        } else {
            json!({"session":{"session_id":"created"}})
        };
        peer.reply(id, &method, Ok(reply));
        app.receive(&ctx);
        let (id, next, _) = peer.next().expect("expected attachment");
        assert_eq!(next, "attach");
        assert_eq!(app.panel, Some(Panel::Help));
        peer.reply(
            id,
            &next,
            Ok(json!({
                "session":{"session_id":"created","folderless":true,"cwd":"","model":"next"},
                "attached":true,"running":false,"live_tail":[],"recovery_required":false,"replay":[]
            })),
        );
        app.receive(&ctx);
        assert_eq!(app.session, "created");
        assert_eq!(app.panel, Some(Panel::Help));
        assert!(!app.focus);
    }
}

#[test]
fn visible_stream_tint_settles_without_the_working_indicator() {
    let ctx = Context::default();
    fonts(&ctx);
    let mut conv = Conversation::default();
    let theme = Theme::new(Color32::BLUE, false, true);
    theme.apply(&ctx);
    conv.configure(true, false, false);
    conv.attach(&json!({"session":{"session_id":"fixture"},"running":false}));
    conv.frame(&json!({"event":"turn_start","session":"fixture","turn_id":"tail"}));
    conv.frame(&json!({"event":"assistant_delta","session":"fixture","text":"Hello"}));
    let draw = |conv: &mut Conversation, time: f64| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640., 480.))),
            time: Some(time),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_clip_rect(Rect::from_min_size(Pos2::ZERO, vec2(640., 42.)));
                conv.show(ui, &theme, true);
            });
        });
        let color = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t)
                    if t.galley.text().contains("Hello")
                        && s.clip_rect.contains(t.pos + t.galley.size() * 0.5) =>
                {
                    Some(t.galley.job.sections.last().unwrap().format.color)
                }
                _ => None,
            })
            .expect("visible stream");
        (out.viewport_output[&ViewportId::ROOT].repaint_delay, color)
    };
    for n in 0..5 {
        draw(&mut conv, n as f64 * 0.1);
    }
    conv.frame(&json!({"event":"assistant_delta","session":"fixture","text":" again"}));
    let mut samples = Vec::new();
    for frame in 0..30 {
        let (delay, color) = draw(&mut conv, 1. + f64::from(frame) / 60.);
        samples.push(color);
        if !delay.is_zero() {
            break;
        }
    }
    assert!((10..30).contains(&samples.len()), "samples={samples:?}");
    assert_ne!(samples[0], samples[4]);
    assert_ne!(samples[4], *samples.last().unwrap());
    assert_eq!(*samples.last().unwrap(), draw(&mut conv, 2.).1);
}

#[test]
fn focus_loss_cancels_stale_clicks_and_preserves_a_new_press() {
    for case in [
        "split",
        "same_press",
        "same_release",
        "same_next_press",
        "complete_before_loss",
        "normal",
    ] {
        let (ctx, mut app, _peer) = shell(0);
        app.prefs.channel = updates::Channel::Off;
        app.focus = false;
        let mut time = 0.;
        let mut draw = |app: &mut Desktop, events: Vec<Event>, focused: bool| {
            use eframe::App;
            time += 1. / 60.;
            let mut frame = eframe::Frame::_new_kittest();
            let mut raw = RawInput {
                time: Some(time),
                focused,
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1230., 810.))),
                ..Default::default()
            };
            // eframe 0.32.3 calls this hook before Context::run.
            AppShell(None).raw_input_hook(&ctx, &mut raw);
            let out = ctx.run(raw, |ctx| app.update(ctx, &mut frame));
            let pos = |glyph: &str| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == glyph => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
            };
            let held = ctx.is_using_pointer();
            (held, pos(design::icons::GEAR), pos(design::icons::QUESTION))
        };
        draw(&mut app, vec![], true);
        let (_, pos, help) = draw(&mut app, vec![], true);
        let pos = pos.unwrap();
        let help = help.unwrap();
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let mut events = vec![Event::PointerMoved(pos), press(pos, true)];
        if case != "same_press" {
            assert!(draw(&mut app, std::mem::take(&mut events), true).0);
        }
        if case == "complete_before_loss" {
            draw(
                &mut app,
                vec![press(pos, false), Event::WindowFocused(false)],
                false,
            );
            assert_eq!(app.panel, Some(Panel::Settings));
            continue;
        }
        if case == "normal" {
            draw(&mut app, vec![press(pos, false)], true);
            assert_eq!(app.panel, Some(Panel::Settings));
            continue;
        }
        events.push(Event::WindowFocused(false));
        match case {
            "same_release" => {
                events.extend([Event::WindowFocused(true), press(pos, false)]);
                draw(&mut app, events, true);
            }
            "same_next_press" => {
                events.extend([
                    Event::WindowFocused(true),
                    Event::PointerMoved(help),
                    press(help, true),
                ]);
                draw(&mut app, events, true);
                draw(&mut app, vec![press(help, false)], true);
                assert_eq!(app.panel, Some(Panel::Help));
                continue;
            }
            _ => {
                draw(&mut app, events, false);
                draw(&mut app, vec![Event::WindowFocused(true)], true);
                draw(&mut app, vec![press(pos, false)], true);
            }
        }
        assert!(!ctx.is_using_pointer() && app.panel.is_none());
        draw(
            &mut app,
            vec![Event::PointerMoved(help), press(help, true)],
            true,
        );
        draw(&mut app, vec![press(help, false)], true);
        assert_eq!(app.panel, Some(Panel::Help));
    }
}
