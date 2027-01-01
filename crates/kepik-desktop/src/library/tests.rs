use super::*;
use bridge::fixture::{pair, Peer};

mod window;

#[test]
fn a_hit_in_the_open_thread_reloads_a_newer_turn_and_keeps_the_local_draft() {
    let (ctx, mut app, mut peer) = desktop();
    let mut snap = json!({"session":{"session_id":"same","folderless":true,"cwd":"","model":"fixture"},"attached":true,"recovery_required":false,"live_tail":[],"running":false,"replay":[]});
    app.accept_snapshot(&snap, None, false);
    app.draft = "unsent here".into();
    app.select_result(
        &ctx,
        &Row {
            id: "same".into(),
            turn_id: Some("newer".into()),
            match_role: Some("assistant".into()),
            ..Default::default()
        },
    );
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], "same");
    snap["replay"] = json!([
        {"session":"same","event":"turn_start","turn_id":"newer"},
        {"session":"same","event":"user","text":"query","turn_id":"newer"},
        {"session":"same","event":"assistant","text":"answered elsewhere","turn_id":"newer"},
        {"session":"same","event":"turn_end","reason":"done","turn_id":"newer"}
    ]);
    peer.reply(id, "attach", Ok(snap));
    app.receive(&ctx);
    assert_eq!(app.draft, "unsent here");
    assert_eq!(app.conversation.latest_turn(), Some("newer"));
    assert!(app.library.reveal.is_none() && app.error.is_empty());
    while let Some((_, method, _)) = peer.next() {
        assert_eq!(method, "library");
    }
}

fn desktop() -> (Context, Desktop, Peer) {
    let (bridge, peer) = pair();
    let ctx = Context::default();
    fonts(&ctx);
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    (ctx, app, peer)
}

fn page(offset: usize, total: usize) -> Value {
    let end = (offset + PAGE).min(total);
    let entries = (offset..end)
        .map(|i| {
            json!({
                "session_id":format!("s{i:04}"),
                "title":format!("Revision {i}"),
                "cwd":(i%2==1).then_some("/fixtures/Atlas"),
                "updated_at_ms":1_762_350_000_000_i64-(i as i64)*1_000,
                "branched":i%13==1,
            })
        })
        .collect::<Vec<_>>();
    json!({"sessions":entries,"next_offset":(end<total).then_some(end),"total":total,"snapshot":"fixture"})
}

#[test]
fn one_thousand_conversations_keep_old_pins_search_hits_and_unsent_drafts_reachable() {
    let (ctx, mut app, mut peer) = desktop();
    let prefs = tempfile::tempdir().unwrap();
    app.library
        .load_marks(Some(prefs.path().join("desktop.json")));
    app.library.marks.apply("s0999", Change::Pin(true)).unwrap();
    app.library
        .marks
        .apply("s0998", Change::Archive(true))
        .unwrap();
    app.library
        .marks
        .apply("s0500", Change::Rename("Café de quartier".into()))
        .unwrap();
    app.open_library();
    for start in (0..1000).step_by(PAGE) {
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(method, "library");
        assert_eq!(params["offset"], start);
        if start > 0 {
            assert_eq!(params["snapshot"], "fixture");
        }
        assert!(peer.next().is_none());
        peer.reply(id, "library", Ok(page(start, 1000)));
        app.receive(&ctx);
    }
    assert!(peer.next().is_none());
    assert_eq!(app.library.recent.len(), 999);
    assert_eq!(app.library.recent[0].id, "s0999");
    app.draft = "unpublished phrase".into();
    app.activate_blank("", None, false);
    app.panel = Some(Panel::History);
    assert_eq!(app.library.recent.len(), 1000);
    assert!(app.library.recent[0].draft);
    app.library.filter.query = "\"cafe de quartier\"".into();
    app.library.changed(0.);
    assert_eq!(app.library.results.len(), 1);
    assert_eq!(app.library.results[0].id, "s0500");
    app.library.filter.query = "unpublished".into();
    app.library.changed(0.);
    assert_eq!(app.library.results.len(), 1);
    assert!(app.library.results[0].draft);
    app.library.filter.query = "phase II".into();
    app.library.changed(0.);
    app.library.due = Some(0.);
    app.poll_library(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "library");
    assert_eq!(params["query"], "phase II");
    assert!(params.get("draft").is_none());
    let mut hit = page(998, 999);
    hit["total"] = json!(1);
    hit["sessions"][0]["snippet"] = json!("The phase II acceptance check");
    hit["sessions"][0]["turn_id"] = json!("t43");
    hit["sessions"][0]["match_role"] = json!("assistant");
    peer.reply(id, &method, Ok(hit));
    app.receive(&ctx);
    let results = app.library.results.clone();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, "s0998");
    assert!(results[0].archived);
    app.select_result(&ctx, &results[0]);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], "s0998");
    peer.reply(id,&method,Ok(json!({
        "session":{"session_id":"s0998","folderless":true,"cwd":"","model":"fixture"},
        "attached":true,"live_tail":[],"recovery_required":false,"running":false,
        "replay":[{"session":"s0998","event":"turn_start","turn_id":"t43","journal_n":1},
                  {"session":"s0998","event":"user","text":"phase II","turn_id":"t43","journal_n":2},
                  {"session":"s0998","event":"assistant","text":"The phase II acceptance check","turn_id":"t43","journal_n":3},
                  {"session":"s0998","event":"turn_end","reason":"done","turn_id":"t43","journal_n":4}]
    })));
    app.receive(&ctx);
    assert_eq!(app.session, "s0998");
    assert!(app.library.reveal.is_none());
    assert!(app.error.is_empty(), "{}", app.error);
    assert!(!app.conversation.is_empty());
    assert_eq!(app.drafts.len(), 1);
}

