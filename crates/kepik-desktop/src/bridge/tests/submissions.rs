use super::*;

fn snapshot(session: &str, turn: &str) -> Value {
    json!({"session":{"session_id":session,"cwd":"project","folderless":false,"model":"Gemini"},"attached":true,"running":false,
        "recovery_required":false,"live_tail":[],"replay":[
        {"session":session,"event":"turn_start","turn_id":turn,"journal_n":1},
        {"session":session,"event":"user","text":"Inspect src","journal_n":2},
        {"session":session,"event":"assistant","text":"Status","journal_n":3},
        {"session":session,"event":"turn_end","reason":"done","journal_n":4}
    ]})
}

// Keep the real composer and bridge request queue. No daemon, user
// preferences or provider are needed to exercise acknowledgement races.
pub(super) fn attached() -> (crate::Desktop, mpsc::Receiver<Request>) {
    let (requests, queue) = mpsc::channel(MAX_PENDING);
    let bridge = Bridge {
        next: Cell::new(1),
        requests,
        inbox: None,
        offline: Cell::new(false),
        stop: None,
        worker: None,
    };
    let mut app = crate::Desktop::with_bridge(
        &egui::Context::default(),
        PathBuf::from("project"),
        bridge,
        Default::default(),
    );
    app.online = true;
    app.session = "old".into();
    app.conversation.attach(&snapshot("old", "t1"));
    app.draft = "note via composer".into();
    (app, queue)
}

#[test]
fn operator_note_waits_for_its_own_accepted_ack() {
    let (mut app, mut queue) = attached();
    app.arm_override_note("t1".into());
    app.submit();
    let request = queue
        .try_recv()
        .expect("note dispatched through the bridge");
    assert_eq!(request.method, "override_refusal");
    assert_eq!(
        request.params,
        json!({"session_id":"old","turn_id":"t1","note":"note via composer"})
    );
    assert!(app.pending_override.is_none());
    assert_eq!(app.draft, "note via composer");
    app.response(99, "override_refusal", Ok(json!({"accepted":true})));
    app.response(100, "sessions", Err("history unavailable".into()));
    assert_eq!(app.submitting, Some(request.id));
    assert_eq!(
        app.override_note_inflight.as_deref(),
        Some("note via composer")
    );
    // A fast reply can finish before the correlated durable acknowledgement.
    for (n, kind) in [(5, "turn_start"), (6, "user"), (7, "turn_end")] {
        app.conversation
            .frame(&json!({"event":kind,"session":"old","turn_id":"t2",
            "event_id":format!("e_journal_old_{n}"),"journal_n":n,
            "text":"note via composer","reason":"done"}));
    }
    app.response(
        request.id,
        &request.method,
        Ok(
            json!({"session_id":"old","accepted":true,"delivery":"accepted",
            "accepted_event_n":6,"accepted_event_id":"e_journal_old_6"}),
        ),
    );
    assert!(app.draft.is_empty());
    assert!(app.override_note_inflight.is_none());
    assert!(!app.locked() && !app.override_indeterminate_block);
    assert!(queue.try_recv().is_err());
}

#[test]
fn ambiguous_submission_preserves_the_draft_until_a_matching_reattach() {
    for ack in [
        json!({}),
        json!({"accepted":false}),
        json!({"delivery":"accepted"}),
        json!({"accepted":true,"delivery":"indeterminate"}),
        json!({"accepted":true,"session_id":"other"}),
    ] {
        for note in [false, true] {
            let (mut app, mut queue) = attached();
            if note {
                app.arm_override_note("t1".into());
            }
            app.submit();
            let request = queue.try_recv().unwrap();
            app.response(request.id, &request.method, Ok(ack.clone()));
            assert!(
                app.override_indeterminate_block && !app.error.is_empty(),
                "{ack}"
            );
            assert_eq!(app.draft, "note via composer");
            assert!(app.override_note_inflight.is_none());
            app.arm_override_note("t1".into());
            app.submit();
            assert!(app.pending_override.is_none() && queue.try_recv().is_err());
            app.attach("old");
            let first = queue.try_recv().unwrap();
            app.response(first.id, "attach", Ok(snapshot("other", "t1")));
            assert_eq!(app.session, "old");
            assert!(app.override_indeterminate_block);
            app.attach("old");
            let reload = queue.try_recv().unwrap();
            app.response(reload.id, "attach", Ok(snapshot("old", "t2")));
            assert!(!app.override_indeterminate_block);
            assert_eq!(app.draft, "note via composer");
            assert_eq!(queue.try_recv().unwrap().method, "library");
            assert!(queue.try_recv().is_err(), "reattach must not auto-submit");
        }
    }
}

