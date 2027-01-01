//! What the window shows when the local daemon goes away or its socket drops.
use crate::*;

const GONE: &str = "The local engine stopped. Reconnect to continue.";

fn window() -> (Context, Desktop, bridge::fixture::Peer) {
    let (bridge, peer) = bridge::fixture::pair();
    let ctx = Context::default();
    design::fonts(&ctx);
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.prefs.reduce_motion = true;
    app.theme.motion = false;
    app.online = true;
    app.session = "project".into();
    app.model = "fixture".into();
    app.conversation.attach(&snapshot());
    (ctx, app, peer)
}

fn snapshot() -> Value {
    json!({"session":{"session_id":"project","folderless":true,"cwd":"","model":"fixture"},
        "attached":true,"running":false,"live_tail":[],"recovery_required":false,
        "replay":[
        {"session":"project","event":"turn_start","turn_id":"t"},
        {"session":"project","event":"user","turn_id":"t","text":"Question"},
        {"session":"project","event":"assistant","turn_id":"t","text":"Answer"},
        {"session":"project","event":"turn_end","turn_id":"t","reason":"done"}
    ]})
}

fn texts(ctx: &Context, app: &mut Desktop) -> Vec<String> {
    let mut last = Vec::new();
    for n in 0..4 {
        app.receive(ctx);
        let input = egui::RawInput {
            time: Some(f64::from(n)),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1230., 810.),
            )),
            ..Default::default()
        };
        last = ctx
            .run(input, |ctx| app.paint(ctx))
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
    }
    last
}

#[test]
fn a_replayed_request_replaces_the_retry_notice_before_its_first_word() {
    let (ctx, mut app, mut peer) = window();
    let mut snap = snapshot();
    snap["running"] = json!(true);
    snap["replay"] = json!([
        {"session":"project","event":"turn_start","turn_id":"t","journal_n":1,"replayed":true},
        {"session":"project","event":"provider_retry","turn_id":"t","journal_n":2,
            "attempt":1,"delay_ms":3000,"class":"transport","replayed":true}
    ]);
    app.conversation.attach(&snap);
    let retry = tr("No connection, trying again in {} s").replace("{}", "3");
    assert!(texts(&ctx, &mut app).contains(&retry));
    snap["replay"].as_array_mut().unwrap().push(
        json!({"session":"project","event":"provider_request","turn_id":"t",
        "request_id":"r","journal_n":3,"replayed":true}),
    );
    app.conversation.attach(&snap);
    let showing = texts(&ctx, &mut app);
    assert!(!showing.contains(&retry) && showing.iter().any(|s| s == tr("Working")));
    *app.conversation.waiting_since.as_mut().unwrap() -= std::time::Duration::from_secs(6);
    assert!(texts(&ctx, &mut app)
        .iter()
        .any(|s| s.starts_with(tr("Waiting for model"))));
    assert_eq!(app.conversation.latest_turn(), Some("t"));
    while let Some((_, method, _)) = peer.next() {
        assert!(!matches!(method.as_str(), "chat" | "new" | "queue"));
    }
    snap["active_objective"] = json!({"turn_id":"other"});
    app.conversation.attach(&snap);
    assert!(app.conversation.waiting_since.is_none());
    snap["replay"].as_array_mut().unwrap().pop();
    app.conversation.attach(&snap);
    assert!(app.conversation.tool_progress().is_none());
}

#[test]
fn an_offline_window_gives_one_instruction_beside_its_button() {
    let (ctx, mut app, peer) = window();
    peer.push(bridge::Notice::Offline(GONE.into()));
    let shown = texts(&ctx, &mut app);
    let count = |text: &str| shown.iter().filter(|t| *t == text).count();
    assert!(app.offline && app.conversation.needs_reload());
    assert_eq!(count(tr(GONE)), 1, "{shown:?}");
    assert_eq!(count(tr("Reconnect")), 1);
    assert_eq!(count(tr("Reload this conversation before continuing.")), 0);
    assert_eq!(count("Answer"), 1);
}

#[test]
fn the_offline_instruction_is_not_cut_in_a_narrow_window() {
    let (ctx, mut app, peer) = window();
    peer.push(bridge::Notice::Offline(GONE.into()));
    app.receive(&ctx);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(460., 760.),
        )),
        ..Default::default()
    };
    let out = ctx.run(input, |ctx| app.paint(ctx));
    let cut = out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.job.text == tr(GONE) => Some(t.galley.elided),
        _ => None,
    });
    assert_eq!(cut, Some(false));
}

