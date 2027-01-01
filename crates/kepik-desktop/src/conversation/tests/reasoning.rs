use super::super::render::parsed_bytes;
use super::{attached, send, Conversation, ReasoningView, Row};
use crate::design::Theme;
use crate::tr;
use egui::accesskit::{Action, ActionRequest, Node, NodeId};
use egui::{
    pos2, vec2, Color32, Context, Event, FullOutput, Key, Modifiers, Pos2, RawInput, Rect, Shape,
    ViewportId,
};
use serde_json::{json, Value};
use std::time::Duration;

fn context() -> Context {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::design::fonts(&ctx);
    ctx
}

fn paint(
    ctx: &Context,
    c: &mut Conversation,
    time: f64,
    t: Theme,
    events: Vec<Event>,
) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(440., 360.))),
        time: Some(time),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| c.show(ui, &t, true));
    })
}

fn still() -> Theme {
    Theme::new(Color32::BLUE, false, false)
}

fn show(ctx: &Context, c: &mut Conversation, time: f64) -> FullOutput {
    paint(ctx, c, time, still(), vec![])
}

fn node(out: &FullOutput, name: &str) -> Option<(NodeId, Node)> {
    out.platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(name))
        .cloned()
}

fn expanded(out: &FullOutput, name: &str) -> Option<bool> {
    node(out, name)
        .unwrap_or_else(|| panic!("{name}"))
        .1
        .is_expanded()
}

fn toggle(ctx: &Context, c: &mut Conversation, time: f64, name: &str) {
    let (target, _) = node(&show(ctx, c, time), name).unwrap();
    let click = Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target,
        data: None,
    });
    paint(ctx, c, time + 0.01, still(), vec![click]);
}

fn texts(out: &FullOutput) -> Vec<String> {
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect()
}

fn sees(out: &FullOutput, text: &str) -> bool {
    texts(out).iter().any(|s| s == text)
}

fn raw(id: &str, text: &str, elapsed: u64) -> Value {
    json!({"response_id":id,"text":text,"summary":false,"reasoning":"raw","elapsed_ms":elapsed})
}

fn thinking(view: ReasoningView) -> Conversation {
    let mut c = attached();
    c.set_reasoning_view(view);
    send(&mut c, "turn_start", json!({"turn_id":"t"}));
    send(&mut c, "provider_request", json!({"request_id":"r"}));
    send(&mut c, "thinking", raw("r", "Look at **main.rs**", 400));
    c
}

fn is_open(c: &Conversation, i: usize) -> bool {
    matches!(&c.rows[i], Row::Summary { open: true, .. })
}

#[test]
fn only_marked_reasoning_is_shown_and_never_a_signature() {
    let mut c = attached();
    send(&mut c, "turn_start", json!({"turn_id":"t"}));
    for payload in [
        json!({"response_id":"r","text":"old row"}),
        json!({"response_id":"r","text":"old row","summary":false}),
        json!({"response_id":"r","text":"unknown kind","summary":false,"reasoning":"encrypted"}),
        json!({"response_id":"r","text":"no summary flag","reasoning":"raw"}),
        json!({"response_id":"r","text":"null flag","summary":null,"reasoning":"raw"}),
        json!({"response_id":"r","signature":"opaque","summary":false,"reasoning":"raw"}),
    ] {
        send(&mut c, "thinking", payload);
    }
    assert!(c.rows.is_empty());
    send(&mut c, "thinking", raw("r", "Real", 0));
    assert!(matches!(&c.rows[..], [Row::Summary { text, .. }] if text == "Real"));
}

#[test]
fn marked_rows_still_need_a_request_in_the_current_turn() {
    let mut c = thinking(ReasoningView::Auto);
    let mut earlier = raw("r", "wrong", 3000);
    earlier["turn_id"] = json!("earlier");
    c.reasoning(&earlier);
    c.reasoning(&raw("  ", "stray", 1200));
    c.reasoning(&json!({"payload":raw("r", " next", 120)}));
    assert!(
        matches!(&c.rows[..],[Row::Summary{text,note,..}] if text=="Look at **main.rs** next" && note.elapsed_ms==Some(400))
    );
}

