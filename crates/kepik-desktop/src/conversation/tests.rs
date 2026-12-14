mod interaction;
use super::*;
use serde_json::json;

fn attached() -> Conversation {
    let mut c = Conversation::default();
    c.attach(&json!({"session":{"session_id":"project"},"running":false}));
    c
}

fn send(c: &mut Conversation, kind: &str, mut fields: Value) {
    fields["session"] = json!("project");
    fields["event"] = json!(kind);
    c.frame(&fields);
}

#[test]
fn unverified_turn_keeps_the_answer_and_explains_missing_evidence() {
    let mut c = attached();
    send(&mut c, "turn_start", json!({"turn_id":"t1"}));
    send(&mut c, "assistant_committed", json!({"text":"Draft"}));
    send(&mut c, "turn_end", json!({"reason":"unverified"}));
    assert!(!c.busy());
    assert!(
        matches!(&c.rows[..], [Row::Assistant(answer), Row::Note(note)]
        if answer == "Draft" && note == tr("Kepik could not verify the reported result. Check it before relying on it."))
    );
}

#[test]
fn live_commit_preserves_segments_and_ignores_other_sessions() {
    let mut c = attached();
    send(&mut c, "turn_start", json!({"turn_id":"t1"}));
    assert!(c.busy());
    c.frame(&json!({"session":"other","event":"text","text":"Cross-session"}));
    send(&mut c, "text", json!({"turn_id":"other","text":"Stale"}));
    send(&mut c, "user", json!({"event_id":"u","text":"Read it"}));
    send(&mut c, "user", json!({"event_id":"u","text":"Read it"}));
    send(&mut c, "text", json!({"text":"First. "}));
    send(
        &mut c,
        "tool",
        json!({"tool":"read","call_id":"c","arguments":{"path":"a.rs"}}),
    );
    send(
        &mut c,
        "result",
        json!({"call_id":"c","status":"succeeded","executed":true,"text":"data","receipt_id":"ev:8"}),
    );
    // A provider can omit intermediate request telemetry.
    send(&mut c, "text", json!({"event_id":"s1","text":"a"}));
    send(&mut c, "text", json!({"event_id":"s1","text":"a"}));
    send(&mut c, "text", json!({"event_id":"s2","text":"a"}));
    assert!(matches!(&c.rows[3],Row::Assistant(s) if s=="aa"));
    send(
        &mut c,
        "assistant_committed",
        json!({"text":"First. Second."}),
    );
    send(&mut c, "turn_end", json!({"reason":"done"}));
    send(&mut c, "text", json!({"text":"late"}));
    assert!(!c.busy());
    assert_eq!(c.rows.len(), 4);
    assert!(matches!(&c.rows[1],Row::Assistant(s) if s=="First. "));
    assert!(
        matches!(&c.rows[2],Row::Activity(a) if a.status==Status::Succeeded && a.target=="a.rs" && a.receipt.as_deref()==Some("ev:8"))
    );
    assert!(matches!(&c.rows[3],Row::Assistant(s) if s=="Second."));
}

#[test]
fn attach_merges_live_tail_and_replay_without_doubling_text_or_tools() {
    let mut c = Conversation::default();
    let result = json!({
        "session":{"session_id":"project"},"running":true,
        "replay":[
            {"session":"project","event":"turn_start","turn_id":"t","journal_n":1},
            {"session":"project","event":"assistant","text":"Before","journal_n":4},
            {"session":"project","event":"action","call_id":"c","tool":"edit","journal_n":5},
            {"session":"project","event":"tool_result","call_id":"c","status":"uncertain","journal_n":6},
            {"session":"project","event":"provider_request","journal_n":8}
        ],
        "live_tail":[
            {"session":"project","event":"text","text":"Before","journal_n":2},
            {"session":"project","event":"tool","call_id":"c","tool":"edit","journal_n":3},
            {"session":"project","event":"result","call_id":"c","status":"succeeded","executed":true,"journal_n":7},
            {"session":"project","event":"text","text":"After","event_id":"live-9","journal_n":9}
        ]
    });
    c.attach(&result);
    c.attach(&result);
    c.frame(&result["live_tail"][3]);
    assert!(c.busy());
    assert_eq!(c.rows.len(), 3);
    assert!(matches!(&c.rows[0],Row::Assistant(s) if s=="Before"));
    assert!(matches!(&c.rows[1],Row::Activity(a) if a.status==Status::Unverified));
    assert!(matches!(&c.rows[2],Row::Assistant(s) if s=="After"));
}