#[test]
fn result_opens_the_exact_user_message_or_reports_a_changed_replay() {
    for complete in [true, false] {
        let (ctx, mut app, mut peer) = desktop();
        app.library.filter.query = "revised".into();
        let mut results = page(0, 1);
        let hit = &mut results["sessions"][0];
        hit["snippet"] = json!("Revised plan");
        hit["turn_id"] = json!("t");
        hit["match_role"] = json!("user");
        hit["match_journal_n"] = json!(12);
        app.library.publish(
            &Request {
                query: "revised".into(),
                ..Default::default()
            },
            &results,
        );
        let row = app.library.results[0].clone();
        assert_eq!(row.match_journal_n, Some(12));
        app.panel = Some(Panel::History);
        app.select_result(&ctx, &row);
        assert!(!app.can_return_to_results());
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(method, "attach");
        assert_eq!(params, json!({"session_id":"s0000"}));
        let mut replay = vec![
            json!({"session":"s0000","event":"turn_start","turn_id":"t","journal_n":1}),
            json!({"session":"s0000","event":"user","turn_id":"t","journal_n":2,"text":"First question"}),
        ];
        if complete {
            replay.push(json!({"session":"s0000","event":"user","turn_id":"t","journal_n":12,"text":"Revised plan"}));
        }
        replay.push(json!({"session":"s0000","event":"turn_end","turn_id":"t","journal_n":13,"reason":"done"}));
        peer.reply(
            id,
            "attach",
            Ok(json!({
                "session":{"session_id":"s0000","folderless":true,"cwd":"","model":"fixture"},
                "attached":true,"live_tail":[],"recovery_required":false,"running":false, "replay":replay
            })),
        );
        app.receive(&ctx);
        assert_eq!(app.session, "s0000");
        assert!(app.library.reveal.is_none());
        assert_eq!(app.error.is_empty(), complete);
        assert!(app.can_return_to_results());
        while let Some((_, method, _)) = peer.next() {
            assert_eq!(method, "library");
        }
    }
}

#[test]
fn search_in_a_running_chat_marks_only_an_exact_hit_in_the_attached_transcript() {
    for (session, n, valid) in [("same", 3, true), ("same", 6, false), ("other", 3, false)] {
        let (ctx, mut app, mut peer) = desktop();
        let snapshot = json!({
            "session":{"session_id":"same","folderless":true,"cwd":"","model":"fixture"},
            "attached":true,"recovery_required":false,"live_tail":[],"running":true,
            "replay":[
                {"session":"same","event":"turn_start","turn_id":"past","journal_n":1},
                {"session":"same","event":"user","text":"Question","turn_id":"past","journal_n":2},
                {"session":"same","event":"assistant","text":"Earlier reply","turn_id":"past","journal_n":3},
                {"session":"same","event":"turn_end","reason":"done","turn_id":"past","journal_n":4},
                {"session":"same","event":"turn_start","turn_id":"live","journal_n":5},
                {"session":"same","event":"user","text":"More","turn_id":"live","journal_n":6}
            ]
        });
        app.accept_snapshot(&snapshot, None, false);
        // A stale selection may already name another chat even if the
        // transcript still contains the same turn ID and journal position.
        app.session = session.into();
        app.draft = "unsent here".into();
        app.panel = Some(Panel::History);
        app.library.filter.query = "Earlier".into();
        app.select_result(
            &ctx,
            &Row {
                id: session.into(),
                turn_id: Some("past".into()),
                match_role: Some("assistant".into()),
                match_journal_n: Some(n),
                ..Default::default()
            },
        );
        assert!(app.can_return_to_results() && app.library.reveal.is_none());
        assert!(app.conversation.busy() && peer.next().is_none());
        assert_eq!(app.draft, "unsent here");
        assert_eq!(app.error.is_empty(), valid);

        let t = app.theme;
        let out = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| app.conversation.show(ui, &t, true));
        });
        let reply = out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(txt) if txt.galley.job.text == "Earlier reply" => {
                Some(txt.pos + txt.galley.size() * 0.5)
            }
            _ => None,
        });
        let center = reply.expect("completed message in the running chat");
        let marked = out.shapes.iter().any(|s| {
            matches!(&s.shape, Shape::Rect(r) if r.fill == t.muted && r.rect.width() == 4.
                && r.rect.y_range().contains(center.y) && r.rect.right() < center.x)
        });
        assert_eq!(marked, valid);
    }
}

#[test]
fn background_activity_poll_waits_for_slow_search_but_explicit_refresh_invalidates_it() {
    let (ctx, mut app, mut peer) = desktop();
    app.open_library();
    let (id, method, _) = peer.next().unwrap();
    let mut active = page(0, 2);
    active["sessions"][1]["running"] = json!(true);
    peer.reply(id, &method, Ok(active));
    app.receive(&ctx);
    assert!(app.library.has_background_running(&app.session));

    let poll = |app: &mut Desktop, time| {
        let _ = ctx.run(
            RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ctx| app.poll_library(ctx),
        );
    };
    app.library.filter.query = "orchard".into();
    app.library.changed(0.);
    assert!(app.library.results.is_empty());
    poll(&mut app, 0.3);
    let (search, method, params) = peer.next().unwrap();
    assert_eq!(params["query"], "orchard");
    poll(&mut app, 4.5);
    assert!(peer.next().is_none());
    let mut hit = page(0, 1);
    hit["sessions"][0]["snippet"] = json!("An orchard");
    hit["sessions"][0]["turn_id"] = json!("t1");
    peer.reply(search, &method, Ok(hit.clone()));
    app.receive(&ctx);
    assert_eq!(app.library.results[0].turn_id.as_deref(), Some("t1"));
    assert!(!app.library.loading());

    poll(&mut app, 4.6);
    poll(&mut app, 8.7);
    let (id, method, params) = peer.next().expect("activity polling resumes");
    assert_eq!(params["query"], "");
    let mut finished = page(0, 2);
    finished["sessions"][1]["running"] = json!(false);
    peer.reply(id, &method, Ok(finished));
    app.receive(&ctx);
    assert!(!app.library.has_running());
    poll(&mut app, 8.8);
    let (search, method, params) = peer.next().unwrap();
    assert_eq!(params["query"], "orchard");
    app.refresh_sessions();
    assert_eq!(peer.next().unwrap().2["query"], "");
    hit["sessions"][0]["turn_id"] = json!("stale");
    peer.reply(search, &method, Ok(hit));
    app.receive(&ctx);
    assert_eq!(app.library.results[0].turn_id.as_deref(), Some("t1"));
}