#[test]
fn the_title_follows_the_state_and_the_accessible_name_ignores_the_clock() {
    let ctx = context();
    let mut c = thinking(ReasoningView::Auto);
    let first = show(&ctx, &mut c, 0.);
    assert!(sees(&first, "Reasoning") && !sees(&first, "0 s"));
    let (id, _) = node(&first, "Reasoning").unwrap();
    send(&mut c, "thinking", raw("r", " then lib.rs", 12_700));
    let later = show(&ctx, &mut c, 0.1);
    assert!(sees(&later, "Reasoning") && sees(&later, "12 s"));
    assert_eq!(node(&later, "Reasoning").unwrap().0, id);
    send(&mut c, "text", json!({"text":"Done"}));
    let done = show(&ctx, &mut c, 0.2);
    let title = format!("{} 12 s", tr("Reasoned for"));
    assert!(sees(&done, &title) && !sees(&done, "12 s"));
    assert_eq!(node(&done, &title).unwrap().0, id, "focus stays in place");

    let mut c = attached();
    c.set_reasoning_view(ReasoningView::Folded);
    send(&mut c, "turn_start", json!({"turn_id":"t"}));
    for (request, elapsed) in [
        ("short", Some(999)),
        ("unknown", None),
        ("long", Some(75_000)),
    ] {
        let mut frame = json!({"response_id":request,"text":"Summary","summary":true});
        if let Some(ms) = elapsed {
            frame["elapsed_ms"] = json!(ms);
        }
        send(&mut c, "thinking", frame);
    }
    send(&mut c, "turn_end", json!({"turn_id":"t","reason":"done"}));
    let out = show(&context(), &mut c, 0.);
    let label = tr("Reasoning summary");
    assert_eq!(texts(&out).iter().filter(|s| *s == label).count(), 3);
    assert_eq!(texts(&out).iter().filter(|s| s.ends_with(" s")).count(), 1);
    assert!(sees(&out, "1 min 15 s"));
    assert!(node(&out, &format!("{label} · 1 min 15 s")).is_some());
}

#[test]
fn an_open_block_leaves_room_under_its_header_and_the_bar_starts_at_the_text() {
    let ctx = context();
    let mut c = thinking(ReasoningView::Open);
    show(&ctx, &mut c, 0.);
    let out = show(&ctx, &mut c, 0.1);
    let header = node(&out, tr("Reasoning")).unwrap().1.bounds().unwrap();
    let text = out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == "Look at main.rs" => Some(t.pos.y),
        _ => None,
    });
    let bar = out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Rect(r) if r.rect.width() == 3. => Some(r.rect.top()),
        _ => None,
    });
    let (text, bar) = (text.unwrap(), bar.unwrap());
    assert!(f64::from(text) >= header.y1 + 8.);
    assert!((text - bar).abs() <= 4., "text {text}, bar {bar}");
}

#[test]
fn automatic_opens_while_thinking_and_folds_for_whatever_comes_next() {
    for (kind, payload) in [
        ("text", json!({"text":"Answer"})),
        ("tool", json!({"call_id":"c","tool":"read"})),
        ("provider_done", json!({"request_id":"r"})),
        ("provider_request", json!({"request_id":"next"})),
        ("provider_error", json!({})),
        ("provider_cancelled", json!({})),
        ("error", json!({"message":"boom"})),
        ("turn_end", json!({"turn_id":"t","reason":"cancelled"})),
    ] {
        let ctx = context();
        let mut c = thinking(ReasoningView::Auto);
        let live = show(&ctx, &mut c, 0.);
        assert_eq!(expanded(&live, "Reasoning"), Some(true));
        assert!(sees(&live, "Look at main.rs"));
        // An empty text frame carries no answer.
        send(&mut c, "text", json!({"text":""}));
        assert!(is_open(&c, 0));
        send(&mut c, kind, payload);
        let done = show(&ctx, &mut c, 0.1);
        assert_eq!(expanded(&done, "Reasoning"), Some(false), "{kind}");
        assert!(!sees(&done, "Look at main.rs"), "{kind}");
        // A late piece of the same reasoning does not open it again.
        send(&mut c, "thinking", raw("r", " late", 500));
        assert!(!is_open(&c, 0));
    }
    for (view, open) in [(ReasoningView::Open, true), (ReasoningView::Folded, false)] {
        let mut c = thinking(view);
        assert_eq!(is_open(&c, 0), open);
        send(&mut c, "text", json!({"text":"Answer"}));
        assert_eq!(is_open(&c, 0), open);
    }
}

#[test]
fn a_choice_on_one_block_wins_over_the_preference_and_the_end_of_reasoning() {
    let ctx = context();
    let mut c = thinking(ReasoningView::Auto);
    toggle(&ctx, &mut c, 0., "Reasoning");
    assert!(!is_open(&c, 0));
    send(&mut c, "thinking", raw("r", " more", 500));
    assert!(!is_open(&c, 0), "a delta does not open it again");
    toggle(&ctx, &mut c, 0.1, "Reasoning");
    send(&mut c, "text", json!({"text":"Answer"}));
    show(&ctx, &mut c, 0.2);
    assert!(is_open(&c, 0), "an unfolded block stays unfolded");
    send(&mut c, "provider_request", json!({"request_id":"r2"}));
    send(&mut c, "thinking", raw("r2", "Second", 500));
    send(&mut c, "text", json!({"text":"More"}));
    let second = c.rows.len() - 2;
    for (view, other) in [
        (ReasoningView::Folded, false),
        (ReasoningView::Open, true),
        (ReasoningView::Auto, false),
    ] {
        c.set_reasoning_view(view);
        assert!(is_open(&c, 0));
        assert_eq!(is_open(&c, second), other);
    }
}

