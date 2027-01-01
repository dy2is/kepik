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

fn history_for_motion(app: &mut Desktop, motion: bool) {
    app.theme.motion = motion;
    app.session = "fixture".into();
    app.model = "fixture".into();
    app.draft = "Keep this draft".into();
    let mut replay = Vec::new();
    for i in 0..24 {
        for (event, text) in [
            ("turn_start", String::new()),
            ("user", format!("Prompt {i}")),
            ("assistant", format!("Answer {i}")),
            ("turn_end", String::new()),
        ] {
            replay.push(json!({"session":"fixture","turn_id":format!("t{i}"),
                "event":event,"text":text,"reason":"done"}));
        }
    }
    app.conversation
        .attach(&json!({"session":{"session_id":"fixture"},"replay":replay}));
}

fn active_agent_for_motion(app: &mut Desktop, motion: bool) {
    history_for_motion(app, motion);
    for mut event in [
        json!({"event":"turn_start"}),
        json!({"event":"subagent_spawn","child_session_id":"agent","handle":"alpha","name":"Oak"}),
        json!({"event":"text","text":"Parent reply"}),
    ] {
        event["session"] = json!("fixture");
        event["turn_id"] = json!("active");
        app.conversation.frame(&event);
    }
}

fn visible_below_title(out: &FullOutput, text: &str) -> Option<Rect> {
    out.shapes.iter().rev().find_map(|s| {
        let Shape::Text(t) = &s.shape else {
            return None;
        };
        let rect = Rect::from_min_size(t.pos, t.galley.size());
        (t.galley.job.text == text && rect.top() >= 60. && s.clip_rect.intersects(rect))
            .then(|| s.clip_rect.intersect(rect))
    })
}

#[test]
fn navigation_motion_reflows_history_at_most_once_per_transition() {
    for motion in [true, false] {
        let (ctx, mut app, _peer) = shell(1);
        history_for_motion(&mut app, motion);
        let mut n = 0;
        for (compact, expanded) in [
            (false, false),
            (true, false),
            (false, false),
            (false, true),
            (false, false),
        ] {
            app.prefs.compact = compact;
            app.editor.expanded = expanded;
            let before = app.conversation.transcript_entries_built();
            let frames = if motion { 36 } else { 2 };
            let mut list_positions = Vec::new();
            for step in 0..frames {
                let out = frame(&ctx, &mut app, n, 1050., vec![]);
                n += 1;
                let list = visible_below_title(&out, tr("New conversation"));
                let answer = visible_below_title(&out, "Answer 23");
                if let Some(rect) = list {
                    if let Some(reply) = answer {
                        assert!(rect.right() < reply.left());
                    }
                    list_positions.push(rect.right());
                }
                if step + 1 == frames {
                    assert_eq!(list.is_some(), !compact && !expanded);
                    assert!(expanded || answer.is_some(), "latest answer visible");
                    assert!(visible_below_title(&out, "Keep this draft").is_some());
                }
            }
            if !compact && !expanded {
                let moved = list_positions.windows(2).any(|p| (p[0] - p[1]).abs() > 0.1);
                assert_eq!(moved, motion);
            }
            let builds = app.conversation.transcript_entries_built() - before;
            assert!(
                builds <= 48,
                "{builds} builds for compact={compact} expanded={expanded}"
            );
            assert_eq!(app.draft, "Keep this draft");
        }
    }
}