#[test]
fn incomplete_reload_cannot_discard_history_or_unlock_a_draft() {
    let (mut app, mut queue) = attached();
    app.submit();
    let chat = queue.try_recv().unwrap();
    app.response(chat.id, "chat", Ok(json!({"delivery":"indeterminate"})));
    for (field, invalid) in [
        ("attached", json!(false)),
        ("running", Value::Null),
        ("recovery_required", Value::Null),
        ("replay", json!({})),
        ("live_tail", Value::Null),
    ] {
        app.attach("old");
        let reload = queue.try_recv().unwrap();
        let mut incomplete = snapshot("old", "t2");
        incomplete[field] = invalid;
        app.response(reload.id, "attach", Ok(incomplete));
        assert_eq!(app.conversation.latest_closed_turn(), Some("t1"), "{field}");
        assert!(app.override_indeterminate_block && !app.error.is_empty());
        assert_eq!(app.draft, "note via composer");
        app.submit();
        assert!(queue.try_recv().is_err());
    }

    let mut recovery = snapshot("old", "t2");
    recovery["running"] = json!(true);
    recovery["recovery_required"] = json!(true);
    recovery["recovery"] = json!({"last_event_n":4,"in_flight_effects":[]});
    app.attach("old");
    let reload = queue.try_recv().unwrap();
    app.response(reload.id, "attach", Ok(recovery.clone()));
    assert!(!app.conversation.busy() && app.conversation.blocked());
    assert!(app.override_indeterminate_block && !app.error.is_empty());
    assert!(app.review.is_none());
    let update = queue.try_recv().unwrap();
    assert_eq!(update.method, "library");
    app.response(
        update.id,
        &update.method,
        Ok(json!({"sessions":[], "total":0, "next_offset":null})),
    );
    recovery["running"] = json!(false);
    app.attach("old");
    let settled = queue.try_recv().unwrap();
    app.response(settled.id, "attach", Ok(recovery));
    assert!(!app.override_indeterminate_block && app.error.is_empty());
    assert!(app.conversation.blocked() && app.review.is_some());
    assert_eq!(app.draft, "note via composer");
    assert_eq!(queue.try_recv().unwrap().method, "library");
    assert!(queue.try_recv().is_err());
}

#[test]
fn failed_or_stale_operator_note_never_falls_through_to_plain_chat() {
    let (mut app, mut queue) = attached();
    app.arm_override_note("t1".into());
    app.attach("other");
    let failed = queue.try_recv().unwrap();
    app.response(failed.id, "attach", Err("not available".into()));
    assert!(app.pending_override.is_some());
    app.attach("old");
    let reload = queue.try_recv().unwrap();
    app.response(reload.id, "attach", Ok(snapshot("old", "t2")));
    assert_eq!(queue.try_recv().unwrap().method, "library");
    app.submit();
    assert!(app.pending_override.is_none() && !app.error.is_empty());
    assert!(queue.try_recv().is_err());
    assert_eq!(app.draft, "note via composer");

    app.arm_override_note("t2".into());
    app.carry_draft = true;
    app.attach("other");
    let change = queue.try_recv().unwrap();
    app.response(change.id, "attach", Ok(snapshot("other", "t3")));
    assert_eq!(app.session, "other");
    assert!(app.pending_override.is_none() && app.draft.is_empty());
    assert_eq!(app.drafts["old"], "note via composer");
}