#[test]
fn changing_a_query_rejects_late_pages_and_the_previous_daemons_responses() {
    let (ctx, mut app, mut peer) = desktop();
    app.panel = Some(Panel::History);
    app.library.filter.query = "old".into();
    app.library.changed(0.);
    app.poll_library(&ctx);
    assert!(peer.next().is_none());
    app.library.due = Some(0.);
    app.poll_library(&ctx);
    let (old, method, _) = peer.next().unwrap();
    app.library.filter.query = "edited".into();
    app.library.changed(1.);
    peer.reply(old, &method, Ok(page(0, 1000)));
    app.receive(&ctx);
    assert!(peer.next().is_none());
    assert!(app.library.results.is_empty());
    app.library_reply(199, Ok(page(0, 1000)));
    assert!(app.library.recent.is_empty());
    app.library.due = Some(0.);
    app.poll_library(&ctx);
    let (new, method, params) = peer.next().unwrap();
    assert_eq!(params["query"], "edited");
    app.library.reset_requests();
    peer.reply(new, &method, Ok(page(0, 1000)));
    app.receive(&ctx);
    assert!(app.library.results.is_empty());
    assert!(peer.next().is_none());
}

#[test]
fn metadata_refresh_bursts_coalesce_and_broken_pagination_stops() {
    let (ctx, mut app, mut peer) = desktop();
    for _ in 0..24 {
        app.refresh_sessions()
    }
    let (id, method, _) = peer.next().unwrap();
    assert!(peer.next().is_none());
    peer.reply(id, &method, Ok(page(0, 1000)));
    app.receive(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(params["offset"], 0);
    let mut response = page(0, 1000);
    response["next_offset"] = json!(0);
    peer.reply(id, &method, Ok(response));
    app.receive(&ctx);
    assert!(!app.library.notice.is_empty());
    assert!(peer.next().is_none());
}

#[test]
fn refresh_publishes_all_pages_together_and_keeps_cursor_identity() {
    let (ctx, mut app, mut peer) = desktop();
    app.open_library();
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Ok(page(0, 3)));
    app.receive(&ctx);
    app.library.cursor = Some(1);
    let selected = app.library.results[1].id.clone();
    app.refresh_sessions();
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Ok(page(0, 201)));
    app.receive(&ctx);
    assert_eq!(app.library.recent.len(), 3);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(params["offset"], 200);
    assert_eq!(params["snapshot"], "fixture");
    let mut last = page(200, 201);
    last["sessions"][0]["updated_at_ms"] = json!(2_000_000_000_000_i64);
    peer.reply(id, &method, Ok(last));
    app.receive(&ctx);
    assert_eq!(app.library.recent.len(), 201);
    assert_eq!(app.library.cursor, Some(2));
    assert_eq!(
        app.library.results[app.library.cursor.unwrap()].id,
        selected
    );
}

#[test]
fn retyping_a_query_does_not_resurrect_stale_matches() {
    let (ctx, mut app, mut peer) = desktop();
    app.panel = Some(Panel::History);
    app.library.filter.query = "memo".into();
    app.library.changed(0.);
    app.library.due = Some(0.);
    app.poll_library(&ctx);
    let (id, method, _) = peer.next().unwrap();
    for q in ["other", "memo"] {
        app.library.filter.query = q.into();
        app.library.changed(0.);
    }
    peer.reply(id, &method, Ok(page(0, 3)));
    app.receive(&ctx);
    assert!(app.library.results.is_empty());
    app.library.due = Some(0.);
    app.poll_library(&ctx);
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Ok(page(0, 3)));
    app.receive(&ctx);
    assert_eq!(app.library.results.len(), 3);
    app.library.disconnected();
    assert!(app.library.results.is_empty());
    assert!(app.library.index.projects().is_empty());
}

#[test]
fn a_partial_scan_keeps_the_attached_running_conversation_until_it_finishes() {
    let (ctx, mut app, mut peer) = desktop();
    app.session = "live".into();
    app.conversation
        .attach(&json!({"session":{"session_id":"live"},"running":true,
        "replay":[{"session":"live","event":"turn_start","turn_id":"t"}]}));
    app.library.publish(
        &Request::default(),
        &json!({"sessions":[
            {"session_id":"live","title":"Working","cwd":null},
            {"session_id":"old","title":"Older","cwd":null}
        ]}),
    );
    for running in [true, false] {
        if !running {
            app.conversation
                .frame(&json!({"event":"turn_end","session":"live","turn_id":"t","reason":"done"}));
        }
        app.refresh_sessions();
        let (id, method, _) = peer.next().unwrap();
        let mut partial = page(0, 0);
        partial["partial"] = json!(true);
        peer.reply(id, &method, Ok(partial));
        app.receive(&ctx);
        assert!(app.library.incomplete());
        assert_eq!(app.library.recent.len(), usize::from(running));
        if running {
            let row = &app.library.recent[0];
            assert!(row.id == "live" && row.running && row.title == "Working");
        }
    }
}