#[test]
fn a_fold_choice_survives_reopening_the_conversation() {
    let ctx = context();
    let events = json!([
        {"session":"project","event":"turn_start","turn_id":"t","journal_n":1},
        {"session":"project","event":"thinking","journal_n":2,"response_id":"a","text":"First",
            "summary":false,"reasoning":"raw"},
        {"session":"project","event":"assistant","journal_n":3,"text":"One"},
        {"session":"project","event":"thinking","journal_n":4,"response_id":"b","text":"Second",
            "summary":false,"reasoning":"raw"},
        {"session":"project","event":"assistant","journal_n":5,"text":"Two"},
        {"session":"project","event":"turn_end","turn_id":"t","journal_n":6,"reason":"done"}
    ]);
    let snapshot = json!({"session":{"session_id":"project"},"replay":events});
    let mut c = attached();
    c.set_reasoning_view(ReasoningView::Auto);
    c.attach(&snapshot);
    show(&ctx, &mut c, 0.);
    assert!(!is_open(&c, 0) && !is_open(&c, 2));
    assert!(c.take_new_folds().is_empty(), "painting saves nothing");
    toggle(&ctx, &mut c, 0.1, "Reasoning");
    let saved = c.take_new_folds();
    assert_eq!(saved, [("a".to_owned(), true)]);
    assert!(c.take_new_folds().is_empty());
    // A reconnection replays the same session into the same view.
    c.attach(&snapshot);
    assert!(is_open(&c, 0) && !is_open(&c, 2));
    // A new window only has the saved choices.
    let mut fresh = Conversation::default();
    fresh.set_reasoning_view(ReasoningView::Auto);
    fresh.restore_folds("project", &saved);
    fresh.attach(&snapshot);
    assert!(is_open(&fresh, 0) && !is_open(&fresh, 2));
    // Another session with the same request ID is not affected.
    let mut other = Conversation::default();
    other.set_reasoning_view(ReasoningView::Auto);
    other.restore_folds("another", &saved);
    other.attach(&snapshot);
    assert!(!is_open(&other, 0));
}

#[test]
fn folded_hidden_or_distant_reasoning_is_never_parsed() {
    let ctx = context();
    let long = "A **long** line of thought.\n\n".repeat(400);
    let mut c = thinking(ReasoningView::Folded);
    show(&ctx, &mut c, 0.);
    let start = parsed_bytes();
    send(&mut c, "thinking", raw("r", &long, 900));
    show(&ctx, &mut c, 0.1);
    c.configure(true, false, false);
    c.set_reasoning_view(ReasoningView::Open);
    send(&mut c, "thinking", raw("r", &long, 950));
    let hidden = show(&ctx, &mut c, 0.2);
    assert_eq!(parsed_bytes(), start);
    assert!(node(&hidden, "Reasoning").is_none());
    c.configure(true, true, false);
    show(&ctx, &mut c, 0.3);
    assert!(parsed_bytes() > start);
    // The reader goes back to the top of a conversation that keeps growing.
    let mut c = attached();
    c.set_reasoning_view(ReasoningView::Auto);
    send(&mut c, "turn_start", json!({"turn_id":"t"}));
    send(
        &mut c,
        "assistant",
        json!({"text":"Before\n\n".repeat(200)}),
    );
    send(&mut c, "thinking", raw("r", "Thinking", 900));
    show(&ctx, &mut c, 1.);
    scroll(&ctx, &mut c, 1.1, 100_000.);
    show(&ctx, &mut c, 1.2);
    assert!(c.show_latest);
    let start = parsed_bytes();
    let top = show(&ctx, &mut c, 1.3);
    let visible = parsed_bytes() - start;
    send(&mut c, "thinking", raw("r", &long, 1000));
    let same = show(&ctx, &mut c, 1.4);
    assert_eq!(parsed_bytes() - start, 2 * visible);
    assert_eq!(texts(&top), texts(&same));
}

fn scroll(ctx: &Context, c: &mut Conversation, time: f64, by: f32) {
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0., by),
        modifiers: Modifiers::NONE,
    };
    let at = Event::PointerMoved(pos2(200., 150.));
    paint(ctx, c, time, still(), vec![at, wheel]);
    for step in 1..40 {
        show(ctx, c, time + f64::from(step) * 0.002);
    }
}