#[test]
fn missing_receipts_and_refusals_never_turn_into_success() {
    let mut c = attached();
    send(&mut c, "turn_start", json!({}));
    send(&mut c, "tool", json!({"call_id":"unknown","tool":"edit"}));
    send(
        &mut c,
        "result",
        json!({"call_id":"denied","status":"refused","executed":false}),
    );
    send(
        &mut c,
        "result",
        json!({"call_id":"denied","status":"succeeded","executed":true}),
    );
    send(
        &mut c,
        "result",
        json!({"call_id":"none","status":"succeeded","executed":false}),
    );
    send(&mut c, "turn_end", json!({"reason":"done"}));
    assert!(matches!(&c.rows[0],Row::Activity(a) if a.status==Status::Unverified));
    assert!(matches!(&c.rows[1],Row::Activity(a) if a.status==Status::Refused));
    assert!(matches!(&c.rows[2],Row::Activity(a) if a.status==Status::Skipped));
}

#[test]
fn busy_and_recovery_follow_daemon_facts() {
    let mut c = attached();
    assert!(c.is_empty());
    send(&mut c, "turn_start", json!({}));
    send(&mut c, "error", json!({"terminal":false,"message":"Retry"}));
    assert!(c.busy());
    send(&mut c, "error", json!({"terminal":true,"message":"Failed"}));
    assert!(!c.busy());
    send(&mut c, "resync_required", json!({}));
    assert!(c.blocked());
    c.attach(&json!({"session":{"session_id":"project"},"recovery_required":true,"running":false}));
    assert!(!c.busy() && c.blocked() && !c.is_empty());
    c.attach(&json!({"session":{"session_id":"project"},"pending_gates":[{"gate_id":"g"}]}));
    assert!(c.blocked());
    send(&mut c, "approve_response", json!({"gate_id":"g"}));
    assert!(!c.blocked());
    send(&mut c, "turn_start", json!({}));
    send(&mut c, "tool", json!({"call_id":"c","tool":"edit"}));
    c.offline();
    assert!(c.blocked() && !c.busy());
    assert!(matches!(c.rows.last(),Some(Row::Activity(item)) if item.status==Status::Unverified));
}

#[test]
fn long_paths_code_and_responses_stay_inside_the_reading_pane() {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let mut c = attached();
    let long = "test".repeat(150);
    send(&mut c, "user", json!({"text":long}));
    send(
        &mut c,
        "tool",
        json!({"tool":"read","call_id":"c","arguments":{"path":long}}),
    );
    send(
        &mut c,
        "assistant",
        json!({"text":format!("## Heading\n- **intro**\n\n> {long}\n\n| Header | B | C | D |\n| :--- | --- | :-: | ---: |\n| {long} | 👋 | {long} | 42 |\n\n```rust\n{long}\n```")}),
    );
    for width in [280., 640., 1120.] {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 540.),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let max = ui.max_rect();
                c.show(
                    ui,
                    &crate::design::Theme::new(egui::Color32::BLUE, false, false),
                    true,
                );
                assert!(
                    ui.min_rect().right() <= max.right() + 1.,
                    "{width}: {:?}",
                    ui.min_rect()
                );
            });
        });
    }
}