#[test]
fn a_partial_scan_keeps_new_and_background_turns_in_the_same_folder() {
    let (ctx, mut app, mut peer) = desktop();
    app.session = "live".into();
    app.conversation
        .attach(&json!({"session":{"session_id":"live"},"running":true,
        "replay":[{"session":"live","event":"turn_start","turn_id":"t"}]}));
    let partial = |app: &mut Desktop, peer: &mut Peer| {
        app.refresh_sessions();
        let (id, method, _) = peer.next().unwrap();
        let mut page = page(0, 0);
        page["partial"] = json!(true);
        peer.reply(id, &method, Ok(page));
        app.receive(&ctx);
    };
    partial(&mut app, &mut peer);
    assert_eq!(app.library.recent.len(), 1);
    assert!(app.library.recent[0].running && app.library.recent[0].id == "live");
    app.library.publish(&Request::default(), &json!({"sessions":[
        {"session_id":"live","title":"Working","cwd":null,"continued_from":"parent","has_subagents":true},
        {"session_id":"elsewhere","title":"Other","cwd":"/another-folder","running":true}
    ]}));
    app.library.set_running("live", true);
    app.session = "next".into();
    app.conversation
        .attach(&json!({"session":{"session_id":"next"},"running":false}));
    partial(&mut app, &mut peer);
    assert_eq!(app.library.recent.len(), 1);
    let row = &app.library.recent[0];
    assert!(row.id == "live" && row.running && row.title == "Working");
    assert!(row.has_subagents && row.continued_from.as_deref() == Some("parent"));
    app.library.set_running("live", false);
    partial(&mut app, &mut peer);
    assert!(app.library.recent.is_empty());
}

#[test]
fn incomplete_and_expired_pages_never_claim_complete_results() {
    let (ctx, mut app, mut peer) = desktop();
    app.open_library();
    let (id, method, _) = peer.next().unwrap();
    let mut partial = page(0, 0);
    partial["partial"] = json!(true);
    peer.reply(id, &method, Ok(partial));
    app.receive(&ctx);
    assert!(app.library.incomplete());
    app.refresh_sessions();
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Ok(page(0, 201)));
    app.receive(&ctx);
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Ok(json!({"stale":true})));
    app.receive(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(params["offset"], 0);
    assert!(params["snapshot"].is_null());
    peer.reply(id, &method, Ok(json!({"stale":true})));
    app.receive(&ctx);
    assert!(!app.library.notice.is_empty());
    assert!(peer.next().is_none());
    assert!(app.library.recent.is_empty());
    app.refresh_sessions();
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Ok(page(0, 3)));
    app.receive(&ctx);
    assert!(!app.library.incomplete());
    assert_eq!(app.library.recent.len(), 3);
}

#[test]
fn retry_keeps_the_query_scope_draft_and_selection_and_never_queues_a_second_retry() {
    let (ctx, mut app, mut peer) = desktop();
    app.panel = Some(Panel::History);
    app.draft = "unsent here".into();
    app.library.filter.query = "Revision".into();
    app.library.filter.scope = Scope::Chats;
    let filter = app.library.filter.clone();
    app.library.changed(0.);
    app.library.due = Some(0.);
    app.poll_library(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "library");
    assert_eq!(params["query"], "Revision");
    let mut partial = page(0, 4);
    partial["partial"] = json!(true);
    peer.reply(id, &method, Ok(partial));
    app.receive(&ctx);
    app.library.cursor = Some(1);
    assert_eq!(app.library.results[1].id, "s0002");
    assert!(app.can_retry_library());

    app.retry_library();
    app.retry_library();
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "library");
    assert_eq!(params["query"], "");
    assert_eq!(params["offset"], 0);
    assert!(!app.can_retry_library() && peer.next().is_none());
    peer.reply(id, &method, Ok(page(0, 4)));
    app.receive(&ctx);
    assert!(!app.can_retry_library());
    app.poll_library(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "library");
    assert_eq!(params["query"], "Revision");
    app.retry_library();
    assert!(!app.can_retry_library() && peer.next().is_none());
    peer.reply(id, &method, Ok(page(0, 4)));
    app.receive(&ctx);
    assert!(!app.library.incomplete() && !app.can_retry_library());
    assert_eq!(app.library.filter, filter);
    assert_eq!(app.library.results[app.library.cursor.unwrap()].id, "s0002");
    assert_eq!(app.draft, "unsent here");
    assert!(app.library.focus);
    app.retry_library();
    assert!(peer.next().is_none());
}

#[test]
fn an_empty_search_announces_the_wait_once() {
    let (ctx, mut app, _peer) = desktop();
    app.panel = Some(Panel::History);
    app.library.filter.query = "galerie".into();
    app.library.changed(0.);
    let output = ctx.run(RawInput::default(), |ctx| {
        CentralPanel::default().show(ctx, |ui| {
            ui.set_width(388.);
            app.search_view(ui, 720.);
        });
    });
    let count = output
        .shapes
        .iter()
        .filter(|s| {
            matches!(&s.shape, Shape::Text(txt)
        if txt.galley.job.text == tr("Searching…"))
        })
        .count();
    assert_eq!(count, 1);
}

#[test]
fn compact_search_offers_an_accessible_retry_only_for_read_failures_while_online() {
    let (ctx, mut app, mut peer) = desktop();
    app.open_library();
    let (id, method, _) = peer.next().unwrap();
    peer.reply(id, &method, Err(bridge::SLOW_LIBRARY.into()));
    app.receive(&ctx);
    app.online = false;
    app.retry_library();
    assert!(!app.can_retry_library() && peer.next().is_none());
    app.online = true;
    app.library.unavailable = true;
    app.retry_library();
    assert!(!app.can_retry_library() && peer.next().is_none());
    app.library.unavailable = false;

    ctx.enable_accesskit();
    let mut frame = |events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 380.))),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let h = ui.available_height();
                    app.search_view(ui, h);
                });
            },
        )
    };
    frame(vec![]);
    let out = frame(vec![]);
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let rect = tree
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == accesskit::Role::Button && node.label() == Some(tr("Try again")))
                .then(|| node.bounds())
                .flatten()
        })
        .expect("missing retry button");
    assert!(rect.x0 >= 0. && rect.x1 <= 320. && rect.y1 <= 380.);
    let pos = pos2(
        (rect.x0 + rect.x1) as f32 * 0.5,
        (rect.y0 + rect.y1) as f32 * 0.5,
    );
    for pressed in [true, false] {
        frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
    let (_, method, params) = peer.next().unwrap();
    assert_eq!(method, "library");
    assert_eq!(params["offset"], 0);
    assert!(app.library.notice.is_empty() && peer.next().is_none());
}

