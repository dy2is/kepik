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