#[test]
fn failed_dispatch_or_refused_note_keeps_the_draft() {
    let (mut app, mut queue) = attached();
    app.arm_override_note("t1".into());
    app.submit();
    let request = queue.try_recv().unwrap();
    app.response(request.id, &request.method, Err("refused".into()));
    assert!(app.submitting.is_none() && app.override_note_inflight.is_none());
    assert_eq!(app.draft, "note via composer");
    assert_eq!(app.error, "refused");
    drop(queue);
    app.arm_override_note("t1".into());
    app.submit();
    assert!(app.submitting.is_none() && app.override_note_inflight.is_none());
    assert!(app.pending_override.is_some());
    assert_eq!(app.draft, "note via composer");
}

#[test]
fn only_the_current_live_suspension_requests_a_recovery_snapshot() {
    let (mut app, mut queue) = attached();
    let (notices, inbox) = sync_channel(4);
    app.bridge.inbox = Some(inbox);
    let ctx = egui::Context::default();
    for (session, turn, event) in [
        ("old", "t2", "turn_start"),
        ("other", "t2", "turn_suspend"),
        ("old", "t1", "turn_suspend"),
    ] {
        notices
            .send(Notice::Frame(
                json!({"session":session,"turn_id":turn,"event":event}),
            ))
            .unwrap();
    }
    app.receive(&ctx);
    assert!(app.conversation.busy());
    assert!(queue.try_recv().is_err());
    notices
        .send(Notice::Frame(
            json!({"session":"old","turn_id":"t2","event":"turn_suspend"}),
        ))
        .unwrap();
    app.receive(&ctx);
    let reload = queue.try_recv().unwrap();
    assert_eq!(reload.method, "attach");
    assert_eq!(reload.params["session_id"], "old");
    assert_eq!(app.draft, "note via composer");
    assert!(app.conversation.blocked());
}

