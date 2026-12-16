use super::{attached, send, Conversation};
use egui::{pos2, vec2, Color32, Context, Event, FullOutput, Pos2, RawInput, Rect, Shape};
use serde_json::json;

fn context() -> Context {
    let ctx = Context::default();
    crate::design::fonts(&ctx);
    ctx
}

fn show(
    ctx: &Context,
    c: &mut Conversation,
    time: f64,
    motion: bool,
    click: Option<bool>,
) -> FullOutput {
    let pointer = pos2(105., 30.);
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(440., 360.))),
        time: Some(time),
        events: vec![Event::PointerMoved(pointer)],
        ..Default::default()
    };
    if let Some(pressed) = click {
        input.events.push(Event::PointerButton {
            pos: pointer,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
    }
    let theme = crate::design::Theme::new(Color32::BLUE, false, motion);
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| c.show(ui, &theme, true));
    })
}

fn painted<'a>(output: &'a FullOutput, text: &str) -> Option<&'a egui::text::LayoutJob> {
    output.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.job.text == text => Some(t.galley.job.as_ref()),
        _ => None,
    })
}

fn wave(output: &FullOutput) -> Option<&[Pos2]> {
    output.shapes.iter().find_map(|s| match &s.shape {
        Shape::Path(p) if p.points.len() == 49 => Some(p.points.as_slice()),
        _ => None,
    })
}

#[test]
fn summary_is_opt_in_to_read_and_collapsible_even_while_streaming() {
    let ctx = context();
    let mut c = attached();
    send(&mut c, "turn_start", json!({}));
    send(
        &mut c,
        "thinking",
        json!({"summary":true,"response_id":"r","text":"Provider **summary**"}),
    );
    let label = crate::tr("Reasoning summary");
    let closed = show(&ctx, &mut c, 0., false, None);
    assert!(painted(&closed, label).is_some());
    assert!(painted(&closed, "Provider summary").is_none());
    show(&ctx, &mut c, 0.1, false, Some(true));
    let opened = show(&ctx, &mut c, 0.2, false, Some(false));
    assert!(painted(&opened, "Provider summary").is_some());
    send(
        &mut c,
        "thinking",
        json!({"summary":true,"response_id":"r","text":" appended."}),
    );
    let extended = show(&ctx, &mut c, 0.3, false, None);
    assert!(painted(&extended, "Provider summary appended.").is_some());
    c.configure(true, false, false);
    let hidden = show(&ctx, &mut c, 0.4, false, None);
    assert!(painted(&hidden, label).is_none());
    assert!(painted(&hidden, "Provider summary appended.").is_none());
    c.configure(true, true, false);
    show(&ctx, &mut c, 0.5, false, None);
    show(&ctx, &mut c, 0.6, false, Some(true));
    let closed = show(&ctx, &mut c, 0.7, false, Some(false));
    assert!(painted(&closed, label).is_some());
    assert!(painted(&closed, "Provider summary appended.").is_none());
    send(&mut c, "turn_end", json!({"reason":"done"}));
    assert!(!c.is_empty());
    c.configure(true, false, false);
    assert!(c.is_empty());
}

#[test]
fn disclosure_turns_without_delaying_or_shifting_the_content() {
    let ctx = context();
    let mut c = attached();
    send(&mut c, "turn_start", json!({}));
    send(
        &mut c,
        "thinking",
        json!({"summary":true,"response_id":"r","text":"Read the dates"}),
    );
    let mark = |out: &FullOutput| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Path(p) if p.points.len() == 3 => {
                    Some(p.points[1] - p.points[0].lerp(p.points[2], 0.5))
                }
                _ => None,
            })
            .expect("disclosure chevron")
    };
    let first = show(&ctx, &mut c, 0., true, None);
    assert!(mark(&first).x > 3.9);
    show(&ctx, &mut c, 0.1, true, Some(true));
    let opened = show(&ctx, &mut c, 0.12, true, Some(false));
    let anchor = center(&opened, "Read the dates").expect("visible on release");
    let midway = show(&ctx, &mut c, 0.17, true, None);
    assert!(mark(&midway).x > 1. && mark(&midway).y > 1.);
    assert_eq!(center(&midway, "Read the dates"), Some(anchor));
    let instant = show(&ctx, &mut c, 0.18, false, None);
    assert!(mark(&instant).y > 3.9);
    assert_eq!(center(&instant, "Read the dates"), Some(anchor));
    show(&ctx, &mut c, 0.2, false, Some(true));
    let closed = show(&ctx, &mut c, 0.22, false, Some(false));
    assert!(mark(&closed).x > 3.9);
    assert!(center(&closed, "Read the dates").is_none());
}

#[test]
fn progress_tracks_only_live_work_and_respects_reduced_motion() {
    let ctx = context();
    let mut c = attached();
    send(&mut c, "turn_start", json!({}));
    let start = show(&ctx, &mut c, 0., true, None);
    let later = show(&ctx, &mut c, 0.2, true, None);
    assert!(wave(&start).is_some());
    assert_ne!(wave(&start), wave(&later));
    let fixed = show(&ctx, &mut c, 0.4, false, None);
    let still = show(&ctx, &mut c, 0.6, false, None);
    assert!(wave(&fixed).is_some());
    assert_eq!(wave(&fixed), wave(&still));
    send(&mut c, "ask_request", json!({"ask_id":"question"}));
    assert!(wave(&show(&ctx, &mut c, 0.8, true, None)).is_none());
    send(&mut c, "ask_response", json!({"ask_id":"question"}));
    assert!(wave(&show(&ctx, &mut c, 1., true, None)).is_some());
    send(&mut c, "turn_end", json!({"reason":"done"}));
    assert!(wave(&show(&ctx, &mut c, 1.2, true, None)).is_none());
}