#[test]
fn summaries_require_an_explicit_provider_marker_and_a_request() {
    let mut c = attached();
    send(&mut c, "turn_start", json!({"turn_id":"t1"}));
    for payload in [
        json!({"response_id":"r","text":"unmarked"}),
        json!({"response_id":"r","summary":false,"text":"not a summary"}),
        json!({"text":"no request","summary":true}),
        json!({"response_id":" ","text":"blank request","summary":true}),
        json!({"response_id":"r","text":"  ","summary":true}),
        json!({"response_id":"r","text":"wrong flag","summary":"true"}),
        json!({"payload":{"response_id":"r","text":"other turn","summary":true,"turn_id":"t2"}}),
    ] {
        send(&mut c, "thinking", payload);
    }
    send(
        &mut c,
        "assistant",
        json!({"thinking":"private","thinking_signature":"opaque","text":""}),
    );
    assert!(c.rows.is_empty());
    for (id, text) in [
        ("r1", "First"),
        ("r2", "Separate"),
        ("r1", "\n\n"),
        ("r1", "Second."),
    ] {
        send(
            &mut c,
            "thinking",
            json!({"response_id":id,"text":text,"summary":true}),
        );
    }
    assert_eq!(c.rows.len(), 2);
    assert!(matches!(&c.rows[0],Row::Summary{text,open:false} if text=="First\n\nSecond."));
    assert!(matches!(&c.rows[1],Row::Summary{text,..} if text=="Separate"));
    send(&mut c, "turn_end", json!({"reason":"done"}));
    send(
        &mut c,
        "thinking",
        json!({"response_id":"r2","text":"late","summary":true}),
    );
    assert!(matches!(&c.rows[1],Row::Summary{text,..} if text=="Separate"));
    send(&mut c, "turn_start", json!({"turn_id":"t2"}));
    send(
        &mut c,
        "thinking",
        json!({"response_id":"r2","text":"new","summary":true}),
    );
    assert!(matches!(&c.rows[2],Row::Summary{text,..} if text=="new"));
}

#[test]
fn replay_merges_summary_spool_and_live_tail_once_without_fragmenting_the_answer() {
    let mut c = attached();
    c.attach(&json!({
        "session":{"session_id":"project"},"running":true,
        "replay":[
            {"session":"project","event":"turn_start","turn_id":"t","journal_n":1},
            {"session":"project","event":"thinking","event_id":"journal-3","journal_n":3,"payload":{"summary":true,"response_id":"r","text":"Summary"}},
            {"session":"project","event":"stream_thinking","event_id":"journal-5","journal_n":5,"payload":{"summary":true,"response_id":"r","text":" continued."}},
            {"session":"project","event":"assistant","journal_n":6,"text":"Hello, world."}
        ],
        "live_tail":[
            {"session":"project","event":"text","journal_n":2,"text":"Hello, "},
            {"session":"project","event":"thinking","event_id":"live-3","journal_n":3,"summary":true,"response_id":"r","text":"Summary"},
            {"session":"project","event":"text","journal_n":4,"text":"world."}
        ]
    }));
    send(
        &mut c,
        "thinking",
        json!({"event_id":"live-3","summary":true,"response_id":"r","text":"Summary"}),
    );
    assert_eq!(c.rows.len(), 2);
    assert!(matches!(&c.rows[0],Row::Assistant(s) if s=="Hello, world."));
    assert!(matches!(&c.rows[1],Row::Summary{text,..} if text=="Summary continued."));
}

#[test]
fn instant_commit_and_empty_metadata_never_erase_streamed_text() {
    let mut c = attached();
    send(&mut c, "turn_start", json!({}));
    for part in ["A", "🦔", "e", "\u{301}"] {
        send(&mut c, "text", json!({"text":part}));
    }
    send(&mut c, "assistant", json!({"text":"","usage":{}}));
    send(&mut c, "assistant_committed", json!({"text":""}));
    assert!(matches!(&c.rows[0],Row::Assistant(s) if s=="A🦔e\u{301}"));
    // The paint code has never run. A complete commit is immediately final.
    send(
        &mut c,
        "assistant_committed",
        json!({"text":"A🦔e\u{301}. Done!"}),
    );
    assert!(matches!(&c.rows[0],Row::Assistant(s) if s=="A🦔e\u{301}. Done!"));
    assert!(c.streaming.is_none());
    send(&mut c, "turn_end", json!({"reason":"done"}));
    assert_eq!(c.rows.len(), 1);
}

#[test]
fn tool_preference_applies_to_history_and_new_rows_without_overriding_manual_changes() {
    let mut c = attached();
    send(&mut c, "tool", json!({"call_id":"c","tool":"read"}));
    c.configure(true, true, true);
    assert!(matches!(&c.rows[0],Row::Activity(a) if a.open));
    if let Row::Activity(a) = &mut c.rows[0] {
        a.open = false;
    }
    c.configure(false, false, true);
    send(&mut c, "tool", json!({"call_id":"d","tool":"write"}));
    assert!(matches!(&c.rows[0],Row::Activity(a) if !a.open));
    assert!(matches!(&c.rows[1],Row::Activity(a) if a.open));
    c.configure(false, false, false);
    assert!(matches!(&c.rows[1],Row::Activity(a) if !a.open));
}