#[test]
fn back_to_results_restores_the_opened_message_hit_after_a_metadata_only_refresh() {
    let (ctx, mut app, mut peer) = desktop();
    app.session = "s0002".into();
    app.draft = "local text".into();
    app.panel = Some(Panel::History);
    app.library.filter.query = "needle".into();
    app.library.filter.scope = Scope::Chats;
    let filter = app.library.filter.clone();
    let request = Request {
        query: filter.query.clone(),
        ..Default::default()
    };
    let mut hits = page(0, 4);
    for row in hits["sessions"].as_array_mut().unwrap() {
        row["snippet"] = json!("needle in a reply");
    }
    app.library.publish(&request, &hits);
    let row = app.library.results[1].clone();
    assert_eq!(row.id, "s0002");
    app.library.cursor = Some(1);
    app.select_result(&ctx, &row);
    assert!(app.can_return_to_results() && peer.next().is_none());
    app.session = "another".into();
    app.return_to_results();
    assert!(app.panel.is_none() && peer.next().is_none());
    app.session.clone_from(&row.id);

    // Replacing a project connection discards excerpts before fetching the new list.
    app.library.reset_requests();
    assert!(app.library.results.is_empty());
    app.return_to_results();
    assert!(app.panel == Some(Panel::History) && app.library.focus);
    assert!(!app.can_return_to_results());
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "library");
    assert_eq!(params["query"], "");
    let mut reordered = page(0, 5);
    reordered["sessions"][4]["updated_at_ms"] = json!(2_000_000_000_000_i64);
    peer.reply(id, &method, Ok(reordered.clone()));
    app.receive(&ctx);
    assert!(app.library.results.is_empty());
    app.poll_library(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "library");
    assert_eq!(params["query"], "needle");
    for hit in reordered["sessions"].as_array_mut().unwrap() {
        hit["snippet"] = json!("needle in a reply");
    }
    app.library.scroll_to_cursor = false;
    peer.reply(id, &method, Ok(reordered));
    app.receive(&ctx);
    assert_eq!(app.library.filter, filter);
    assert_eq!(app.library.cursor, Some(2));
    assert_eq!(app.library.results[2].id, row.id);
    assert!(app.library.scroll_to_cursor);
    assert_eq!(app.draft, "local text");
    app.library.filter.query = "another query".into();
    app.library.changed(0.);
    app.panel = None;
    app.return_to_results();
    assert!(app.panel.is_none() && peer.next().is_none());
}

#[test]
fn changed_snapshot_or_inconsistent_total_cannot_be_published() {
    for key in ["snapshot", "total"] {
        let mut request = Request::default();
        assert!(request.stage(page(0, 201)).unwrap().is_none());
        let mut last = page(200, 201);
        last[key] = if key == "snapshot" {
            json!("changed")
        } else {
            json!(300)
        };
        assert!(request.stage(last).is_err());
    }
}

#[test]
fn a_history_result_with_a_project_only_proposes_access() {
    let (ctx, mut app, mut peer) = desktop();
    app.draft = "not sent".into();
    app.panel = Some(Panel::History);
    let row = Row {
        id: "project".into(),
        cwd: Some("unavailable".into()),
        ..Row::default()
    };
    app.select_result(&ctx, &row);
    assert!(app.panel == Some(Panel::Grant));
    assert!(app.project.is_none() && app.scope.pending.is_none());
    assert_eq!(app.draft, "not sent");
    app.cancel_grant();
    assert!(app.panel == Some(Panel::History));
    assert!(peer.next().is_none());
}