#[test]
fn live_tint_never_delays_text_or_splits_joined_emoji() {
    let ctx = context();
    let mut c = attached();
    let base = crate::design::Theme::new(Color32::BLUE, false, true).text;
    send(&mut c, "turn_start", json!({}));
    send(&mut c, "text", json!({"text":"First 👩"}));
    let fresh = show(&ctx, &mut c, 0., true, None);
    assert_ne!(
        painted(&fresh, "First 👩").unwrap().sections[0]
            .format
            .color,
        base
    );
    let settled = show(&ctx, &mut c, 0.2, true, None);
    assert_eq!(
        painted(&settled, "First 👩").unwrap().sections[0]
            .format
            .color,
        base
    );
    send(&mut c, "text", json!({"text":"\u{200d}💻"}));
    let joined = show(&ctx, &mut c, 0.25, true, None);
    let job = painted(&joined, "First 👩‍💻").unwrap();
    assert_eq!(job.sections.len(), 2);
    assert_eq!(&job.text[job.sections[1].byte_range.clone()], "👩‍💻");
    assert_eq!(job.sections[0].format.color, base);
    assert_ne!(job.sections[1].format.color, base);
    send(
        &mut c,
        "assistant_committed",
        json!({"text":"First 👩‍💻, done."}),
    );
    let committed = show(&ctx, &mut c, 0.26, true, None);
    let job = painted(&committed, "First 👩‍💻, done.").unwrap();
    assert_eq!(job.sections[0].format.color, base);
    for (enabled, motion, text) in [(true, false, "Static"), (false, true, "Immediate")] {
        c.configure(enabled, true, false);
        send(&mut c, "provider_request", json!({}));
        send(&mut c, "text", json!({"text":text}));
        let frame = show(&ctx, &mut c, 0.3, motion, None);
        assert_eq!(
            painted(&frame, text).unwrap().sections[0].format.color,
            base
        );
    }
}

fn center(output: &FullOutput, text: &str) -> Option<Pos2> {
    output.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.job.text == text => Some(t.pos + t.galley.size() * 0.5),
        _ => None,
    })
}

#[test]
fn message_actions_follow_hover_without_reflow_and_copy_original_markdown() {
    use egui_phosphor::regular as icon;
    let ctx = context();
    let mut c = attached();
    send(&mut c, "turn_start", json!({"turn_id":"t1"}));
    send(&mut c, "user", json!({"text":"First question"}));
    send(&mut c, "assistant", json!({"text":"**First reply**"}));
    send(&mut c, "turn_end", json!({"reason":"done"}));
    let theme = crate::design::Theme::new(Color32::BLUE, false, false);
    let mut frame = |point, click: Option<bool>, enabled| {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(540., 400.))),
            events: vec![Event::PointerMoved(point)],
            ..Default::default()
        };
        if let Some(pressed) = click {
            input.events.push(Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let mut branch = None;
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| branch = c.show(ui, &theme, enabled));
        });
        (out, branch)
    };
    let away = pos2(5., 350.);
    frame(away, None, true);
    let (idle, _) = frame(away, None, true);
    assert!(center(&idle, icon::COPY).is_none());
    let user = center(&idle, "First question").unwrap();
    let assistant = center(&idle, "First reply").unwrap();
    let (hover, _) = frame(user, None, true);
    assert_eq!(center(&hover, "First reply"), Some(assistant));
    assert!(center(&hover, icon::GIT_BRANCH).is_none());
    let pencil = center(&hover, icon::PENCIL_SIMPLE).unwrap();
    let (over, _) = frame(pencil, None, true);
    assert_eq!(center(&over, icon::PENCIL_SIMPLE), Some(pencil));
    frame(pencil, Some(true), true);
    let edit = frame(pencil, Some(false), true).1.unwrap();
    assert_eq!(edit.turn, "t1");
    assert_eq!(edit.draft.as_deref(), Some("First question"));
    let (hover, _) = frame(assistant, None, true);
    assert!(center(&hover, icon::PENCIL_SIMPLE).is_none());
    let fork = center(&hover, icon::GIT_BRANCH).unwrap();
    let copy = center(&hover, icon::COPY).unwrap();
    frame(copy, Some(true), true);
    let (copied, _) = frame(copy, Some(false), true);
    assert!(copied
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd,egui::OutputCommand::CopyText(s) if s=="**First reply**")));
    assert!(center(&frame(copy, None, true).0, icon::CHECK).is_some());
    frame(fork, Some(true), true);
    let branch = frame(fork, Some(false), true).1.unwrap();
    assert_eq!(branch.turn, "t1");
    assert!(branch.draft.is_none());
    assert!(center(&frame(away, None, true).0, icon::GIT_BRANCH).is_none());
    assert!(center(&frame(user, None, false).0, icon::PENCIL_SIMPLE).is_none());
}

#[test]
fn only_closed_turns_expose_their_prompt_and_last_reply_as_branch_points() {
    let mut c = attached();
    send(&mut c, "turn_start", json!({"turn_id":"first"}));
    send(&mut c, "user", json!({"text":"A"}));
    send(&mut c, "assistant", json!({"text":"Interim"}));
    send(&mut c, "assistant", json!({"text":"Final"}));
    assert!(c.branch_points.is_empty());
    send(&mut c, "turn_end", json!({"reason":"done"}));
    assert_eq!(c.branch_points.len(), 2);
    assert_eq!(c.branch_points[&0], "first");
    assert_eq!(c.branch_points[&2], "first");
    send(&mut c, "turn_start", json!({"turn_id":"second"}));
    send(&mut c, "user", json!({"text":"B"}));
    send(&mut c, "turn_suspend", json!({}));
    assert_eq!(c.branch_points.len(), 2);
}