#[test]
fn agent_sheet_motion_reflows_history_once_and_keeps_parent_controls_clear() {
    use design::icons as ic;
    for motion in [true, false] {
        let (ctx, mut app, _peer) = shell(0);
        active_agent_for_motion(&mut app, motion);
        let mut n = 0;
        let mut draw = |app: &mut Desktop, events| {
            n += 1;
            frame(&ctx, app, n, 1050., events)
        };
        for _ in 0..32 {
            draw(&mut app, vec![]);
        }
        let rows = app.conversation.transcript_entries_built();
        assert!(rows >= 48);
        app.open_agent(0, true);
        let mut positions = Vec::new();
        let mut close = None;
        let frames = if motion { 36 } else { 2 };
        for _ in 0..frames {
            let out = draw(&mut app, vec![]);
            let stop = visible_below_title(&out, ic::STOP).expect("parent stop");
            let send = visible_below_title(&out, ic::ARROW_UP).expect("parent send");
            assert!(stop.right() < send.left());
            // The parent also names Oak in its own transcript.
            if let Some(title) = visible_below_title(&out, "Oak").filter(|r| r.left() > 600.) {
                positions.push(title.left());
                assert!(send.right() < title.left());
                if let Some(reply) = visible_below_title(&out, "Parent reply") {
                    assert!(reply.right() < title.left());
                }
            }
            close = visible_below_title(&out, ic::X);
        }
        assert!(!positions.is_empty());
        assert_eq!(
            positions.windows(2).any(|p| (p[0] - p[1]).abs() > 0.1),
            motion
        );
        assert_eq!(app.conversation.transcript_entries_built(), rows * 2);
        let pos = close.expect("sheet close").center();
        for pressed in [true, false] {
            draw(
                &mut app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(!app.threads.inspecting());
        for _ in 0..36 {
            draw(&mut app, vec![]);
        }
        assert_eq!(
            app.conversation.transcript_entries_built(),
            rows * 2,
            "closing the sheet reuses the measured parent width"
        );
        assert_eq!(app.draft, "Keep this draft");
    }
}

#[test]
fn compact_agent_motion_keeps_transcripts_separate_across_breakpoints() {
    for motion in [true, false] {
        let (ctx, mut app, _peer) = shell(0);
        active_agent_for_motion(&mut app, motion);
        let mut n = 0;
        for (width, inspect) in [
            (530., false),
            (530., true),
            (1050., true),
            (530., true),
            (530., false),
        ] {
            if inspect && !app.threads.inspecting() {
                app.open_agent(0, true);
            } else if !inspect && app.threads.inspecting() {
                app.threads.root();
            }
            let compact = width < 840.;
            let frames = if motion { 36 } else { 2 };
            let mut positions = Vec::new();
            for step in 0..frames {
                // Check hidden parent controls even if a zero opacity would
                // suppress their glyphs in the shared compact surface.
                app.model_anchor = None;
                let out = frame(&ctx, &mut app, n, width, vec![]);
                n += 1;
                let draft = visible_below_title(&out, "Keep this draft");
                let breadcrumb = visible_below_title(&out, tr("Conversation"));
                let close = visible_below_title(&out, design::icons::X);
                assert!(compact || breadcrumb.is_none());
                assert!(!compact || close.is_none());
                if let Some(crumb) = breadcrumb {
                    positions.push(crumb.left());
                    assert!(
                        app.model_anchor.is_none(),
                        "hidden parent composer laid out"
                    );
                    assert!(draft.is_none());
                    assert!(visible_below_title(&out, "Parent reply").is_none());
                }
                if step + 1 == frames {
                    assert_eq!(breadcrumb.is_some(), compact && inspect);
                    assert_eq!(close.is_some(), !compact && inspect);
                    assert_eq!(draft.is_some(), !compact || !inspect);
                    assert_eq!(app.model_anchor.is_some(), !compact || !inspect);
                    assert!(visible_below_title(&out, design::icons::STOP).is_some());
                }
            }
            if compact && inspect {
                assert_eq!(
                    positions.windows(2).any(|p| (p[0] - p[1]).abs() > 0.1),
                    motion
                );
            }
            assert_eq!(app.draft, "Keep this draft");
        }
    }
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

/// A window attached to one session whose last durable event is an error, with
/// motion disabled so a painted click lands on the frame that drew it.
fn failed_desktop() -> (Context, Desktop, bridge::fixture::Peer) {
    let (ctx, mut app, peer) = shell(0);
    app.prefs.channel = updates::Channel::Off;
    app.prefs.reduce_motion = true;
    app.theme.motion = false;
    app.session = "fixture".into();
    app.model = "fixture".into();
    app.conversation.attach(&json!({
        "session":{"session_id":"fixture"},
        "running":false,
        "replay":[
            {"session":"fixture","event":"turn_start","turn_id":"t1"},
            {"session":"fixture","event":"user","text":"Check the build"},
            {"session":"fixture","event":"error","turn_id":"t1","terminal":true,
             "message":"provider stream failed"}
        ]
    }));
    (ctx, app, peer)
}

fn painted_center(output: &FullOutput, text: &str) -> Option<Pos2> {
    output.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.job.text == text => Some(t.pos + t.galley.size() * 0.5),
        _ => None,
    })
}

fn press_at(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::default(),
    }
}

/// Every `report` request the in-memory peer received since the last drain.
fn report_requests(peer: &mut bridge::fixture::Peer) -> Vec<(u64, Value)> {
    let mut found = Vec::new();
    while let Some((id, method, params)) = peer.next() {
        if method == report::METHOD {
            found.push((id, params));
        }
    }
    found
}

fn click_report(
    ctx: &Context,
    app: &mut Desktop,
    peer: &mut bridge::fixture::Peer,
) -> Vec<(u64, Value)> {
    frame(ctx, app, 0, 1230., vec![]);
    let out = frame(ctx, app, 1, 1230., vec![]);
    assert!(
        report_requests(peer).is_empty(),
        "nothing is requested before the operator asks"
    );
    let point = painted_center(&out, tr("Report this problem")).expect("report action");
    for (n, pressed) in [(2, true), (3, false)] {
        frame(
            ctx,
            app,
            n,
            1230.,
            vec![Event::PointerMoved(point), press_at(point, pressed)],
        );
    }
    report_requests(peer)
}