fn click_workspace_action(
    app: &mut crate::Desktop,
    width: f32,
    action: &str,
    banner: Option<&str>,
) {
    use egui::{vec2, Context, Event, Pos2, RawInput, Rect, Shape};
    let ctx = Context::default();
    crate::design::fonts(&ctx);
    let frame = |app: &mut crate::Desktop, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 530.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.workspace(ui));
            },
        )
    };
    frame(app, vec![]);
    let output = frame(app, vec![]);
    let bounds = |text: &str| {
        let mut rects = output.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == text => {
                let rect = Rect::from_min_size(t.pos, t.galley.size());
                assert!(s.clip_rect.expand(1.).contains_rect(rect), "{text} clipped");
                Some(rect)
            }
            _ => None,
        });
        let rect = rects
            .next()
            .unwrap_or_else(|| panic!("missing {text:?} at {width}"));
        assert!(rects.next().is_none(), "duplicated {text:?}");
        rect
    };
    let button = bounds(action);
    if let Some(label) = banner {
        let banner = bounds(label);
        assert!(banner.right() < button.left());
        assert!(banner.bottom() < bounds(&app.draft).top());
    }
    let point = button.center();
    for pressed in [true, false] {
        frame(
            app,
            vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
}

#[test]
fn operator_note_banner_and_cancel_fit_narrow_and_wide_composers() {
    for (width, label, cancel) in [
        (360., crate::tr("Operator note"), crate::tr("Cancel")),
        (
            810.,
            crate::tr("Your next message is an operator note."),
            crate::tr("Cancel override"),
        ),
    ] {
        let (mut app, mut queue) = attached();
        app.arm_override_note("t1".into());
        app.error = "A separate notice".into();
        click_workspace_action(&mut app, width, cancel, Some(label));
        assert!(app.pending_override.is_none());
        assert_eq!(app.draft, "note via composer");
        assert!(queue.try_recv().is_err());
    }
}

#[test]
fn clicking_reload_after_uncertain_delivery_only_refreshes_the_session() {
    for width in [360., 810.] {
        let (mut app, mut queue) = attached();
        app.arm_override_note("t1".into());
        app.submit();
        let request = queue.try_recv().unwrap();
        app.response(
            request.id,
            &request.method,
            Ok(json!({"delivery":"indeterminate"})),
        );
        assert_eq!(
            app.error,
            crate::tr("Delivery is uncertain. Reload this conversation before sending again.")
        );
        click_workspace_action(&mut app, width, crate::tr("Reload"), None);
        let reload = queue.try_recv().expect("Reload must request a snapshot");
        assert_eq!(reload.method, "attach");
        assert_eq!(reload.params["session_id"], "old");
        assert!(app.override_indeterminate_block);
        app.response(reload.id, "attach", Ok(snapshot("old", "t2")));
        assert_eq!(app.conversation.latest_closed_turn(), Some("t2"));
        assert!(!app.override_indeterminate_block && app.error.is_empty());
        assert_eq!(app.draft, "note via composer");
        assert_eq!(queue.try_recv().unwrap().method, "library");
        assert!(queue.try_recv().is_err(), "Reload must not send the draft");
    }
}

#[test]
fn follow_up_keeps_running_and_only_releases_its_own_draft() {
    for width in [460., 930.] {
        let (mut app, mut queue) = attached();
        app.conversation
            .frame(&json!({"event":"turn_start","session":"old","turn_id":"t2"}));
        click_workspace_action(&mut app, width, crate::design::icons::ARROW_UP, None);
        let req = queue.try_recv().unwrap();
        assert_eq!(req.method, "queue");
        assert_eq!(req.params["mode"], "seam");
        assert_eq!(req.params["reconciliation"], "merge_queued_followup");
        assert_eq!(req.params["text"], app.draft);
        assert!(req.params["cqid"].as_str().is_some_and(|id| !id.is_empty()));
        app.submit();
        assert!(queue.try_recv().is_err());
        app.response(req.id + 1, "queue", Ok(json!({})));
        assert_eq!(app.draft, "note via composer");
        let item = json!({"qid":"q","state":"queued","text":app.draft,"cqid":req.params["cqid"]});
        let ack = json!({"accepted":true,"session_id":"old","delivery":"queued","qid":"q","cqid":req.params["cqid"],"queue":[item]});
        app.response(req.id, "queue", Ok(ack));
        assert!(app.draft.is_empty() && app.conversation.busy());
        click_workspace_action(&mut app, width, crate::design::icons::X, None);
        let cancel = queue.try_recv().unwrap();
        assert_eq!(cancel.method, "queue_cancel");
        assert_eq!(cancel.params["qid"], "q");
        app.response(
            cancel.id,
            "queue_cancel",
            Ok(json!({"accepted":true,"qid":"q","queue":[]})),
        );
        app.draft = "another".into();
        app.submit();
        let another = queue.try_recv().unwrap();
        app.response(another.id, "queue", Err("queue full".into()));
        assert_eq!(app.draft, "another");
        assert!(app.conversation.busy());
        app.stop();
        assert_eq!(queue.try_recv().unwrap().method, "interrupt");
        app.submit();
        assert!(queue.try_recv().is_err());
    }
}

#[test]
fn follow_up_wrong_session_cannot_consume_draft() {
    let (mut app, mut queue) = attached();
    app.conversation
        .frame(&json!({"event":"turn_start","session":"old","turn_id":"t2"}));
    app.submit();
    let req = queue.try_recv().unwrap();
    app.response(req.id,"queue",Ok(json!({"accepted":true,"session_id":"wrong","delivery":"queued","qid":"q","cqid":req.params["cqid"]})));
    assert_eq!(app.draft, "note via composer");
    assert!(app.override_indeterminate_block);
}