#[test]
fn folding_waits_for_a_reader_who_scrolled_up() {
    let ctx = context();
    let mut c = attached();
    c.set_reasoning_view(ReasoningView::Auto);
    send(&mut c, "turn_start", json!({"turn_id":"t"}));
    send(
        &mut c,
        "thinking",
        raw("r", &"Line of thought\n\n".repeat(80), 900),
    );
    show(&ctx, &mut c, 0.);
    show(&ctx, &mut c, 0.01);
    scroll(&ctx, &mut c, 0.1, 500.);
    assert!(c.show_latest);
    let before = show(&ctx, &mut c, 0.3);
    send(&mut c, "text", json!({"text":"Answer"}));
    let after = show(&ctx, &mut c, 0.4);
    assert!(is_open(&c, 0), "what they read is still there");
    assert_eq!(texts(&before)[..4], texts(&after)[..4]);
    scroll(&ctx, &mut c, 0.5, -100_000.);
    show(&ctx, &mut c, 0.7);
    show(&ctx, &mut c, 0.8);
    assert!(!is_open(&c, 0));
}

#[test]
fn the_newest_words_are_tinted_at_once_and_reduced_motion_stays_asleep() {
    let ctx = context();
    let mut c = thinking(ReasoningView::Auto);
    let moving = Theme::new(Color32::BLUE, false, true);
    let color = |out: &FullOutput, end: &str| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.job.text.ends_with(end) => {
                    Some(t.galley.job.sections.last().unwrap().format.color)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{end} is painted in the first frame"))
    };
    for step in 0..40 {
        paint(&ctx, &mut c, f64::from(step) * 0.016, moving, vec![]);
    }
    send(&mut c, "thinking", raw("r", " fresh", 600));
    let fresh = paint(&ctx, &mut c, 1., moving, vec![]);
    assert_ne!(color(&fresh, "fresh"), moving.text);
    let settled = paint(&ctx, &mut c, 1.2, moving, vec![]);
    assert_eq!(color(&settled, "fresh"), moving.text);

    send(&mut c, "thinking", raw("r", " calm", 700));
    let calm = show(&ctx, &mut c, 1.3);
    assert_eq!(color(&calm, "calm"), still().text);
    show(&ctx, &mut c, 1.4);
    let idle = show(&ctx, &mut c, 1.5);
    assert_eq!(
        idle.viewport_output[&ViewportId::ROOT].repaint_delay,
        Duration::MAX
    );
    // Folding is immediate too.
    send(&mut c, "text", json!({"text":"Answer"}));
    let folded = show(&ctx, &mut c, 1.6);
    assert!(!texts(&folded).iter().any(|s| s.ends_with("calm")));
}

#[test]
fn the_header_is_a_full_target_that_works_from_the_keyboard() {
    let ctx = context();
    let mut c = thinking(ReasoningView::Folded);
    let first = show(&ctx, &mut c, 0.);
    let (target, header) = node(&first, "Reasoning").unwrap();
    let bounds = header.bounds().unwrap();
    assert!(bounds.height() >= 48. && bounds.width() >= 48.);
    assert_eq!(header.is_expanded(), Some(false));
    let focus = Event::AccessKitActionRequest(ActionRequest {
        action: Action::Focus,
        target,
        data: None,
    });
    paint(&ctx, &mut c, 0.1, still(), vec![focus]);
    for (step, key) in [Key::Enter, Key::Space].into_iter().enumerate() {
        let press = Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let out = paint(&ctx, &mut c, 0.2 + step as f64, still(), vec![press]);
        assert_eq!(expanded(&out, "Reasoning"), Some(step == 0));
    }
}

#[test]
fn reasoning_is_not_part_of_the_reply_and_a_sub_agent_shows_its_own() {
    let mut c = thinking(ReasoningView::Auto);
    send(&mut c, "text", json!({"text":"Answer"}));
    send(
        &mut c,
        "assistant_committed",
        json!({"text":"Answer","turn_id":"t"}),
    );
    assert!(matches!(&c.rows[1], Row::Assistant(s) if s == "Answer"));

    let mut child = Conversation::child("Review");
    child.set_reasoning_view(ReasoningView::Auto);
    let mut frame = raw("r", "Child thought", 3000);
    frame["session"] = json!("child");
    frame["event"] = json!("thinking");
    child.thread_page(
        "child",
        &json!({"replay":[{"session":"child","event":"turn_start","turn_id":"t"}, frame]}),
        false,
    );
    assert!(is_open(&child, 0));
    let ctx = context();
    let out = show(&ctx, &mut child, 0.);
    assert!(sees(&out, "Child thought") && sees(&out, "3 s"));
    child.thread_page("child", &json!({"replay":[]}), true);
    assert!(!is_open(&child, 0));
}