#[test]
fn inline_sidebar_search_filters_live_and_restores_all_items_when_cleared() {
    let (ctx, mut app, mut peer) = desktop();
    let prefs = tempfile::tempdir().unwrap();
    app.library
        .load_marks(Some(prefs.path().join("desktop.json")));
    ctx.enable_accesskit();
    app.theme.motion = false;
    app.library.marks.apply("s3", Change::Pin(true)).unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let older_ms = now_ms - 45 * 86_400_000;
    app.library.publish(
        &Request::default(),
        &json!({
            "sessions": [
                {"session_id": "s0", "title": "Alpha notes", "cwd": null, "updated_at_ms": now_ms},
                {"session_id": "s1", "title": "Budget review", "cwd": "/fixtures/Atlas", "updated_at_ms": older_ms},
                {"session_id": "s2", "title": "Daily standup", "cwd": null, "snippet": "Discussing deployment checklist", "updated_at_ms": now_ms - 1000},
                {"session_id": "s3", "title": "Pinned topic", "cwd": null, "updated_at_ms": older_ms - 1000}
            ],
            "next_offset": null,
            "total": 4,
            "snapshot": "fixture"
        }),
    );

    let frame = |app: &mut Desktop, events: Vec<Event>| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 640.))),
                events,
                ..Default::default()
            },
            |ctx| {
                SidePanel::left("test-sidebar")
                    .resizable(false)
                    .exact_width(300.)
                    .show(ctx, |ui| app.sidebar(ui));
            },
        )
    };
    let find_node = |out: &FullOutput, prefix: &str| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, n)| {
                n.label()
                    .filter(|s| s.starts_with(prefix))
                    .and_then(|_| n.bounds())
            })
    };
    let has_text = |out: &FullOutput, needle: &str| {
        fn visit(shape: &Shape, needle: &str) -> bool {
            match shape {
                Shape::Text(t) => t.galley.job.text.contains(needle),
                Shape::Vec(items) => items.iter().any(|s| visit(s, needle)),
                _ => false,
            }
        }
        out.shapes.iter().any(|s| visit(&s.shape, needle))
    };
    let click = |app: &mut Desktop, rect: accesskit::Rect| {
        let pos = pos2(
            (rect.x0 + rect.x1) as f32 * 0.5,
            (rect.y0 + rect.y1) as f32 * 0.5,
        );
        for pressed in [true, false] {
            frame(
                app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
    };

    frame(&mut app, vec![]);
    let initial = frame(&mut app, vec![]);
    assert!(app.panel.is_none() && peer.next().is_none());
    for title in [
        "Alpha notes",
        "Budget review",
        "Daily standup",
        "Pinned topic",
    ] {
        assert!(has_text(&initial, title), "missing {title}");
    }
    assert!(has_text(&initial, tr("Pinned")));
    assert!(has_text(&initial, tr("Today")));

    // Focus the inline search input and filter by folder name (case-insensitive).
    let search_bounds = find_node(&initial, tr("Search conversations")).expect("search input");
    click(&mut app, search_bounds);
    frame(&mut app, vec![Event::Text("atlas".into())]);
    let after_folder = frame(&mut app, vec![]);
    assert_eq!(app.library.sidebar_query, "atlas");
    assert!(app.panel.is_none() && peer.next().is_none());
    assert!(has_text(&after_folder, "Budget review"));
    assert!(!has_text(&after_folder, "Alpha notes"));
    assert!(!has_text(&after_folder, "Daily standup"));

    // Clear via the trailing x button -> restores all conversations.
    let clear_bounds = find_node(&after_folder, tr("Clear search")).expect("clear button");
    click(&mut app, clear_bounds);
    let restored = frame(&mut app, vec![]);
    assert!(app.library.sidebar_query.is_empty());
    assert!(app.panel.is_none() && peer.next().is_none());
    for title in [
        "Alpha notes",
        "Budget review",
        "Daily standup",
        "Pinned topic",
    ] {
        assert!(has_text(&restored, title), "missing restored {title}");
    }

    // Filter by snippet and verify empty state, then clear + yield focus with Escape.
    let after_snippet = frame(&mut app, vec![Event::Text("deployment".into())]);
    assert!(has_text(&after_snippet, "Daily standup"));
    assert!(!has_text(&after_snippet, "Alpha notes"));

    let empty = frame(&mut app, vec![Event::Text("-zzz".into())]);
    assert!(!has_text(&empty, "Daily standup"));
    assert!(has_text(&empty, tr("No matching conversations")));

    let esc_events = [true, false]
        .map(|pressed| Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into();
    frame(&mut app, esc_events);
    let after_esc = frame(&mut app, vec![]);
    assert!(app.library.sidebar_query.is_empty());
    assert!(app.panel.is_none() && peer.next().is_none());
    for title in [
        "Alpha notes",
        "Budget review",
        "Daily standup",
        "Pinned topic",
    ] {
        assert!(has_text(&after_esc, title), "missing after Esc {title}");
    }
    assert!(find_node(&after_esc, tr("Clear search")).is_none());
    // Further typing does not go into the search box because Esc yielded focus.
    frame(&mut app, vec![Event::Text("ignored".into())]);
    assert!(app.library.sidebar_query.is_empty());
}

#[test]
fn sidebar_rows_reveal_more_actions_only_on_hover_focus_or_open_menu() {
    let (ctx, mut app, _peer) = desktop();
    ctx.enable_accesskit();
    app.theme.motion = false;
    let long_title = "Quarterly Architecture Review and Milestone Planning Notes";
    app.library.publish(
        &Request::default(),
        &json!({
            "sessions": [
                {"session_id": "s0", "title": long_title, "cwd": null, "updated_at_ms": 1_762_350_000_000_i64}
            ],
            "next_offset": null,
            "total": 1,
            "snapshot": "fixture"
        }),
    );

    let mut frame = |events: Vec<Event>| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480., 640.))),
                events,
                ..Default::default()
            },
            |ctx| {
                SidePanel::left("test-sidebar")
                    .resizable(false)
                    .exact_width(280.)
                    .show(ctx, |ui| app.sidebar(ui));
            },
        )
    };
    let find_node = |out: &FullOutput, prefix: &str| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, n)| {
                n.label()
                    .filter(|s| s.starts_with(prefix))
                    .and_then(|_| n.bounds())
            })
    };
    let has_dots = |out: &FullOutput| {
        fn visit(shape: &Shape) -> bool {
            match shape {
                Shape::Text(t) => t.galley.job.text.contains(design::icons::DOTS_THREE),
                Shape::Vec(items) => items.iter().any(visit),
                _ => false,
            }
        }
        out.shapes.iter().any(|s| visit(&s.shape))
    };

    // Resting state: no `...` button, full width given to the row title.
    frame(vec![]);
    let resting = frame(vec![]);
    assert!(find_node(&resting, tr("Conversation options")).is_none());
    assert!(!has_dots(&resting));
    let resting_row = find_node(&resting, long_title).expect("resting row");
    let resting_width = (resting_row.x1 - resting_row.x0) as f32;

    // Hovering the row reveals `...` and reserves 48pt for it.
    let body_pos = pos2(
        (resting_row.x0 + 60.) as f32,
        (resting_row.y0 + resting_row.y1) as f32 * 0.5,
    );
    frame(vec![Event::PointerMoved(body_pos)]);
    let hovered = frame(vec![Event::PointerMoved(body_pos)]);
    let more_bounds = find_node(&hovered, tr("Conversation options")).expect("revealed more");
    assert!(has_dots(&hovered));
    let hovered_row = find_node(&hovered, long_title).expect("hovered row");
    let hovered_width = (hovered_row.x1 - hovered_row.x0) as f32;
    assert!(
        (resting_width - hovered_width - 48.).abs() < 1.5,
        "resting={resting_width} hovered={hovered_width}"
    );

    // Moving onto the `...` area keeps `...` visible (zero hover-flicker).
    let more_pos = pos2(
        (more_bounds.x0 + more_bounds.x1) as f32 * 0.5,
        (more_bounds.y0 + more_bounds.y1) as f32 * 0.5,
    );
    for _ in 0..3 {
        let on_more = frame(vec![Event::PointerMoved(more_pos)]);
        assert!(find_node(&on_more, tr("Conversation options")).is_some());
        assert!(has_dots(&on_more));
    }

    // Clicking `...` opens the menu and keeps `...` visible even when pointer leaves the row.
    for pressed in [true, false] {
        frame(vec![
            Event::PointerMoved(more_pos),
            Event::PointerButton {
                pos: more_pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
    let menu_open = frame(vec![Event::PointerMoved(pos2(420., 580.))]);
    assert!(find_node(&menu_open, tr("Conversation options")).is_some());
    assert!(find_node(&menu_open, tr("Rename")).is_some());

    // Closing the menu restores the resting full-width row.
    let esc = [true, false]
        .map(|pressed| Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into();
    frame(esc);
    let closed = frame(vec![Event::PointerMoved(pos2(420., 580.))]);
    assert!(find_node(&closed, tr("Conversation options")).is_none());
    assert!(!has_dots(&closed));

    // Right-clicking a resting row still opens its context menu.
    for pressed in [true, false] {
        frame(vec![
            Event::PointerMoved(body_pos),
            Event::PointerButton {
                pos: body_pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
    let right_clicked = frame(vec![Event::PointerMoved(pos2(420., 580.))]);
    assert!(find_node(&right_clicked, tr("Rename")).is_some());
    let esc = [true, false]
        .map(|pressed| Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into();
    frame(esc);
    let after_right_click = frame(vec![Event::PointerMoved(pos2(420., 580.))]);
    assert!(find_node(&after_right_click, tr("Conversation options")).is_none());

    // Keyboard focus reveals `...` and Shift+F10 opens the context menu.
    let tab: Vec<Event> = [true, false]
        .map(|pressed| Event::Key {
            key: Key::Tab,
            physical_key: Some(Key::Tab),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into();
    // Tab through compose + search to reach the conversation row.
    for _ in 0..4 {
        let stepped = frame(tab.clone());
        if find_node(&stepped, tr("Conversation options")).is_some() {
            break;
        }
    }
    let focused = frame(vec![]);
    assert!(
        find_node(&focused, tr("Conversation options")).is_some(),
        "keyboard focus should reveal overflow button"
    );
    let shift_f10 = [true, false]
        .map(|pressed| Event::Key {
            key: Key::F10,
            physical_key: Some(Key::F10),
            pressed,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        })
        .into();
    let shift_opened = frame(shift_f10);
    assert!(find_node(&shift_opened, tr("Rename")).is_some());
}

#[test]
fn switching_away_from_a_running_session_in_same_project_keeps_running_indicator() {
    let (ctx, mut app, mut peer) = desktop();
    ctx.enable_accesskit();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let other_dir = tempfile::tempdir().unwrap();
    let other_root = other_dir.path().canonicalize().unwrap();

    let running_snap = json!({
        "session": {
            "session_id": "s_run",
            "folderless": false,
            "cwd": root,
            "model": "fixture"
        },
        "attached": true,
        "recovery_required": false,
        "live_tail": [],
        "running": true,
        "replay": [
            {"session": "s_run", "event": "turn_start", "turn_id": "t1", "journal_n": 1},
            {"session": "s_run", "event": "user", "text": "Working task", "turn_id": "t1", "journal_n": 2}
        ]
    });
    app.accept_snapshot(&running_snap, Some(root.clone()), false);
    assert!(app.conversation.busy());
    assert!(!app.can_navigate());
    assert!(app.can_switch_in_scope());
    assert_eq!(
        app.navigation_hint(),
        tr("Wait for replies to finish before changing folders.")
    );
    app.elevation.bind("s_run");
    assert_eq!(
        app.navigation_hint(),
        tr("Wait for the reply or stop it before switching conversations.")
    );
    app.elevation.detach();

    let now_ms = chrono::Utc::now().timestamp_millis();
    app.library.publish(
        &Request::default(),
        &json!({
            "sessions": [
                {"session_id": "s_run", "title": "Active thread", "cwd": root, "updated_at_ms": now_ms, "running": true},
                {"session_id": "s_peer", "title": "Peer thread", "cwd": root, "updated_at_ms": now_ms - 1000, "running": false},
                {"session_id": "s_other", "title": "Other project", "cwd": other_root, "updated_at_ms": now_ms - 2000, "running": false}
            ],
            "next_offset": null,
            "total": 3,
            "snapshot": "fixture"
        }),
    );

    let frame = |app: &mut Desktop, events: Vec<Event>| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 640.))),
                events,
                ..Default::default()
            },
            |ctx| {
                SidePanel::left("test-sidebar")
                    .resizable(false)
                    .exact_width(300.)
                    .show(ctx, |ui| app.sidebar(ui));
            },
        )
    };
    let find_node = |out: &FullOutput, prefix: &str| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, n)| {
                n.label()
                    .filter(|s| s.starts_with(prefix))
                    .map(|s| (s.to_owned(), n.bounds().unwrap()))
            })
    };
    let click = |app: &mut Desktop, rect: accesskit::Rect| {
        let pos = pos2(
            (rect.x0 + rect.x1) as f32 * 0.5,
            (rect.y0 + rect.y1) as f32 * 0.5,
        );
        for pressed in [true, false] {
            frame(
                app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
    };
    let count_paths_and_circles = |out: &FullOutput| {
        fn visit(shape: &Shape, paths: &mut usize, circles: &mut usize) {
            match shape {
                Shape::Path(_) => *paths += 1,
                Shape::Circle(_) => *circles += 1,
                Shape::Vec(items) => {
                    for s in items {
                        visit(s, paths, circles);
                    }
                }
                _ => {}
            }
        }
        let (mut paths, mut circles) = (0, 0);
        for s in &out.shapes {
            visit(&s.shape, &mut paths, &mut circles);
        }
        (paths, circles)
    };

    // Animated running indicator paints an expressive orbiting arc + core dot.
    app.theme.motion = true;
    let initial = frame(&mut app, vec![]);
    let (run_label, _) = find_node(&initial, "Active thread").expect("running row");
    assert!(run_label.lines().any(|line| line == tr("Running")));
    let (other_label, other_bounds) = find_node(&initial, "Other project").expect("other row");
    assert!(other_label.contains(app.navigation_hint()));
    let (paths_anim, circles_anim) = count_paths_and_circles(&initial);
    assert!(paths_anim >= 1 && circles_anim >= 3);

    // Clicking the cross-project row while busy is blocked and never starts a scope transition.
    click(&mut app, other_bounds);
    assert!(app.scope.pending.is_none());
    assert!(peer.next().is_none());

    // Clicking the same-project peer row attaches it while preserving `s_run` as running.
    let (_, peer_bounds) = find_node(&initial, "Peer thread").expect("peer row");
    click(&mut app, peer_bounds);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], "s_peer");
    assert!(app.library.is_running("s_run"));

    let peer_snap = json!({
        "session": {
            "session_id": "s_peer",
            "folderless": false,
            "cwd": root,
            "model": "fixture"
        },
        "attached": true,
        "recovery_required": false,
        "live_tail": [],
        "running": false,
        "replay": [
            {"session": "s_peer", "event": "turn_start", "turn_id": "t2", "journal_n": 1},
            {"session": "s_peer", "event": "user", "text": "Idle peer", "turn_id": "t2", "journal_n": 2},
            {"session": "s_peer", "event": "turn_end", "reason": "done", "turn_id": "t2", "journal_n": 3}
        ]
    });
    peer.reply(id, "attach", Ok(peer_snap));
    app.receive(&ctx);
    assert_eq!(app.session, "s_peer");
    assert!(!app.conversation.busy());
    assert!(app.library.is_running("s_run"));
    assert_eq!(
        app.navigation_hint(),
        tr("Wait for replies to finish before changing folders.")
    );

    // A library response without explicit `running: false` preserves the running overlay.
    let (lib_id, lib_method, _) = peer.next().unwrap();
    assert_eq!(lib_method, "library");
    peer.reply(
        lib_id,
        "library",
        Ok(json!({
            "sessions": [
                {"session_id": "s_run", "title": "Active thread", "cwd": root, "updated_at_ms": now_ms},
                {"session_id": "s_peer", "title": "Peer thread", "cwd": root, "updated_at_ms": now_ms - 1000}
            ],
            "next_offset": null,
            "total": 2,
            "snapshot": "fixture"
        })),
    );
    app.receive(&ctx);
    assert!(app.library.is_running("s_run"));

    // Reduced-motion mode still renders the static ring + dot indicator for `s_run`.
    app.theme.motion = false;
    let background = frame(&mut app, vec![]);
    let (bg_run_label, _) = find_node(&background, "Active thread").expect("background running");
    assert!(bg_run_label.lines().any(|line| line == tr("Running")));
    let (_, circles_static) = count_paths_and_circles(&background);
    assert!(circles_static >= 2);

    // Once the daemon confirms `"running": false`, the background running indicator clears.
    app.refresh_sessions();
    let (lib_id, _, _) = peer.next().unwrap();
    peer.reply(
        lib_id,
        "library",
        Ok(json!({
            "sessions": [
                {"session_id": "s_run", "title": "Active thread", "cwd": root, "updated_at_ms": now_ms, "running": false},
                {"session_id": "s_peer", "title": "Peer thread", "cwd": root, "updated_at_ms": now_ms - 1000, "running": false}
            ],
            "next_offset": null,
            "total": 2,
            "snapshot": "fixture"
        })),
    );
    app.receive(&ctx);
    assert!(!app.library.is_running("s_run"));
    let settled = frame(&mut app, vec![]);
    let (settled_label, _) = find_node(&settled, "Active thread").expect("settled row");
    assert!(!settled_label.lines().any(|line| line == tr("Running")));
}

#[test]
fn new_conversation_while_busy_opens_blank_in_same_daemon_and_flags_running_row() {
    let (ctx, mut app, mut peer) = desktop();
    ctx.enable_accesskit();
    app.theme.motion = false;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let running_snap = json!({
        "session": {
            "session_id": "s_busy",
            "folderless": false,
            "cwd": root,
            "model": "fixture"
        },
        "attached": true,
        "recovery_required": false,
        "live_tail": [],
        "running": true,
        "replay": [
            {"session": "s_busy", "event": "turn_start", "turn_id": "t1", "journal_n": 1},
            {"session": "s_busy", "event": "user", "text": "Long running", "turn_id": "t1", "journal_n": 2}
        ]
    });
    app.accept_snapshot(&running_snap, Some(root.clone()), false);
    let now_ms = chrono::Utc::now().timestamp_millis();
    app.library.publish(
        &Request::default(),
        &json!({
            "sessions": [
                {"session_id": "s_busy", "title": "Long running", "cwd": root, "updated_at_ms": now_ms}
            ],
            "next_offset": null,
            "total": 1,
            "snapshot": "fixture"
        }),
    );

    let frame = |app: &mut Desktop, events: Vec<Event>| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 640.))),
                events,
                ..Default::default()
            },
            |ctx| {
                SidePanel::left("test-sidebar")
                    .resizable(false)
                    .exact_width(300.)
                    .show(ctx, |ui| app.sidebar(ui));
            },
        )
    };
    let find_node = |out: &FullOutput, prefix: &str| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, n)| {
                n.label()
                    .filter(|s| s.starts_with(prefix))
                    .map(|s| (s.to_owned(), n.bounds().unwrap()))
            })
    };

    let initial = frame(&mut app, vec![]);
    let (_, compose_bounds) = find_node(&initial, tr("New conversation")).expect("compose button");
    let pos = pos2(
        (compose_bounds.x0 + compose_bounds.x1) as f32 * 0.5,
        (compose_bounds.y0 + compose_bounds.y1) as f32 * 0.5,
    );
    for pressed in [true, false] {
        frame(
            &mut app,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }

    assert!(app.session.is_empty());
    assert_eq!(app.project.as_deref(), Some(root.as_path()));
    assert!(!app.conversation.busy());
    assert!(app.scope.pending.is_none());
    assert!(app.library.is_running("s_busy"));
    let (_, method, _) = peer.next().expect("refresh library in same daemon");
    assert_eq!(method, "library");

    let after = frame(&mut app, vec![]);
    let (busy_label, _) = find_node(&after, "Long running").expect("busy row");
    assert!(busy_label.contains(tr("Running")));
}