#[test]
fn a_new_socket_reloads_the_view_without_navigation_or_a_second_send() {
    let (ctx, mut app, mut peer) = window();
    app.panel = Some(Panel::Settings);
    app.draft = "Unsent".into();
    app.submitting = Some(900);
    peer.push(bridge::Notice::Frame(
        json!({"event":bridge::RECONNECTED,"lost_sends":[900]}),
    ));
    app.receive(&ctx);
    assert!(app.online && !app.offline && app.submitting.is_none());
    assert_eq!(app.panel, Some(Panel::Settings));
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(
        (method.as_str(), &params["session_id"]),
        ("attach", &json!("project"))
    );
    assert!(peer.next().is_none());
    peer.reply(id, "attach", Ok(snapshot()));
    app.receive(&ctx);
    assert!(!app.conversation.needs_reload());
    assert_eq!(app.draft, "Unsent");
    assert_eq!(
        app.error,
        tr("Delivery is unconfirmed. Check the conversation before sending again.")
    );
    while let Some((_, method, _)) = peer.next() {
        assert!(!matches!(method.as_str(), "chat" | "queue"), "{method}");
    }
}

#[test]
fn a_refused_opening_after_a_new_socket_reloads_the_conversation_on_screen() {
    for refused in [true, false] {
        let (ctx, mut app, mut peer) = window();
        app.attach("other");
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "attach");
        peer.push(bridge::Notice::Frame(
            json!({"event":bridge::RECONNECTED,"lost_sends":[]}),
        ));
        app.receive(&ctx);
        assert!(peer.next().is_none());
        if !refused {
            let mut other = snapshot();
            other["session"]["session_id"] = json!("other");
            peer.reply(id, "attach", Ok(other));
            app.receive(&ctx);
            assert_eq!(app.session, "other");
            while let Some((_, method, _)) = peer.next() {
                assert_ne!(method, "attach");
            }
            continue;
        }
        peer.reply(id, "attach", Err("This conversation is gone.".into()));
        app.receive(&ctx);
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(
            (method.as_str(), &params["session_id"]),
            ("attach", &json!("project"))
        );
        peer.reply(id, "attach", Ok(snapshot()));
        app.receive(&ctx);
        assert!(!app.conversation.needs_reload());
        assert_eq!(app.error, "This conversation is gone.");
        while let Some((_, method, _)) = peer.next() {
            assert_ne!(method, "attach");
        }
    }
}

#[test]
fn a_send_queued_on_the_new_socket_spends_its_draft_only_after_manual_retry() {
    let (ctx, mut app, mut peer) = window();
    app.draft = "Continue".into();
    app.submit();
    let (id, method, _) = peer.next().unwrap();
    assert_eq!(method, "chat");
    peer.push(bridge::Notice::Frame(
        json!({"event":bridge::RECONNECTED,"lost_sends":[900]}),
    ));
    app.receive(&ctx);
    assert_eq!(app.submitting, Some(id));
    assert_eq!(app.draft, "Continue");
    let (reload, method, _) = peer.next().unwrap();
    assert_eq!(method, "attach");
    peer.push(bridge::Notice::Unsent {
        id,
        method: "chat".into(),
        turn: None,
    });
    peer.reply(reload, "attach", Ok(snapshot()));
    app.receive(&ctx);
    assert_eq!(app.error, tr(bridge::UNSENT));
    assert_eq!(app.draft, "Continue");
    assert!(app.submitting.is_none());
    while let Some((_, method, _)) = peer.next() {
        assert_eq!(method, "library");
    }
    app.submit();
    let (id, method, _) = peer.next().unwrap();
    assert_eq!(method, "chat");
    assert_eq!(app.draft, "Continue");
    peer.reply(
        id,
        "chat",
        Ok(json!({"accepted":true,"session_id":"project",
        "delivery":"accepted","accepted_event_id":"e_journal_project_6","accepted_event_n":6})),
    );
    app.receive(&ctx);
    assert!(app.submitting.is_none() && app.draft.is_empty());
    assert!(app.error.is_empty(), "{}", app.error);
    while let Some((_, method, _)) = peer.next() {
        assert!(!matches!(method.as_str(), "chat" | "queue"));
    }
}

#[test]
fn an_unsent_operator_note_retries_only_as_a_note() {
    let (ctx, mut app, mut peer) = window();
    app.arm_override_note("t".into());
    app.draft = "Please check the file".into();
    app.submit();
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "override_refusal");
    peer.push(bridge::Notice::Frame(
        json!({"event":bridge::RECONNECTED,"lost_sends":[]}),
    ));
    app.receive(&ctx);
    let (reload, attach, _) = peer.next().unwrap();
    assert_eq!(attach, "attach");
    peer.push(bridge::Notice::Unsent {
        id,
        method,
        turn: Some("t".into()),
    });
    peer.reply(reload, "attach", Ok(snapshot()));
    app.receive(&ctx);
    assert_eq!(app.draft, "Please check the file");
    assert_eq!(app.error, tr(bridge::UNSENT));
    assert!(app.submitting.is_none() && app.override_note_inflight.is_none());
    while let Some((_, method, _)) = peer.next() {
        assert_eq!(method, "library");
    }
    app.submit();
    let (_, method, retry) = peer.next().unwrap();
    assert_eq!(method, "override_refusal");
    assert_eq!(params, retry);
}
