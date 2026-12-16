use crate::{
    conversation::Conversation,
    design::{fonts, Theme},
};
use egui::{vec2, Color32, Context, FullOutput, Pos2, RawInput, Rect, Shape};
use serde_json::json;

fn history() -> Conversation {
    let mut c = Conversation::default();
    c.attach(&json!({"session":{"session_id":"project"}}));
    for i in 0..12 {
        let id = format!("t/{i}");
        for mut event in [
            json!({"event":"turn_start"}),
            json!({"event":"user","text":format!("Question {i}")}),
            json!({"event":"assistant","text":"Checking"}),
            json!({"event":"thinking","summary":true,"response_id":"r","text":"Summary"}),
            json!({"event":"assistant","text":format!("Answer {i}")}),
            json!({"event":"turn_end","reason":"done"}),
        ] {
            event["session"] = json!("project");
            event["turn_id"] = json!(id);
            c.frame(&event);
        }
    }
    c
}

#[test]
fn search_respects_turn_boundaries_and_never_grants_branch_rights() {
    let mut c = history();
    let branches = c.branch_count();
    for (role, expected) in [(None, 4), (Some("user"), 4), (Some("assistant"), 7)] {
        assert!(c.reveal_turn("t/1", role, None));
        assert_eq!(c.reveal.as_ref().unwrap().row, expected);
    }
    for (id, role) in [
        ("", None),
        ("T/1", None),
        ("t/11 ", None),
        ("t/1", Some("summary")),
    ] {
        assert!(!c.reveal_turn(id, role, None));
        assert!(c.reveal.is_none());
    }
    c.frame(&json!({"session":"project","event":"turn_start","turn_id":"live"}));
    c.frame(&json!({"session":"project","event":"user","text":"Live question"}));
    assert!(c.reveal_turn("live", Some("user"), None));
    assert_eq!(c.branch_count(), branches);
    c.frame(&json!({"session":"project","event":"turn_start"}));
    c.frame(&json!({"session":"project","event":"assistant","text":"Unrelated answer"}));
    assert!(!c.reveal_turn("live", Some("assistant"), None));
    assert!(c.reveal_turn("live", None, None));
    c.attach(&json!({"session":{"session_id":"other"}}));
    assert!(c.reveal.is_none());
    assert!(!c.reveal_turn("live", None, None));
}

#[test]
fn search_locates_steering_by_journal_position_and_refuses_a_missing_message() {
    let mut c = Conversation::default();
    let mut snapshot = json!({"session":{"session_id":"project"},"replay":[
        {"session":"project","event":"turn_start","turn_id":"t","journal_n":1},
        {"session":"project","event":"user","turn_id":"t","journal_n":2,"text":"First question"},
        {"session":"project","event":"assistant","turn_id":"t","journal_n":6,"text":"Checking"},
        {"session":"project","event":"user","turn_id":"t","journal_n":11,"text":"Change of plan","steer":true},
        {"session":"project","event":"assistant","turn_id":"t","journal_n":14,"text":"Final reply"},
        {"session":"project","event":"turn_end","turn_id":"t","journal_n":15,"reason":"done"},
        {"session":"project","event":"turn_start","turn_id":"next","journal_n":16},
        {"session":"project","event":"user","turn_id":"next","journal_n":17,"text":"New question"}
    ]});
    c.attach(&snapshot);
    for (n, role, row) in [(2, "user", 0), (11, "user", 2), (14, "assistant", 3)] {
        assert!(c.reveal_turn("t", Some(role), Some(n)));
        assert_eq!(c.reveal.as_ref().unwrap().row, row);
    }
    for (n, role) in [
        (None, "user"),
        (Some(6), "assistant"),
        (Some(14), "user"),
        (Some(11), "assistant"),
        (Some(17), "user"),
        (Some(11), "thinking"),
    ] {
        assert!(!c.reveal_turn("t", Some(role), n));
        assert!(c.reveal.is_none());
    }
    snapshot["replay"].as_array_mut().unwrap().remove(3);
    c.attach(&snapshot);
    assert!(!c.reveal_turn("t", Some("user"), Some(11)));
    assert!(c.reveal.is_none());
    assert!(c.reveal_turn("t", Some("user"), None));
    assert_eq!(c.reveal.as_ref().unwrap().row, 0);
}

fn render(ctx: &Context, c: &mut Conversation, theme: Theme, time: f64) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(520., 320.))),
        time: Some(time),
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| c.show(ui, &theme, true));
    })
}

fn marker(out: &FullOutput, color: Color32) -> Option<Rect> {
    out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Rect(r) if r.fill == color && r.rect.width() == 4. => Some(r.rect),
        _ => None,
    })
}

#[test]
fn search_leaves_latest_and_highlights_the_exact_reply_without_reflow() {
    for motion in [false, true] {
        let ctx = Context::default();
        fonts(&ctx);
        let mut c = history();
        let t = Theme::new(Color32::BLUE, false, motion);
        render(&ctx, &mut c, t, 0.);
        render(&ctx, &mut c, t, 0.1);
        assert!(c.reveal_turn("t/3", Some("assistant"), None));
        render(&ctx, &mut c, t, 0.2);
        render(&ctx, &mut c, t, 0.8);
        let located = render(&ctx, &mut c, t, 0.9);
        let bar = marker(&located, t.muted).expect("a neutral search marker");
        let reply = |out: &FullOutput| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(txt) if txt.galley.job.text == "Answer 3" => {
                        Some(txt.pos + txt.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .expect("matched reply in view")
        };
        let center = reply(&located);
        assert!((center.y - 160.).abs() < 12.);
        assert!(bar.y_range().contains(center.y));
        assert!(bar.right() < center.x);
        let settled = render(&ctx, &mut c, t, 2.4);
        assert!(marker(&settled, t.muted).is_none());
        assert!(c.reveal.is_none());
        assert_eq!(reply(&settled), center);
    }
}