#[test]
fn the_failure_message_sends_exactly_one_report_request_for_the_session() {
    let (ctx, mut app, mut peer) = failed_desktop();
    let sent = click_report(&ctx, &mut app, &mut peer);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1, json!({"session_id":"fixture"}));
    // A second click while the reply is pending must not send a second report.
    let pending = frame(&ctx, &mut app, 4, 1230., vec![]);
    assert!(painted_center(&pending, tr("Report this problem")).is_none());
    let point = painted_center(&pending, tr("Preparing the report…")).expect("pending action");
    for (n, pressed) in [(5, true), (6, false)] {
        frame(
            &ctx,
            &mut app,
            n,
            1230.,
            vec![Event::PointerMoved(point), press_at(point, pressed)],
        );
    }
    assert!(
        report_requests(&mut peer).is_empty(),
        "one report at a time"
    );
}

#[test]
fn no_report_is_sent_without_an_attached_session() {
    let (_ctx, mut app, mut peer) = shell(0);
    app.prefs.channel = updates::Channel::Off;
    app.request_report();
    assert!(
        report_requests(&mut peer).is_empty(),
        "an empty session id must never reach the daemon"
    );
    assert_eq!(
        app.error,
        tr("Open a conversation before reporting a problem.")
    );
}

#[test]
fn a_correlated_report_is_never_sent_twice_and_ignores_a_stale_reply() {
    let (ctx, mut app, mut peer) = failed_desktop();
    app.request_report();
    app.request_report();
    let sent = report_requests(&mut peer);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1, json!({"session_id":"fixture"}));
    // A reply for any other id must not settle this request or open a page.
    peer.reply(
        sent[0].0 + 1,
        report::METHOD,
        Ok(json!({"markdown":"# x","issue_url":"https://example.test/stale"})),
    );
    let out = ctx.run(RawInput::default(), |ctx| app.receive(ctx));
    assert!(
        out.platform_output.commands.is_empty(),
        "{:?}",
        out.platform_output.commands
    );
    assert!(app.conversation.report_pending());
    peer.reply(
        sent[0].0,
        report::METHOD,
        Ok(json!({"markdown":"# x","issue_url":"https://example.test/issue"})),
    );
    let out = ctx.run(RawInput::default(), |ctx| app.receive(ctx));
    assert!(matches!(
        out.platform_output.commands.as_slice(),
        [OutputCommand::OpenUrl(open)] if open.url == "https://example.test/issue"
    ));
}

#[test]
fn a_successful_report_opens_the_daemon_page_and_claims_nothing_was_sent() {
    let (ctx, mut app, mut peer) = failed_desktop();
    let sent = click_report(&ctx, &mut app, &mut peer);
    let url = "https://github.com/dy2is/kepik/issues/new?title=Crash&body=steps";
    peer.reply(
        sent[0].0,
        report::METHOD,
        Ok(json!({"markdown":"# Crash\n\nsteps","issue_url":url})),
    );
    let out = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1230., 810.))),
            ..Default::default()
        },
        |ctx| app.receive(ctx),
    );
    assert!(
        matches!(
            out.platform_output.commands.as_slice(),
            [OutputCommand::OpenUrl(open)] if open.url == url && open.new_tab
        ),
        "{:?}",
        out.platform_output.commands
    );
    let out = frame(&ctx, &mut app, 7, 1230., vec![]);
    assert!(painted_center(
        &out,
        tr("The issue page is prefilled in your browser. Nothing was sent.")
    )
    .is_some());
    assert!(painted_center(&out, tr("Report this problem")).is_none());
}

#[test]
fn a_failed_report_surfaces_the_daemon_message_and_opens_nothing() {
    let (ctx, mut app, mut peer) = failed_desktop();
    let sent = click_report(&ctx, &mut app, &mut peer);
    peer.reply(
        sent[0].0,
        report::METHOD,
        Err("report refused: no events".into()),
    );
    let out = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1230., 810.))),
            ..Default::default()
        },
        |ctx| app.receive(ctx),
    );
    assert!(
        !out.platform_output
            .commands
            .iter()
            .any(|command| matches!(command, OutputCommand::OpenUrl(_))),
        "{:?}",
        out.platform_output.commands
    );
    let out = frame(&ctx, &mut app, 7, 1230., vec![]);
    assert!(painted_center(&out, "report refused: no events").is_some());
    assert!(painted_center(&out, tr("Report this problem")).is_some());
}
