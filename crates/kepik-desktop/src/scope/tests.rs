use super::*;
use bridge::fixture::{pair, Peer};

fn attachment_fixture(root: &Path) -> attachments::Attachment {
    let dir = root.join("attachments-abcdef1234/1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "A fact").unwrap();
    attachments::from_imported_path(root, "attachments-abcdef1234/1/notes.txt".into()).unwrap()
}

#[test]
fn attachment_only_draft_stays_with_its_scope_and_requires_a_matching_receipt() {
    let (ctx, mut app, mut peer) = desktop();
    let root = tempfile::tempdir().unwrap();
    let project = Some(root.path().to_owned());
    let other = tempfile::tempdir().unwrap();
    app.project = project.clone();
    app.attachments.push(attachment_fixture(root.path()));
    let scratch = app.scratch.clone();
    app.activate_blank("", Some(other.path().to_owned()), false);
    assert!(app.attachments.is_empty() && app.draft.is_empty());
    assert_eq!(app.draft_details[&scratch].attachments.len(), 1);
    app.activate_blank(&scratch, project.clone(), false);
    assert_eq!(app.attachments.len(), 1);
    assert!(app.draft.is_empty());
    app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
    app.submit();
    let (id, method, _) = peer.next().unwrap();
    assert_eq!(method, "new");
    peer.reply(id, "new", Ok(json!({"session":{"session_id":"fresh"}})));
    app.receive(&ctx);
    let (id, method, _) = peer.next().unwrap();
    assert_eq!(method, "attach");
    let mut next = snapshot("fresh", project.as_deref());
    next["replay"] = json!([]);
    peer.reply(id, "attach", Ok(next));
    app.receive(&ctx);
    let (id, params) = std::iter::from_fn(|| peer.next())
        .find_map(|(id, method, params)| (method == "chat").then_some((id, params)))
        .expect("chat after fresh attach");
    assert_eq!(params["session_id"], "fresh");
    assert_eq!(params["text"], "");
    assert_eq!(
        params["attachments"][0]["relative_path"],
        "attachments-abcdef1234/1/notes.txt"
    );
    assert!(params["attachments"][0].get("abs_path").is_none());
    assert_eq!(app.attachments.len(), 1);
    peer.reply(id, "chat", Err("rejected".into()));
    app.receive(&ctx);
    assert_eq!(app.attachments.len(), 1);
    app.submit();
    let (id, method, _) = peer.next().unwrap();
    assert_eq!(method, "chat");
    peer.reply(
        id,
        "chat",
        Ok(
            json!({"accepted":true,"delivery":"accepted","session_id":"fresh",
        "accepted_event_n":27,"accepted_event_id":"e_journal_fresh_27"}),
        ),
    );
    app.receive(&ctx);
    assert!(app.attachments.is_empty());
    assert!(app.draft_details.is_empty());
}

#[test]
fn busy_admin_imports_and_queues_in_the_attached_project_without_enabling_navigation() {
    let (ctx, mut app, mut peer) = desktop();
    let project = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("notes.txt");
    std::fs::write(&path, "fixture").unwrap();
    app.accept_snapshot(
        &running_snapshot("work", Some(project.path())),
        Some(project.path().to_owned()),
        false,
    );
    app.elevation.bind("work");
    assert!(app.admin_active() && app.can_add_to_conversation());
    assert!(!app.can_switch_in_scope() && !app.can_navigate());
    app.import_paths(&ctx, vec![path]);
    assert!(app.importing.is_some());
    assert!(!app.can_add_to_conversation() && !app.ready_to_send());
    let batch = app
        .importing
        .take()
        .unwrap()
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(batch).unwrap();
    app.importing = Some(rx);
    app.poll_import();
    assert_eq!(app.attachments.len(), 1, "{}", app.error);
    assert!(app.attachments[0].belongs_to(Some(project.path())));
    assert!(!app.can_switch_in_scope() && !app.can_navigate());
    app.submit();
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "queue");
    assert_eq!(params["session_id"], "work");
    assert_eq!(params["attachments"][0]["name"], "notes.txt");
    assert!(params["attachments"][0].get("abs_path").is_none());
    peer.reply(id, "queue", Err("rejected".into()));
    app.receive(&ctx);
    assert_eq!(app.attachments.len(), 1);
    assert!(app.admin_active() && !app.can_switch_in_scope());
    assert!(peer.next().is_none());
}

#[test]
fn failed_follow_up_lost_ack_reconciles_only_the_exact_intact_draft() {
    let project = tempfile::tempdir().unwrap();
    let file = attachment_fixture(project.path());
    for case in [
        "matching",
        "no live event",
        "different qid",
        "different cqid",
        "different origin",
        "changed draft",
        "edited on server",
        "replaced file",
        "wrong path",
    ] {
        let (ctx, mut app, mut peer) = desktop();
        let root = Some(project.path().to_owned());
        app.accept_snapshot(
            &running_snapshot("work", root.as_deref()),
            root.clone(),
            false,
        );
        app.draft = "original".into();
        app.attachments.push(file.clone());
        app.submit();
        let (_, method, params) = peer.next().unwrap();
        assert_eq!(method, "queue");
        let mut item = json!({
            "qid":"q","cqid":params["cqid"],"origin_session":"work","state":"queued",
            "text":"original","attachments":params["attachments"]
        });
        if case != "no live event" {
            app.conversation.queue.update(&json!({"queue":[item]}));
        }
        peer.push(bridge::Notice::Offline("lost acknowledgement".into()));
        app.receive(&ctx);
        item["state"] = json!("expired");
        item["reason"] = json!("promote_failed");
        match case {
            "different qid" => item["qid"] = json!("other"),
            "different cqid" => item["cqid"] = json!("other"),
            "different origin" => item["origin_session"] = json!("other"),
            "changed draft" => app.draft = "new text".into(),
            "edited on server" => item["text"] = json!("updated"),
            "replaced file" => app.attachments[0].id = "new copy".into(),
            "wrong path" => {
                item["attachments"][0]["relative_path"] =
                    json!("attachments-abcdef1234/2/other.txt")
            }
            _ => {}
        }
        let original = (app.draft.clone(), app.attachments.clone());
        let mut restored = snapshot("work", root.as_deref());
        restored["queue"] = json!([item]);
        app.online = true;
        app.accept_snapshot(&restored, root, false);
        let matching = matches!(case, "matching" | "no live event");
        assert_eq!(
            app.handled_follow_ups.contains_key("work"),
            matching,
            "{case}"
        );
        assert_eq!(
            app.error == tr("Follow-up was not sent. Review your draft and try again."),
            matching,
            "{case}"
        );
        assert_eq!((app.draft, app.attachments), original, "{case}");
        assert!(peer.next().is_none());
    }
}

#[test]
fn attachment_queue_uses_the_same_session_and_delivery_checks_as_text() {
    let (ctx, mut app, mut peer) = desktop();
    let root = tempfile::tempdir().unwrap();
    let project = Some(root.path().to_owned());
    app.accept_snapshot(&snapshot("work", project.as_deref()), project, false);
    app.conversation
        .frame(&json!({"event":"turn_start","session":"work","turn_id":"t2"}));
    app.attachments.push(attachment_fixture(root.path()));
    app.submit();
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "queue");
    assert_eq!(params["session_id"], "work");
    assert_eq!(params["attachments"][0]["name"], "notes.txt");
    assert_eq!(params["text"], "");
    peer.reply(
        id,
        "queue",
        Ok(
            json!({"accepted":true,"delivery":"queued","session_id":"elsewhere",
        "cqid":params["cqid"],"qid":"q"}),
        ),
    );
    app.receive(&ctx);
    assert_eq!(app.attachments.len(), 1);
    assert!(app.override_indeterminate_block);
}

#[test]
fn reconnect_retires_old_permissions_and_keeps_settings_and_draft() {
    use egui::accesskit::{Action, ActionRequest};
    let (ctx, mut app, mut old) = desktop();
    fonts(&ctx);
    ctx.enable_accesskit();
    app.theme.motion = false;
    let root = tempfile::tempdir().unwrap();
    let project = Some(root.path().to_owned());
    let original = snapshot("existing", project.as_deref());
    app.accept_snapshot(&original, project.clone(), false);
    app.panel = Some(Panel::Project);
    app.draft = "unsent text".into();
    let file = attachment_fixture(root.path());
    app.attachments.push(file.clone());
    app.tools = vec!["exec".into()];
    app.capabilities_report = Some(json!({"effects_posture":"machine"}));
    assert!(app.can_change_access());
    app.reset_connection();
    let (bridge, mut peer) = pair();
    app.bridge = bridge;
    assert!(app.capabilities_report.is_none() && app.tools.is_empty());
    assert!(!app.can_change_access());
    peer.push(bridge::Notice::Ready);
    app.receive(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], "existing");
    assert_eq!(app.draft, "unsent text");
    assert!(app.panel == Some(Panel::Project));
    assert!(!app.can_change_access());

    // The replacement socket is healthy, but has no session membership.
    assert!(peer.next().is_none());
    peer.reply(id, &method, Err("Journal temporarily unavailable".into()));
    app.receive(&ctx);
    app.poll_library(&ctx);
    for expected in ["settings", "capabilities", "library"] {
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, expected);
        let value = match method.as_str() {
            "settings" | "capabilities" => json!({}),
            "library" => json!({"sessions":[], "total":0, "next_offset":null}),
            _ => panic!("unexpected startup request {method}"),
        };
        peer.reply(id, &method, Ok(value));
    }
    assert!(peer.next().is_none());
    app.receive(&ctx);
    assert!(app.online && !app.offline && app.opening.is_none());
    assert!(app.panel == Some(Panel::Project));
    assert!(app.error.contains("Journal temporarily unavailable"));
    app.panel = None;
    assert!(!app.ready_to_send());
    app.submit();
    assert!(peer.next().is_none());
    let output = compact_composer(&ctx, &mut app, vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    let (target, node) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(tr("Reload")))
        .expect("retry replay on the connected socket");
    let bounds = node.bounds().unwrap();
    assert!(bounds.x0 >= 0. && bounds.x1 <= 460. && bounds.y1 <= 530.);
    let _ = compact_composer(
        &ctx,
        &mut app,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target: *target,
            data: None,
        })],
    );
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], "existing");
    assert!(!app.ready_to_send() && peer.next().is_none());
    peer.reply(id, &method, Ok(snapshot("other", project.as_deref())));
    app.receive(&ctx);
    assert!(!app.ready_to_send() && app.opening.is_none());
    assert_eq!(app.session, "existing");
    // Selecting the same chat in history is also a retry after a failed replay.
    app.resume(&ctx, "existing", project);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], "existing");
    peer.reply(id, &method, Ok(original));
    app.receive(&ctx);
    assert!(app.ready_to_send() && app.error.is_empty());
    assert_eq!(app.draft, "unsent text");
    assert_eq!(app.attachments, [file]);
    assert_eq!(peer.next().unwrap().1, "library");
    assert!(peer.next().is_none() && old.next().is_none());
    app.submit();
    let (_, method, params) = peer.next().unwrap();
    assert_eq!(method, "chat");
    assert_eq!(params["session_id"], "existing");
    assert_eq!(params["text"], "unsent text");
    assert_eq!(params["attachments"][0]["name"], "notes.txt");
    assert!(peer.next().is_none());
}

#[test]
fn only_a_carried_blank_draft_keeps_its_mode_across_folders_and_disconnects() {
    use crate::permissions::PermissionMode;
    for (attached, carry) in [(false, true), (true, true), (false, false)] {
        let (ctx, mut app, _original) = desktop();
        app.prefs.set_permission_mode(PermissionMode::FullAccess);
        app.draft = "before opening a folder".into();
        app.session = if attached {
            "existing".into()
        } else {
            String::new()
        };
        app.permissions.mode = PermissionMode::Ask;
        app.permissions.is_override = true;
        app.permissions.session_id = app.session.clone();
        let (bridge, peer) = pair();
        app.scope.pending = Some(Pending {
            admin: None,
            confirmed_stops: HashSet::new(),
            bridge,
            plan: Proposal {
                root: Some(PathBuf::from("chosen")),
                destination: Destination::Blank { carry },
                back: None,
            },
            stage: Stage::Starting,
        });
        peer.push(Notice::Ready);
        app.poll_scope(&ctx);
        let keep = carry && !attached;
        assert!(app.session.is_empty());
        assert_eq!(app.draft.is_empty(), !carry);
        assert_eq!(app.permissions.is_override, keep);
        let expected = if keep {
            PermissionMode::Ask
        } else {
            PermissionMode::FullAccess
        };
        assert_eq!(app.permissions.mode, expected);
        peer.push(Notice::Offline("lost link".into()));
        app.receive(&ctx);
        assert!(app.offline);
        assert_eq!(app.permissions.mode, expected);
        assert_eq!(app.permissions.is_override, keep);
    }
}

#[test]
fn scratch_access_restores_ask_before_first_send_under_full_or_admin_defaults() {
    use crate::permissions::PermissionMode;
    for admin in [false, true] {
        let (ctx, mut app, mut peer) = desktop();
        let root = PathBuf::from("Project");
        app.elevation = elevation::State::standard_windows_fixture();
        app.prefs.set_permission_mode(PermissionMode::FullAccess);
        app.prefs.admin_for_new_chats = admin;
        app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
        app.activate_blank("@first", Some(root.clone()), false);
        assert_eq!(app.admin_selected(), admin);
        if admin {
            app.leave_admin(PermissionMode::Ask, &ctx);
        } else {
            app.set_session_permission_mode(PermissionMode::Ask);
        }
        app.draft = "read only".into();
        app.activate_blank("@other", Some(root.clone()), false);
        assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
        assert_eq!(app.admin_selected(), admin);
        app.draft = "unrelated".into();
        app.resume(&ctx, "@first", Some(root.clone()));
        assert_eq!(app.draft, "read only");
        assert_eq!(app.drafts["@other"], "unrelated");
        assert!(app.permissions.is_override && !app.admin_selected());
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        assert_eq!(peer.next().unwrap().1, "library");
        app.submit();
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "new");
        peer.reply(id, &method, Ok(json!({"session":{"session_id":"fresh"}})));
        app.receive(&ctx);
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "attach");
        let mut fresh = snapshot("fresh", Some(&root));
        fresh["replay"] = json!([]);
        fresh["permissions"] =
            json!({"session_id":"fresh","mode":"full_access","override":"default"});
        peer.reply(id, &method, Ok(fresh));
        app.receive(&ctx);
        assert!(!app.elevation.blocking() && !app.admin_active());
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(method, "set_session_permissions");
        assert_eq!(params, json!({"session_id":"fresh","mode":"ask"}));
        assert!(peer.next().is_none());
        peer.reply(
            id,
            &method,
            Ok(json!({"session_id":"fresh","mode":"ask","override":"ask"})),
        );
        app.receive(&ctx);
        let (_, method, params) = peer.next().unwrap();
        assert_eq!(method, "chat");
        assert_eq!(params, json!({"session_id":"fresh","text":"read only"}));
        assert!(peer.next().is_none());
    }
}

#[test]
fn scratch_access_rechecks_project_and_route_and_expires_with_the_draft() {
    let (ctx, mut app, mut old) = desktop();
    let root = tempfile::tempdir().unwrap();
    let project = Some(root.path().to_owned());
    app.elevation = elevation::State::standard_windows_fixture();
    app.activate_blank("@files", project.clone(), false);
    app.select_admin(&ctx);
    app.attachments.push(attachment_fixture(root.path()));
    app.activate_blank("@other", project.clone(), false);
    assert!(!app.admin_selected() && app.attachments.is_empty());
    app.resume(&ctx, "@files", Some(PathBuf::from("unrelated")));
    assert!(app.scope.proposal.is_none() && app.scope.pending.is_none());
    assert!(old.next().is_none());
    assert_eq!(app.scratch, "@other");
    let (bridge, mut new) = pair();
    app.scope.pending = Some(Pending {
        bridge,
        plan: Proposal {
            root: project.clone(),
            destination: Destination::Resume("@files".into()),
            back: None,
        },
        stage: Stage::Starting,
        admin: None,
        confirmed_stops: HashSet::new(),
    });
    new.push(Notice::Ready);
    app.poll_scope(&ctx);
    assert_eq!(app.scratch, "@files");
    assert_eq!(app.attachments.len(), 1);
    assert!(app.admin_selected() && !app.admin_active() && !app.elevation.paired());
    app.accounts.info = json!({"default_workspace_tools":false});
    assert!(!app.admin_selected());
    assert!(std::iter::from_fn(|| new.next())
        .all(|(_, method, _)| matches!(method.as_str(), "settings" | "capabilities" | "library")));
    app.accounts.info = json!({"default_workspace_tools":true});
    assert!(app.admin_selected());
    app.attachments.clear();
    app.activate_blank("@other", project.clone(), false);
    app.resume(&ctx, "@files", project);
    assert_eq!(app.scratch, "@other");
    assert!(app.draft_details.is_empty() && app.drafts.is_empty());
    assert!(!app.admin_selected() && !app.elevation.blocking());
    assert!(new.next().is_none());
}

#[test]
fn a_first_draft_can_only_be_sent_to_an_idle_empty_conversation() {
    for (field, value) in [
        (
            "replay",
            json!([{"event":"user","text":"old message","session":"fresh"}]),
        ),
        ("live_tail", json!([{"event":"turn_start"}])),
        ("attached", json!(false)),
        ("running", json!(true)),
        ("view_only", json!(true)),
        ("recovery_required", json!(true)),
        ("queue", json!([{}])),
        ("pending_gates", json!([{}])),
        ("replay", json!([{"event":"meta","session":"fresh"}])),
    ] {
        let ready = value[0]["event"] == "meta";
        let (ctx, mut app, mut peer) = desktop();
        app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
        app.draft = "first question".into();
        app.submit();
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "new");
        peer.reply(id, &method, Ok(json!({"session":{"session_id":"fresh"}})));
        app.receive(&ctx);
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "attach");
        let mut next = snapshot("fresh", None);
        next["replay"] = json!([]);
        next[field] = value;
        peer.reply(id, &method, Ok(next));
        app.receive(&ctx);
        assert_eq!(app.draft, "first question");
        if ready {
            let mut chat = false;
            while let Some((_, method, params)) = peer.next() {
                if method == "chat" {
                    assert!(!chat);
                    assert_eq!(params["session_id"], "fresh");
                    assert_eq!(params["text"], "first question");
                    chat = true;
                }
            }
            assert!(chat);
        } else {
            assert!(app.session.is_empty() && peer.next().is_none(), "{field}");
        }
    }
}

fn desktop() -> (Context, Desktop, Peer) {
    let (bridge, peer) = pair();
    let ctx = Context::default();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    (ctx, app, peer)
}

fn snapshot(sid: &str, root: Option<&Path>) -> Value {
    json!({
        "session":{"session_id":sid,"folderless":root.is_none(),
            "cwd":root.map_or("",|p|p.to_str().unwrap()),"model":"chosen"},
        "connection_name":"work","attached":true,"running":false,
        "recovery_required":false,"live_tail":[],
        "replay":[{"event":"turn_start","session":sid,"turn_id":"t1","journal_n":1},
                    {"event":"user","session":sid,"text":"original","turn_id":"t1","journal_n":2},
                    {"event":"turn_end","reason":"done","session":sid,"turn_id":"t1","journal_n":3}]
    })
}

fn running_snapshot(sid: &str, root: Option<&Path>) -> Value {
    let mut active = snapshot(sid, root);
    active["running"] = json!(true);
    active["live_tail"] = json!([
        {"event":"turn_start","session":sid,"turn_id":"t2","journal_n":4}
    ]);
    active
}

fn compact_composer(ctx: &Context, app: &mut Desktop, events: Vec<Event>) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(460., 530.))),
            events,
            ..Default::default()
        },
        |ctx| {
            app.title_strip(ctx, false);
            CentralPanel::default()
                .frame(Frame::NONE.inner_margin(Margin {
                    left: 28,
                    right: 28,
                    top: 14,
                    bottom: 24,
                }))
                .show(ctx, |ui| app.workspace(ui));
        },
    )
}

fn enter(modifiers: Modifiers) -> Vec<Event> {
    [true, false]
        .into_iter()
        .map(|pressed| Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .collect()
}

#[test]
fn expanded_draft_restores_enter_and_selection_on_return() {
    use egui::text::{CCursor, CCursorRange};
    let (ctx, mut app, mut peer) = desktop();
    fonts(&ctx);
    app.theme.motion = false;
    app.prefs.ctrl_enter = false;
    let a = snapshot("a", None);
    app.accept_snapshot(&a, None, false);
    app.draft = "first second".into();
    app.editor.toggle();
    compact_composer(&ctx, &mut app, vec![]);
    let id = Id::new(("prompt", &app.session));
    let mut state = TextEdit::load_state(&ctx, id).unwrap();
    state
        .cursor
        .set_char_range(Some(CCursorRange::two(CCursor::new(5), CCursor::new(6))));
    state.store(&ctx, id);

    app.activate_blank("@b", None, false);
    assert!(!app.editor.expanded && app.draft.is_empty());
    app.draft = "other".into();
    compact_composer(&ctx, &mut app, vec![]);
    app.accept_snapshot(&a, None, false);
    compact_composer(&ctx, &mut app, vec![]);
    compact_composer(&ctx, &mut app, enter(Modifiers::NONE));
    assert!(
        peer.next().is_none(),
        "Enter must not send a restored draft"
    );
    assert_eq!(app.draft, "first\nsecond");
    assert_eq!(app.drafts["@b"], "other");
    assert!(app.editor.expanded && app.draft_details.is_empty());

    compact_composer(&ctx, &mut app, enter(Modifiers::COMMAND | Modifiers::CTRL));
    let (_, method, params) = peer.next().unwrap();
    assert_eq!(method, "chat");
    assert_eq!(params["session_id"], "a");
    assert_eq!(params["text"], "first\nsecond");
    assert!(peer.next().is_none());
}

#[test]
fn expanded_draft_tracks_attachment_only_and_explicit_collapse() {
    let (_, mut app, mut peer) = desktop();
    let root = tempfile::tempdir().unwrap();
    let project = Some(root.path().to_owned());
    app.activate_blank("@a", project.clone(), false);
    app.editor.toggle();
    app.attachments.push(attachment_fixture(root.path()));
    app.activate_blank("@b", project.clone(), false);
    assert!(!app.editor.expanded && app.attachments.is_empty());
    app.activate_blank("@a", project.clone(), false);
    assert!(app.editor.expanded && app.draft.is_empty());
    assert_eq!(app.attachments.len(), 1);
    app.editor.toggle();
    app.activate_blank("@b", project.clone(), false);
    app.activate_blank("@a", project.clone(), false);
    assert!(!app.editor.expanded && app.attachments.len() == 1);
    app.attachments.clear();
    app.editor.toggle();
    app.activate_blank("@b", project, false);
    assert!(!app.editor.expanded && app.drafts.is_empty() && app.draft_details.is_empty());
    assert!(peer.next().is_none());
}

#[test]
fn expanded_operator_note_keeps_cancel_visible_and_scoped() {
    use egui::accesskit::{Action, ActionRequest};
    let (ctx, mut app, mut peer) = desktop();
    fonts(&ctx);
    ctx.enable_accesskit();
    app.theme.motion = false;
    let a = snapshot("a", None);
    app.accept_snapshot(&a, None, false);
    app.draft = "Keep this note".into();
    app.arm_override_note("t1".into());
    for expanded in [false, true] {
        if expanded {
            app.editor.toggle();
        }
        let out = compact_composer(&ctx, &mut app, vec![]);
        let text = |label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(line) if line.galley.text() == label => {
                    let r = Rect::from_min_size(line.pos, line.galley.size());
                    assert!(s.clip_rect.contains_rect(r), "{label} clipped");
                    Some(r)
                }
                _ => None,
            })
        };
        let heading = text(tr("Operator note")).expect("operator note visible");
        let cancel = text(tr("Cancel")).expect("cancel visible");
        let first = text("Keep this note").expect("draft visible");
        assert!(heading.right() < cancel.left());
        assert!(heading.bottom().max(cancel.bottom()) < first.top());
        if expanded {
            let tree = out.platform_output.accesskit_update.unwrap();
            let (target, _) = tree
                .nodes
                .into_iter()
                .find(|(_, n)| n.label() == Some(tr("Cancel")))
                .unwrap();
            let mut events = enter(Modifiers::COMMAND | Modifiers::CTRL);
            events.push(Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            }));
            compact_composer(&ctx, &mut app, events);
            assert!(app.pending_override.is_none());
            assert_eq!(app.draft, "Keep this note");
            assert!(peer.next().is_none(), "Cancel must win over Send");
        }
    }

    app.arm_override_note("t1".into());
    assert!(app.pending_override.is_some());
    app.activate_blank("@b", None, false);
    assert!(app.pending_override.is_none() && app.draft.is_empty());
    app.accept_snapshot(&a, None, false);
    assert!(app.pending_override.is_none() && app.editor.expanded);
    assert_eq!(app.draft, "Keep this note");
    assert!(peer.next().is_none());
}

#[test]
fn background_turn_stop_leaves_blank_draft_sendable_and_survives_return() {
    let (ctx, mut app, mut peer) = desktop();
    let root = Some(PathBuf::from("Almanach"));
    let active = running_snapshot("a", root.as_deref());
    app.accept_snapshot(&active, root.clone(), false);
    app.draft = "unsent in a".into();
    app.stop();
    let (stop, method, params) = peer.next().unwrap();
    assert_eq!(method, "interrupt");
    assert_eq!(params["session_id"], "a");
    assert!(!app.ready_to_send());
    app.new_conversation(&ctx);
    assert_eq!(peer.next().unwrap().1, "library");
    app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
    app.draft = "new question".into();
    assert!(app.session.is_empty() && app.ready_to_send());
    app.submit();
    let (new, method, _) = peer.next().unwrap();
    assert_eq!(method, "new");
    peer.reply(new, "new", Err("test rejection".into()));
    peer.reply(
        stop,
        "interrupt",
        Ok(json!({
            "accepted":true,"session_id":"a","delivery":"accepted","interrupted":true
        })),
    );
    app.receive(&ctx);
    assert_eq!(app.draft, "new question");
    let blank = app.scratch.clone();

    app.resume(&ctx, "a", root);
    let (attach, method, _) = peer.next().unwrap();
    assert_eq!(method, "attach");
    peer.reply(attach, "attach", Ok(active));
    app.receive(&ctx);
    assert_eq!(app.draft, "unsent in a");
    assert_eq!(app.drafts[&blank], "new question");
    assert!(app.stopping() && !app.ready_to_send());
    app.stop();
    assert!(peer.next().is_none());
    peer.push(Notice::Frame(json!({
        "event":"turn_end","session":"a","turn_id":"t2","reason":"interrupted"
    })));
    app.receive(&ctx);
    assert!(app.ready_to_send() && !app.stopping() && !app.library.has_running());
    assert_eq!(app.draft, "unsent in a");
}

#[test]
fn background_turn_stop_between_acceptance_and_start_waits_for_the_right_turn() {
    let (ctx, mut app, mut peer) = desktop();
    app.accept_snapshot(&snapshot("a", None), None, false);
    app.draft = "first question".into();
    app.submit();
    let (chat, method, _) = peer.next().unwrap();
    assert_eq!(method, "chat");
    peer.reply(
        chat,
        "chat",
        Ok(json!({
            "accepted":true,"session_id":"a","delivery":"accepted",
            "accepted_event_n":5,"accepted_event_id":"e_journal_a_5"
        })),
    );
    app.receive(&ctx);
    assert_eq!(peer.next().unwrap().1, "library");
    app.stop();
    let (stop, _, _) = peer.next().unwrap();
    app.draft = "follow-up".into();
    peer.push(Notice::Frame(
        json!({"event":"turn_start","session":"a","turn_id":"t2"}),
    ));
    app.receive(&ctx);
    assert!(app.stopping() && !app.ready_to_send());

    // The actor already finished, but its terminal frame was lost.
    peer.reply(
        stop,
        "interrupt",
        Ok(json!({
            "accepted":true,"session_id":"a","delivery":"idle","interrupted":false
        })),
    );
    app.receive(&ctx);
    let (attach, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], "a");
    let mut done = running_snapshot("a", None);
    done["running"] = json!(false);
    done["live_tail"].as_array_mut().unwrap().extend([
        json!({"event":"user","session":"a","turn_id":"t2","text":"first question","journal_n":5}),
        json!({"event":"turn_end","session":"a","turn_id":"t2","reason":"done","journal_n":6}),
    ]);
    peer.reply(attach, "attach", Ok(done));
    app.receive(&ctx);
    assert!(app.ready_to_send() && !app.stopping() && peer.next().is_none());
    assert_eq!(app.draft, "follow-up");
}

#[test]
fn background_turn_late_interrupt_cannot_unlock_another_chat_or_newer_turn() {
    let (ctx, mut app, mut peer) = desktop();
    app.accept_snapshot(&running_snapshot("a", None), None, false);
    app.draft = "keep a".into();
    app.stop();
    let (old, _, _) = peer.next().unwrap();
    app.resume(&ctx, "b", None);
    let (attach, method, _) = peer.next().unwrap();
    assert_eq!(method, "attach");
    peer.reply(attach, "attach", Ok(running_snapshot("b", None)));
    app.receive(&ctx);
    assert_eq!(peer.next().unwrap().1, "library");
    app.draft = "keep b".into();
    assert!(app.ready_to_send());
    app.stop();
    let (current, method, params) = peer.next().unwrap();
    assert_eq!(method, "interrupt");
    assert_eq!(params["session_id"], "b");
    peer.reply(old, "interrupt", Err("late rejection for a".into()));
    peer.push(Notice::Frame(json!({
        "event":"turn_end","session":"a","turn_id":"t2","reason":"interrupted"
    })));
    app.receive(&ctx);
    assert!(app.error.is_empty() && app.stopping() && !app.ready_to_send());
    assert_eq!(app.drafts["a"], "keep a");
    assert_eq!(app.draft, "keep b");

    // A new turn overtakes the old receipt on the same connection.
    peer.push(Notice::Frame(
        json!({"event":"turn_start","session":"b","turn_id":"t3"}),
    ));
    app.receive(&ctx);
    assert!(app.ready_to_send());
    app.stop();
    let (next, _, _) = peer.next().unwrap();
    peer.reply(current, "interrupt", Err("late rejection for t2".into()));
    peer.push(Notice::Frame(json!({
        "event":"turn_end","session":"b","turn_id":"t2","reason":"interrupted"
    })));
    app.receive(&ctx);
    app.submit();
    assert!(peer.next().is_none() && app.stopping() && app.error.is_empty());
    peer.reply(next, "interrupt", Err("current rejection".into()));
    app.receive(&ctx);
    assert_eq!(app.error, "current rejection");
    app.submit();
    let (_, method, params) = peer.next().unwrap();
    assert_eq!(method, "queue");
    assert_eq!(params["session_id"], "b");
    assert_eq!(params["text"], "keep b");
}

fn candidate(app: &mut Desktop, root: &Path) -> Peer {
    app.session = "source".into();
    app.draft = "unsubmitted question".into();
    app.conversation.attach(&snapshot("source", None));
    app.propose_folder(root.to_owned());
    assert!(app.panel == Some(Panel::Grant));
    let plan = app.scope.proposal.take().unwrap();
    let (bridge, peer) = pair();
    app.panel = None;
    app.scope.pending = Some(Pending {
        admin: None,
        confirmed_stops: HashSet::new(),
        bridge,
        plan,
        stage: Stage::Starting,
    });
    peer
}

fn admin_snapshot(sid: &str, root: &Path, elevated: bool) -> Value {
    let mut next = snapshot(sid, Some(root));
    next["permissions"] = json!({"session_id":sid, "administrator":elevated,
        "mode": if elevated {"full_access"} else {"auto"}, "override":"default"});
    next["pending_gates"] = json!([]);
    next["queue"] = json!([]);
    next
}

fn stage_admin(app: &mut Desktop, ctx: &Context, change: AdminChange, reply: Value) -> Peer {
    let (bridge, mut peer) = pair();
    app.scope.pending = Some(Pending {
        admin: Some(change),
        confirmed_stops: HashSet::new(),
        bridge,
        stage: Stage::Starting,
        plan: Proposal {
            root: app.project.clone(),
            destination: Destination::Resume(app.session.clone()),
            back: None,
        },
    });
    peer.push(Notice::Ready);
    app.poll_scope(ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], app.session);
    peer.reply(id, "attach", Ok(reply));
    app.poll_scope(ctx);
    peer
}

#[test]
fn pending_report_survives_reload_but_cannot_open_from_another_chat() {
    let (ctx, mut app, mut peer) = desktop();
    design::fonts(&ctx);
    let failed = |sid| {
        let mut reply = snapshot(sid, None);
        reply["replay"][2]["reason"] = json!("error");
        reply
    };
    app.accept_snapshot(&failed("a"), None, false);
    app.draft = "keep in a".into();
    assert!(app.conversation.reportable());
    app.request_report();
    let (old, method, params) = peer.next().unwrap();
    assert_eq!(method, report::METHOD);
    assert_eq!(params["session_id"], "a");

    app.resume(&ctx, "b", None);
    let (attach, method, _) = peer.next().unwrap();
    assert_eq!(method, "attach");
    peer.reply(attach, "attach", Ok(failed("b")));
    peer.reply(
        old,
        report::METHOD,
        Ok(json!({"issue_url":"https://example.test/old"})),
    );
    let out = ctx.run(RawInput::default(), |ctx| app.receive(ctx));
    assert!(out.platform_output.commands.is_empty());
    assert_eq!(app.session, "b");
    assert_eq!(app.drafts["a"], "keep in a");
    assert!(app.conversation.reportable() && !app.conversation.report_pending());
    assert_eq!(peer.next().unwrap().1, "library");
    app.request_report();
    let (current, method, params) = peer.next().unwrap();
    assert_eq!(method, report::METHOD);
    assert_eq!(params["session_id"], "b");

    app.attach("b");
    let (reload, method, _) = peer.next().unwrap();
    assert_eq!(method, "attach");
    peer.reply(reload, "attach", Ok(failed("b")));
    app.receive(&ctx);
    assert!(app.conversation.report_pending());
    app.request_report();
    assert!(peer.next().is_none());
    peer.reply(
        current,
        report::METHOD,
        Ok(json!({"issue_url":"https://example.test/current"})),
    );
    let out = ctx.run(RawInput::default(), |ctx| app.receive(ctx));
    assert!(matches!(
        out.platform_output.commands.as_slice(),
        [OutputCommand::OpenUrl(open)] if open.url == "https://example.test/current"
    ));
    assert!(!app.conversation.report_pending());
}

#[test]
fn pending_report_expires_when_admin_replaces_the_worker_for_the_same_chat() {
    let (ctx, mut app, mut original) = desktop();
    let root = Path::new("Project");
    let failed = |admin| {
        let mut reply = admin_snapshot("selected", root, admin);
        reply["replay"][2]["reason"] = json!("error");
        reply
    };
    app.accept_snapshot(&failed(false), Some(root.to_owned()), false);
    app.request_report();
    assert_eq!(original.next().unwrap().1, report::METHOD);
    assert!(app.conversation.report_pending());

    // The retired connection will never deliver its answer.
    let mut next = stage_admin(&mut app, &ctx, AdminChange::Enter(None), failed(true));
    assert!(app.admin_active() && app.conversation.reportable());
    assert!(!app.conversation.report_pending());
    app.request_report();
    let (_, _, params) = std::iter::from_fn(|| next.next())
        .find(|(_, method, _)| method == report::METHOD)
        .expect("the replacement worker can prepare its own report");
    assert_eq!(params["session_id"], "selected");
}

#[test]
fn admin_handoff_requires_verified_idle_session_and_preserves_a_working_bridge() {
    let (ctx, mut app, mut original) = desktop();
    let root = tempfile::tempdir().unwrap();
    let folder = root.path();
    app.accept_snapshot(
        &admin_snapshot("selected", folder, false),
        Some(folder.to_owned()),
        false,
    );
    app.draft = "keep this".into();
    let good = admin_snapshot("selected", folder, true);
    for (field, bad) in [
        ("/permissions/session_id", json!("elsewhere")),
        ("/permissions/administrator", json!(false)),
        ("/permissions/mode", json!("auto")),
        ("/session/session_id", json!("another")),
        ("/running", json!(true)),
        ("/recovery_required", json!(true)),
        ("/pending_gates", json!([{}])),
        ("/pending_gates", Value::Null),
        ("/queue", json!({})),
        ("/queue", json!([{"state":"queued"}])),
        ("/queue", json!([{"state":"injecting"}])),
        ("/queue", json!([{"state":"unknown"}])),
    ] {
        let mut reply = good.clone();
        *reply.pointer_mut(field).unwrap() = bad;
        let _ = stage_admin(&mut app, &ctx, AdminChange::Enter(None), reply);
        assert!(!app.admin_active() && !app.elevation.paired(), "{field}");
        assert_eq!(app.draft, "keep this");
        let probe = app.request("ping", json!({})).unwrap();
        assert!(std::iter::from_fn(|| original.next())
            .any(|(id, method, _)| id == probe && method == "ping"));
    }
    let mut reply = good;
    reply["queue"] = json!([{"state":"injected"},{"state":"promoted"},{"state":"expired"},{"state":"cancelled"}]);
    let mut elevated = stage_admin(&mut app, &ctx, AdminChange::Enter(None), reply);
    assert!(app.admin_active());
    assert_eq!(app.draft, "keep this");
    assert!(std::iter::from_fn(|| elevated.next()).all(|(_, method, _)| method != "chat"));
    let mut normal = stage_admin(
        &mut app,
        &ctx,
        AdminChange::Leave(permissions::PermissionMode::Ask),
        admin_snapshot("selected", folder, false),
    );
    assert!(!app.admin_active() && !app.elevation.paired());
    assert_eq!(app.draft, "keep this");
    let (_, _, mode) = std::iter::from_fn(|| normal.next())
        .find(|(_, method, _)| method == "set_session_permissions")
        .unwrap();
    assert_eq!(mode["mode"], "ask");
}

#[test]
fn queued_message_stops_an_admin_change_before_another_daemon_starts() {
    let queued = tr("Remove the queued message before changing access.");
    // The folder does not exist, so even a missing check cannot reach
    // the Windows prompt from this test.
    let root = Path::new("missing-project");
    for entering in [true, false] {
        let (ctx, mut app, mut peer) = desktop();
        app.elevation = elevation::State::standard_windows_fixture();
        let mut state = admin_snapshot("selected", root, !entering);
        state["queue"] = json!([{"qid":"q","text":"later","state":"queued"}]);
        app.accept_snapshot(&state, Some(root.to_owned()), false);
        app.draft = "keep this".into();
        if entering {
            app.begin_admin_change(&ctx, AdminChange::Enter(None));
        } else {
            app.elevation.bind("selected");
            app.leave_admin(permissions::PermissionMode::Ask, &ctx);
        }
        assert!(app.scope.pending.is_none(), "entering={entering}");
        assert_eq!(app.error, queued);
        assert_eq!(app.admin_active(), !entering);
        assert_eq!(app.draft, "keep this");
        assert!(peer.next().is_none());

        // A follow-up that already failed is only a card to restore.
        app.conversation.queue.update(&json!({"queue":[{
            "qid":"q","text":"later","state":"expired",
            "reason":"promote_failed","origin_session":"selected"
        }]}));
        assert_eq!(app.admin_change_blocker(), None);
    }
}

#[test]
fn admin_on_send_names_the_other_reply_before_creating_a_session() {
    let (ctx, mut app, mut peer) = desktop();
    app.elevation = elevation::State::standard_windows_fixture();
    app.prefs.admin_for_new_chats = true;
    app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
    app.project = Some(PathBuf::from("missing-project"));
    app.refresh_sessions();
    let (id, method, _) = peer.next().unwrap();
    peer.reply(
        id,
        &method,
        Ok(json!({
            "snapshot":"one","total":1,"next_offset":null,
            "sessions":[{"session_id":"a","title":"Budget review","cwd":"missing-project",
                         "running":true}]
        })),
    );
    app.receive(&ctx);
    app.draft = "first question".into();
    assert!(app.admin_selected() && app.ready_to_send());
    let busy = tr("Wait for the reply in “{}” to finish before changing access.");
    for session in ["", "existing"] {
        app.session = session.into();
        app.elevation.on_send = Some(true);
        app.conversation
            .attach(&json!({"session":{"session_id":session}}));
        app.error.clear();
        app.submit();
        assert!(peer.next().is_none(), "session={session}");
        assert_eq!(app.error, busy.replace("{}", "Budget review"));
        assert!(!app.elevation.blocking() && app.opening.is_none());
        assert_eq!(app.draft, "first question");
    }
    assert!(preferences::locale::french(
        "Wait for the reply in “{}” to finish before changing access."
    )
    .contains("« {} »"));

    app.session.clear();
    app.library.set_running("a", false);
    app.submit();
    assert_eq!(peer.next().unwrap().1, "new");
}

#[test]
fn refused_default_is_asked_again_of_the_next_daemon_before_sending() {
    let (ctx, mut app, mut old) = desktop();
    app.sync_global_permissions();
    let (id, method, _) = old.next().unwrap();
    old.reply(id, &method, Err("permission sync denied".into()));
    app.receive(&ctx);
    app.draft = "keep this".into();
    let (bridge, mut peer) = pair();
    app.scope.pending = Some(Pending {
        admin: None,
        confirmed_stops: HashSet::new(),
        bridge,
        plan: Proposal {
            root: Some(PathBuf::from("chosen")),
            destination: Destination::Blank { carry: true },
            back: None,
        },
        stage: Stage::Starting,
    });
    peer.push(Notice::Ready);
    app.poll_scope(&ctx);
    assert_eq!(app.draft, "keep this");
    let (id, method, params) = std::iter::from_fn(|| peer.next())
        .find(|(_, method, _)| method == "permissions")
        .expect("the new daemon confirms the default");
    assert_eq!(params["scope"], "global");
    assert!(!app.ready_to_send());
    peer.reply(id, &method, Ok(json!({"scope":"global","mode":"auto"})));
    app.receive(&ctx);
    assert!(app.ready_to_send());
}

#[test]
fn admin_branch_switches_only_after_the_normal_worker_attaches_the_child() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path();
    let (ctx, mut app, mut original) = desktop();
    let mut peer = stage_branch(&ctx, &mut app, folder);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params, json!({"session_id":"source"}));
    peer.reply(id, &method, Ok(admin_snapshot("source", folder, false)));
    app.poll_scope(&ctx);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "fork_at_turn");
    assert_eq!(
        params,
        json!({"session_id":"source","turn_id":"t1","boundary":"after"})
    );
    peer.reply(
        id,
        &method,
        Ok(json!({"source_session_id":"source","session_id":"child"})),
    );
    app.poll_scope(&ctx);
    assert!(app.admin_active() && app.locked());
    assert_eq!(app.session, "source");
    assert_eq!(app.draft, "keep this");
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params, json!({"session_id":"child"}));
    peer.reply(id, &method, Ok(admin_snapshot("child", folder, false)));
    app.poll_scope(&ctx);
    assert_eq!(app.session, "child");
    assert_eq!(app.project.as_deref(), Some(folder));
    assert!(app.draft.is_empty() && !app.elevation.paired());
    assert_eq!(app.drafts["source"], "keep this");
    assert!(original.next().is_none());
    assert!(std::iter::from_fn(|| peer.next())
        .all(|(_, method, _)| matches!(method.as_str(), "settings" | "capabilities" | "library")));
}

fn stage_branch(ctx: &Context, app: &mut Desktop, root: &Path) -> Peer {
    app.accept_snapshot(
        &admin_snapshot("source", root, true),
        Some(root.to_owned()),
        false,
    );
    app.elevation.bind("source");
    app.draft = "keep this".into();
    let (bridge, peer) = pair();
    app.scope.pending = Some(Pending {
        plan: app.branch_plan("t1".into()).unwrap(),
        confirmed_stops: HashSet::new(),
        bridge,
        stage: Stage::Starting,
        admin: None,
    });
    peer.push(Notice::Ready);
    app.poll_scope(ctx);
    peer
}

#[test]
fn failed_admin_branch_keeps_the_source_draft_and_connection_without_retrying() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path();
    for case in [
        "busy", "elevated", "project", "lost", "source", "child", "changed",
    ] {
        let (ctx, mut app, mut original) = desktop();
        let mut peer = stage_branch(&ctx, &mut app, folder);
        let (id, method, _) = peer.next().unwrap();
        let mut source = admin_snapshot("source", folder, case == "elevated");
        if case == "busy" {
            source["running"] = json!(true);
        } else if case == "project" {
            source["session"]["cwd"] = json!("elsewhere");
        }
        peer.reply(id, &method, Ok(source));
        app.poll_scope(&ctx);
        if !matches!(case, "busy" | "elevated" | "project") {
            let (id, method, _) = peer.next().unwrap();
            assert_eq!(method, "fork_at_turn");
            if case == "lost" {
                peer.push(Notice::Offline("lost reply".into()));
            } else {
                let source = if case == "source" { "wrong" } else { "source" };
                peer.reply(
                    id,
                    &method,
                    Ok(json!({"source_session_id":source,"session_id":"child"})),
                );
            }
            app.poll_scope(&ctx);
        }
        if matches!(case, "child" | "changed") {
            let (id, method, _) = peer.next().unwrap();
            if case == "changed" {
                app.conversation
                    .frame(&json!({"event":"turn_start","session":"source","turn_id":"t2"}));
            }
            peer.reply(
                id,
                &method,
                Ok(admin_snapshot("child", folder, case == "child")),
            );
            app.poll_scope(&ctx);
        }
        assert!(peer.next().is_none(), "{case}");
        assert!(app.admin_active() && app.scope.pending.is_none(), "{case}");
        assert_eq!(app.session, "source");
        assert_eq!(app.draft, "keep this");
        assert!(!app.error.is_empty(), "{case}");
        let probe = app.request("ping", json!({})).unwrap();
        assert!(std::iter::from_fn(|| original.next())
            .any(|(id, method, _)| id == probe && method == "ping"));
    }
}

#[test]
fn admin_authorized_first_send_requires_the_same_draft_and_empty_history() {
    for (changed, existing) in [(true, false), (false, true), (false, false)] {
        let (ctx, mut app, _original) = desktop();
        let root = tempfile::tempdir().unwrap();
        let mut next = admin_snapshot("fresh", root.path(), true);
        let mut normal = admin_snapshot("fresh", root.path(), false);
        normal["replay"] = json!([]);
        app.accept_snapshot(&normal, Some(root.path().to_owned()), false);
        app.draft = "reviewed text".into();
        let request = AdminChange::Enter(Some(app.permission_draft()));
        if changed {
            app.draft = "edited".into();
        }
        if !existing {
            next["replay"] = json!([]);
        }
        let mut peer = stage_admin(&mut app, &ctx, request, next);
        let chats = std::iter::from_fn(|| peer.next())
            .filter(|(_, name, _)| name == "chat")
            .collect::<Vec<_>>();
        assert_eq!(app.admin_active(), !existing);
        assert_eq!(chats.len(), usize::from(!changed && !existing));
        if let Some((_, _, params)) = chats.first() {
            assert_eq!(params["session_id"], "fresh");
            assert_eq!(params["text"], "reviewed text");
        }
    }
}

#[test]
fn workspace_tools_follow_the_daemon_across_drafts_attachments_and_switches() {
    let (ctx, mut app, mut peer) = desktop();
    let root = tempfile::tempdir().unwrap();
    let project = Some(root.path().to_owned());
    app.project = project.clone();
    app.elevation = elevation::State::standard_windows_fixture();
    app.prefs.admin_for_new_chats = true;
    app.accounts.info = json!({
        "default_available":true,"default_model":"fixture","default_workspace_tools":false
    });
    assert!(app.text_only_connection());
    assert!(!app.admin_available() && !app.admin_selected());

    // The attach response must stand alone, even before status arrives.
    app.accounts.info = json!({});
    let mut snap = snapshot("work", Some(root.path()));
    snap["connection_name"] = json!("Default");
    snap["connection_workspace_tools"] = json!(false);
    app.accept_snapshot(&snap, project.clone(), false);
    assert!(!app.admin_available());
    assert_eq!(
        app.folder_capability().0,
        tr("This connection cannot use file tools or run commands.")
    );
    app.accounts.info["default_workspace_tools"] = json!(false);
    app.draft = "keep this".into();
    app.attachments = vec![attachment_fixture(root.path())];
    assert!(app.settings(json!({"op":"start","provider":"openai","model":"fixture"})));
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(params["op"], "switch_model");
    peer.reply(
        id,
        &method,
        Ok(json!({
            "accepted":true,"session_id":"work","model":"fixture",
            "connection_name":"OpenAI API","connection_workspace_tools":true
        })),
    );
    app.receive(&ctx);
    assert!(app.admin_available() && !app.text_only_connection());
    assert_eq!(app.draft, "keep this");
    assert_eq!(app.attachments.len(), 1);
    app.activate_blank(&scratch_id(), project, false);
    assert!(!app.admin_available() && app.text_only_connection());
}

#[test]
fn file_access_explanations_follow_the_connection_and_reported_tools() {
    let (_, mut app, _) = desktop();
    app.project = Some(PathBuf::from("Almanach"));
    app.model = "Gemini API (text)".into();
    app.tools = vec!["read".into(), "edit".into()];
    // A default change invalidates the report before the tool list is replaced.
    assert_eq!(app.folder_capability().0, tr("Checking access with Kepik…"));
    assert!(app.folder_capability().1.is_empty());
    app.capabilities_report = Some(json!({"effects_posture":"project"}));
    assert!(!app.text_only_connection());
    assert_eq!(
        app.folder_capability().0,
        tr("Kepik can read and change files inside this folder without asking for each edit.")
    );
    assert_eq!(app.folder_capability().1, app.tools.as_slice());
    app.set_session_permission_mode(permissions::PermissionMode::FullAccess);
    assert_eq!(app.folder_capability().0, tr("Full access"));
    assert!(app.folder_capability().1.is_empty());
    app.route = "Gemini API (text)".into();
    assert_eq!(
        app.folder_capability().0,
        tr("This connection cannot use file tools or run commands.")
    );
    assert!(app.folder_capability().1.is_empty());
    app.route = "Default".into();
    app.tools.pop();
    assert_eq!(
        app.folder_capability().0,
        tr("File editing is unavailable.")
    );
}

#[test]
fn file_access_explanations_use_the_attached_chat_not_default_tools() {
    let (_, mut app, _) = desktop();
    let root = PathBuf::from("Almanach");
    let ask = tr("Ask before changing project files. Commands are off.");
    let auto =
        tr("Kepik can read and change files inside this folder without asking for each edit.");
    let full = tr("Kepik can read and change files in other local folders.");
    for (posture, mode, choice, expected) in [
        ("machine", "ask", "ask", ask),
        ("machine", "auto", "auto", auto),
        ("project", "full_access", "full_access", full),
        ("staged", "ask", "default", ask),
        ("machine", "full_access", "default", full),
    ] {
        let mut snap = snapshot("work", Some(&root));
        snap["permissions"] = json!({"session_id":"work","mode":mode,"override":choice});
        app.accept_snapshot(&snap, Some(root.clone()), false);
        app.capabilities_report = Some(json!({"effects_posture":posture}));
        app.tools = vec!["read".into(), "edit".into()];
        if posture != "staged" {
            app.tools.push("exec".into());
        }
        let (summary, tools) = app.folder_capability();
        assert_eq!(summary, expected, "{posture} with {choice}");
        if choice == "default" {
            assert_eq!(tools, app.tools.as_slice());
        } else {
            assert!(tools.is_empty(), "{posture} with {choice}");
        }
    }
}

#[test]
fn file_access_explanations_wait_for_matching_permission_acknowledgements() {
    use crate::permissions::PermissionMode;
    let (_, mut app, mut peer) = desktop();
    let root = PathBuf::from("Almanach");
    let mut snap = snapshot("work", Some(&root));
    snap["permissions"] = json!({"session_id":"work","mode":"auto","override":"default"});
    app.accept_snapshot(&snap, Some(root), false);
    app.capabilities_report = Some(json!({"effects_posture":"project"}));
    app.tools = vec!["read".into(), "edit".into(), "exec".into()];
    app.set_session_permission_mode(PermissionMode::FullAccess);
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "set_session_permissions");
    assert_eq!(params["session_id"], "work");
    assert_eq!(app.folder_capability().0, tr("Checking access with Kepik…"));
    assert!(app.folder_capability().1.is_empty());
    app.permissions_reply(
        id,
        Ok(json!({"session_id":"other","mode":"full_access","override":"full_access"})),
    );
    assert_eq!(
        app.folder_capability().0,
        tr("Kepik could not confirm this access mode. Check permissions before sending.")
    );
    assert!(app.folder_capability().1.is_empty());
    app.set_session_permission_mode(PermissionMode::FullAccess);
    let (id, _, _) = peer.next().unwrap();
    app.permissions_reply(
        id,
        Ok(json!({"session_id":"work","mode":"full_access","override":"full_access"})),
    );
    assert_eq!(
        app.folder_capability().0,
        tr("Kepik can read and change files in other local folders.")
    );
    assert!(app.folder_capability().1.is_empty());
    app.tools = vec!["read".into()];
    app.capabilities_report = Some(json!({"effects_posture":"off"}));
    assert_eq!(
        app.folder_capability().0,
        tr("File editing is unavailable.")
    );
    assert_eq!(app.folder_capability().1, app.tools.as_slice());
}

#[test]
fn attachment_cards_follow_workspace_access_without_blocking_delivery() {
    let (ctx, mut app, mut peer) = desktop();
    fonts(&ctx);
    ctx.enable_accesskit();
    app.theme.motion = false;
    let root = tempfile::tempdir().unwrap();
    let file = attachment_fixture(root.path());
    let rel = "attachments-abcdef1234/2/reports";
    std::fs::create_dir_all(root.path().join(rel)).unwrap();
    let folder = attachments::from_imported_path(root.path(), rel.into()).unwrap();
    let image = attachments::from_wire_json(
        None,
        &json!({"relative_path":"attachments-abcdef1234/3/photo.png"}),
    )
    .unwrap();
    let mut snap = snapshot("work", Some(root.path()));
    app.accept_snapshot(&snap, Some(root.path().to_owned()), false);
    app.draft = "Compare".into();
    for (item, caption, detail) in [
        (
            &file,
            "No file tools",
            "This connection cannot open the file. The message may include a text excerpt.",
        ),
        (
            &folder,
            "Path only",
            "This connection receives the folder path but cannot browse its contents.",
        ),
        (&image, "", ""),
    ] {
        app.attachments = vec![item.clone()];
        for (route, limited) in [
            ("Default", false),
            ("Gemini API (text)", true),
            ("work", false),
        ] {
            snap["connection_name"] = json!(route);
            app.accept_snapshot(&snap, Some(root.path().to_owned()), false);
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(460., 530.))),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| app.workspace(ui));
                },
            );
            let visible = limited && !item.is_image;
            let hint = out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(line)
                    if [tr("Path only"), tr("No file tools")].contains(&line.galley.text()) =>
                {
                    assert!(s
                        .clip_rect
                        .contains_rect(Rect::from_min_size(line.pos, line.galley.size())));
                    Some(line.galley.text())
                }
                _ => None,
            });
            assert_eq!(hint, visible.then(|| tr(caption)));
            let tree = out.platform_output.accesskit_update.as_ref().unwrap();
            let card = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(item.name.as_str()))
                .expect("attachment preview");
            assert_eq!(card.1.description(), visible.then(|| tr(detail)));
            if visible {
                assert_ne!(preferences::locale::french(caption), caption);
                assert_ne!(preferences::locale::french(detail), detail);
            }
            assert_eq!(app.attachments, std::slice::from_ref(item));
            assert_eq!(app.draft, "Compare");
        }
    }

    snap["connection_name"] = json!("Gemini API (text)");
    app.accept_snapshot(&snap, Some(root.path().to_owned()), false);
    app.attachments = vec![file, folder];
    app.submit();
    let (_, method, params) = peer.next().unwrap();
    assert_eq!(method, "chat");
    assert_eq!(params["text"], "Compare");
    assert_eq!(params["attachments"][0]["name"], "notes.txt");
    assert_eq!(params["attachments"][1]["relative_path"], rel);
}

#[test]
fn only_an_explicit_directory_can_grant_access_on_launch() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-directory");
    std::fs::write(&file, b"fixture").unwrap();
    assert!(initial_project(None).is_none());
    assert!(initial_project(Some("".into())).is_none());
    assert!(initial_project(Some(file.into())).is_none());
    assert!(initial_project(Some(dir.path().join("missing").into())).is_none());
    assert_eq!(
        initial_project(Some(dir.path().into())),
        Some(dir.path().canonicalize().unwrap())
    );
}

#[test]
fn folder_switch_confirms_only_visible_background_work_and_rechecks_at_handoff() {
    use egui::accesskit::{Action, ActionRequest, NodeId, Role};

    let old = tempfile::tempdir().unwrap();
    let new = tempfile::tempdir().unwrap();
    let root = old.path().canonicalize().unwrap();
    let next = new.path().canonicalize().unwrap();
    let warning = tr("Changing folders will stop replies in other conversations.");
    let stop = tr("Stop and switch");
    for outcome in ["running", "finished", "changed"] {
        let (ctx, mut app, mut original) = desktop();
        design::fonts(&ctx);
        ctx.enable_accesskit();
        app.theme.motion = false;
        app.accept_snapshot(&snapshot("b", Some(&root)), Some(root.clone()), false);
        app.draft = "keep me".into();
        app.library.set_running("a", true);
        app.propose_folder(next.clone());
        assert!(app.panel == Some(Panel::Grant));
        let frame = |app: &mut Desktop, click: Option<NodeId>| {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(310., 296.))),
                ..Default::default()
            };
            if let Some(target) = click {
                input
                    .events
                    .push(Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Click,
                        target,
                        data: None,
                    }));
            }
            let mut choice = None;
            let output = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    if let Some(result) = app.folder_choice(ui, 280.) {
                        choice = Some(result);
                    }
                });
            });
            (output.platform_output.accesskit_update.unwrap(), choice)
        };
        let (tree, _) = frame(&mut app, None);
        let (cancel, _) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(tr("Cancel")))
            .unwrap();
        let (_, choice) = frame(&mut app, Some(*cancel));
        assert!(choice.is_none() && app.scope.proposal.is_none());
        assert!(app.library.is_running("a") && original.next().is_none());
        assert_eq!(app.draft, "keep me");

        app.propose_folder(next.clone());
        app.library.set_running("a", false);
        let (idle, _) = frame(&mut app, None);
        assert!(idle
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(tr("Switch folders"))));
        assert!(!idle.nodes.iter().any(|(_, n)| n.value() == Some(warning)));
        app.library.set_running("a", true);
        let (tree, _) = frame(&mut app, None);
        let notice = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Label && n.value() == Some(warning))
            .and_then(|(_, n)| n.bounds())
            .expect("warning outside scrolling folder details");
        let (target, button) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(stop))
            .unwrap();
        let button = button.bounds().unwrap();
        assert!(
            notice.y1 <= button.y0 && button.y1 <= 296.,
            "{notice:?} {button:?}"
        );
        let (_, choice) = frame(&mut app, Some(*target));
        let (plan, confirmed_stops) = choice.expect("stop and switch");
        assert_eq!(confirmed_stops, HashSet::from(["a".to_owned()]));
        let (bridge, mut candidate) = pair();
        app.panel = None;
        app.scope.pending = Some(Pending {
            bridge,
            plan,
            confirmed_stops,
            stage: Stage::Starting,
            admin: None,
        });
        if outcome != "running" {
            app.library.set_running("a", false);
        }
        if outcome == "changed" {
            app.library.set_running("different", true);
        }
        candidate.push(Notice::Ready);
        app.poll_scope(&ctx);
        assert!(app.scope.pending.is_none());
        if outcome == "changed" {
            assert_eq!(app.project.as_ref(), Some(&root));
            assert_eq!(app.draft, "keep me");
            assert!(app.library.is_running("different") && !app.error.is_empty());
            assert!(candidate.next().is_none());
            assert_eq!(original.next().unwrap().1, "library");
        } else {
            assert_eq!(app.project.as_ref(), Some(&next));
            assert_eq!(app.drafts["b"], "keep me");
            assert!(!app.library.has_running() && app.error.is_empty());
            assert_eq!(candidate.next().unwrap().1, "settings");
        }
    }
}

#[test]
fn a_proposal_or_cancel_does_not_change_authority_or_send_a_draft() {
    let (ctx, mut app, mut peer) = desktop();
    let dir = tempfile::tempdir().unwrap();
    app.draft = "question".into();
    app.propose_folder(dir.path().to_owned());
    assert!(app.panel == Some(Panel::Grant));
    assert!(app.scope.pending.is_none());
    app.cancel_grant();
    app.poll_scope(&ctx);
    assert!(app.scope.proposal.is_none());
    assert!(app.panel.is_none() && app.project.is_none());
    assert!(peer.next().is_none());
    assert_eq!(app.draft, "question");
}

#[test]
fn every_blank_draft_can_be_resumed_without_crossing_projects() {
    let (_, mut app, _peer) = desktop();
    let project = PathBuf::from("first");
    let a = app.scratch.clone();
    app.draft = "question".into();
    app.activate_blank("", Some(project.clone()), false);
    let b = app.scratch.clone();
    app.draft = "first folder draft".into();
    app.activate_blank("", Some(project.clone()), false);
    let c = app.scratch.clone();
    app.draft = "second folder draft".into();
    app.activate_blank(&a, None, false);
    assert_eq!(app.draft, "question");
    assert_eq!(app.drafts.len(), 2);
    assert_eq!(app.draft_scopes[&b], Some(project.clone()));
    assert_eq!(app.draft_scopes[&c], Some(project.clone()));
    app.activate_blank(&b, Some(project), false);
    assert_eq!(app.draft, "first folder draft");
    assert_eq!(app.drafts[&a], "question");
    assert_eq!(app.drafts[&c], "second folder draft");
    assert!(app.session.is_empty());
}

#[test]
fn identity_and_exact_root_are_required_for_an_attach() {
    let path = Path::new("root");
    let project = snapshot("a", Some(path));
    let chat = snapshot("a", None);
    assert!(valid_snapshot(&project, Some("a"), Some(path)));
    assert!(valid_snapshot(&chat, Some("a"), None));
    assert!(!valid_snapshot(&project, Some("a"), None));
    assert!(!valid_snapshot(
        &project,
        Some("a"),
        Some(Path::new("sibling"))
    ));
    assert!(!valid_snapshot(&chat, Some("b"), None));
    assert!(!valid_snapshot(&chat, None, None));
    let mut wrong = chat;
    wrong["session"]["folderless"] = json!(false);
    assert!(!valid_snapshot(&wrong, Some("a"), None));
    wrong["session"]["folderless"] = json!(true);
    wrong["session"]["cwd"] = json!("fake");
    assert!(!valid_snapshot(&wrong, Some("a"), None));
}

#[test]
fn prepared_scope_keeps_source_until_authenticated_snapshot_and_never_resends() {
    let (ctx, mut app, mut original) = desktop();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut peer = candidate(&mut app, &root);
    peer.push(Notice::Ready);
    app.poll_scope(&ctx);
    let (fork, method, body) = peer.next().unwrap();
    assert_eq!(method, "continue_in_project");
    assert_eq!(body, json!({"session_id":"source"}));
    assert!(app.locked() && app.project.is_none());
    app.submit();
    assert!(original.next().is_none());
    peer.reply(
        fork,
        &method,
        Ok(json!({"source_session_id":"source","session_id":"child"})),
    );
    app.poll_scope(&ctx);
    assert!(app.locked() && app.project.is_none());
    assert_eq!(app.session, "source");
    let (id, method, body) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(body, json!({"session_id":"child"}));
    peer.reply(id, &method, Ok(snapshot("child", Some(&root))));
    app.poll_scope(&ctx);
    assert_eq!(app.project.as_deref(), Some(root.as_path()));
    assert_eq!(app.session, "child");
    assert_eq!(app.draft, "unsubmitted question");
    assert_eq!(app.model, "chosen");
    assert_eq!(app.route, "work");
    assert!(!app.conversation.is_empty());
    assert!(app.submitting.is_none() && !app.send_on_attach && app.drafts.is_empty());
    let mut methods = Vec::new();
    while let Some((_, method, _)) = peer.next() {
        methods.push(method)
    }
    assert_eq!(methods, ["settings", "capabilities", "library"]);
    assert!(original.next().is_none());
}

#[test]
fn a_forged_source_a_stale_response_or_a_disconnect_cannot_replace_the_open_thread() {
    let dir = tempfile::tempdir().unwrap();
    for case in 0..7 {
        let (ctx, mut app, mut original) = desktop();
        let mut peer = candidate(&mut app, dir.path());
        peer.push(Notice::Ready);
        app.poll_scope(&ctx);
        let (id, method, _) = peer.next().unwrap();
        match case {
            0 => peer.reply(
                id,
                &method,
                Ok(json!({"source_session_id":"other","session_id":"child"})),
            ),
            1 => peer.reply(
                id + 1,
                &method,
                Ok(json!({"source_session_id":"source","session_id":"child"})),
            ),
            2 => peer.push(Notice::Offline("lost reply".into())),
            3 => peer.reply(id, &method, Err("scope refused".into())),
            _ => {
                peer.reply(
                    id,
                    &method,
                    Ok(json!({"source_session_id":"source","session_id":"child"})),
                );
                app.poll_scope(&ctx);
                let (attach, method, _) = peer.next().unwrap();
                let mut reply = snapshot("child", (case != 4).then_some(dir.path()));
                if case == 5 {
                    reply["replay"] = Value::Null;
                }
                if case == 6 {
                    reply["session"]["model"] = Value::Null;
                }
                peer.reply(attach, &method, Ok(reply));
            }
        }
        app.poll_scope(&ctx);
        assert!(peer.next().is_none());
        assert_eq!(original.next().unwrap().1, "library");
        assert!(original.next().is_none());
        assert_eq!(app.session, "source");
        assert!(app.project.is_none() && !app.error.is_empty());
        assert_eq!(app.draft, "unsubmitted question");
        assert!(!app.conversation.is_empty() && app.scope.pending.is_none());
    }
}

#[test]
fn unresolved_sign_in_prevents_retiring_the_current_daemon() {
    let (_, mut app, mut original) = desktop();
    app.accounts.request = Some((11, "connect".into()));
    app.propose_folder(tempfile::tempdir().unwrap().path().to_owned());
    assert!(app.scope.proposal.is_none());
    assert!(original.next().is_none());
}

#[test]
fn a_new_project_never_inherits_a_pending_override_or_an_uncertain_draft() {
    for uncertain in [false, true] {
        let (ctx, mut app, mut original) = desktop();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        // The operator sets the note before opening a folder. The handoff
        // itself locks new actions until the candidate has authenticated.
        app.session = "source".into();
        app.conversation.attach(&snapshot("source", None));
        if uncertain {
            app.override_indeterminate_block = true;
        } else {
            app.arm_override_note("t1".into());
            assert!(app.pending_override.is_some());
        }
        let mut peer = candidate(&mut app, &root);
        assert!(app.locked() && !app.can_override("t1"));
        peer.push(Notice::Ready);
        app.poll_scope(&ctx);
        let (fork, method, _) = peer.next().unwrap();
        peer.reply(
            fork,
            &method,
            Ok(json!({"source_session_id":"source","session_id":"child"})),
        );
        app.poll_scope(&ctx);
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Ok(snapshot("child", Some(&root))));
        app.poll_scope(&ctx);
        assert_eq!(app.session, "child");
        assert!(app.pending_override.is_none());
        assert!(!app.override_indeterminate_block);
        assert!(app.draft.is_empty());
        assert_eq!(app.drafts["source"], "unsubmitted question");
        assert!(app.draft_scopes["source"].is_none());
        while let Some((_, method, _)) = peer.next() {
            assert!(matches!(
                method.as_str(),
                "settings" | "capabilities" | "library"
            ));
        }
        assert!(original.next().is_none());
    }
}

#[test]
fn folderless_dialogue_cannot_grant_reference_access_or_settle_project_effects() {
    let (_, mut app, mut peer) = desktop();
    let mut reply = snapshot("source", None);
    reply["recovery_required"] = json!(true);
    reply["recovery"] = json!({"last_event_n":3,"in_flight_effects":[
        {"tool":"edit","call_id":"c","disposition":"uncertain"}
    ]});
    app.accept_snapshot(&reply, None, false);
    assert!(app.review.is_none() && !app.conversation.project_review);
    app.settings(json!({"op":"reference","path":"private"}));
    assert!(app.accounts.request.is_none());
    assert!(peer.next().is_none());
}

#[test]
fn a_new_session_cannot_submit_a_draft_from_an_older_conversation() {
    let (ctx, mut app, mut peer) = desktop();
    app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
    app.drafts.insert("old".into(), "private draft".into());
    app.draft_scopes.insert("old".into(), None);
    app.draft = "current question".into();
    app.submit();
    let (id, method, _) = peer.next().unwrap();
    assert_eq!(method, "new");
    peer.reply(id, &method, Ok(json!({"session":{"session_id":"old"}})));
    app.receive(&ctx);
    assert!(peer.next().is_none());
    assert!(app.session.is_empty() && !app.send_on_attach && !app.locked());
    assert_eq!(app.draft, "current question");
    assert_eq!(app.drafts["old"], "private draft");
}

#[test]
fn attachments_join_the_current_draft_without_a_turn_or_scope_switch() {
    let (_, mut app, mut peer) = desktop();
    let (tx, rx) = std::sync::mpsc::channel();
    app.importing = Some(rx);
    app.draft = "Compare".into();
    let workspace = tempfile::tempdir().unwrap();
    app.project = Some(workspace.path().to_owned());
    std::fs::create_dir_all(workspace.path().join("attachments-abcdef1234/1")).unwrap();
    std::fs::write(
        workspace.path().join("attachments-abcdef1234/1/file.csv"),
        "a,b",
    )
    .unwrap();
    std::fs::create_dir_all(workspace.path().join("attachments-abcdef1234/2/data")).unwrap();
    assert!(!app.can_navigate());
    tx.send(Ok(vec![
        "attachments-abcdef1234/1/file.csv".into(),
        "attachments-abcdef1234/2/data".into(),
    ]))
    .unwrap();
    app.poll_import();
    assert!(app.can_navigate());
    assert_eq!(app.draft, "Compare");
    assert_eq!(app.attachments.len(), 2);
    assert!(app
        .attachments
        .iter()
        .any(|a| a.relative_path.contains("file.csv")));
    assert!(app
        .attachments
        .iter()
        .any(|a| a.relative_path.contains("/data")));
    assert!(peer.next().is_none());
    let root = tempfile::tempdir().unwrap();
    app.project = Some(root.path().join("active"));
    app.propose_folder(root.path().to_owned());
    assert!(matches!(
        app.scope.proposal.unwrap().destination,
        Destination::Blank { carry: false }
    ));
}

#[test]
fn oversized_file_or_seventh_image_is_rejected_without_orphaned_batch_dir() {
    let (ctx, mut app, _peer) = desktop();
    let workspace = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    app.project = Some(workspace.path().to_owned());

    // 1. Oversized regular file (> 12 MiB) is rejected pre-import with zero disk copies.
    let huge = sources.path().join("archive.bin");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(attachments::MAX_FILE_BYTES + 1)
        .unwrap();
    app.panel = Some(Panel::Folder);
    app.import_paths(&ctx, vec![huge]);
    assert!(app.importing.is_none());
    assert!(app.panel.is_none());
    assert_eq!(app.error, tr("Each file must be 12 MiB or smaller."));
    assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 0);

    // 2. Oversized image (> 8 MiB) is rejected pre-import with zero disk copies.
    let huge_img = sources.path().join("huge.png");
    std::fs::File::create(&huge_img)
        .unwrap()
        .set_len(attachments::MAX_IMAGE_BYTES + 1)
        .unwrap();
    app.panel = Some(Panel::Folder);
    app.import_paths(&ctx, vec![huge_img]);
    assert!(app.importing.is_none());
    assert!(app.panel.is_none());
    assert_eq!(app.error, tr("Each image must be 8 MiB or smaller."));
    assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 0);

    // 3. A 7th image is rejected pre-import with zero new batch directories.
    let img_batch = workspace.path().join("attachments-1122334455");
    for i in 1..=attachments::MAX_IMAGES {
        let slot = img_batch.join(i.to_string());
        std::fs::create_dir_all(&slot).unwrap();
        let file = format!("img{i}.png");
        std::fs::write(slot.join(&file), [0x89, b'P', b'N', b'G']).unwrap();
        app.attachments.push(
            attachments::from_imported_path(
                workspace.path(),
                format!("attachments-1122334455/{i}/{file}"),
            )
            .unwrap(),
        );
    }
    let seventh = sources.path().join("seventh.png");
    std::fs::write(&seventh, [0x89, b'P', b'N', b'G']).unwrap();
    app.panel = Some(Panel::Folder);
    app.import_paths(&ctx, vec![seventh]);
    assert!(app.importing.is_none());
    assert!(app.panel.is_none());
    assert_eq!(app.error, tr("Up to 6 images per message."));
    assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 1);

    // 4. Defense-in-depth: if validate_limits fails in poll_import, the orphaned batch dir is removed.
    let orphan_batch = workspace.path().join("attachments-deadbeef01");
    let orphan_slot = orphan_batch.join("1");
    std::fs::create_dir_all(&orphan_slot).unwrap();
    let orphan_file = orphan_slot.join("grew.bin");
    std::fs::File::create(&orphan_file)
        .unwrap()
        .set_len(attachments::MAX_FILE_BYTES + 1)
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.importing = Some(rx);
    tx.send(Ok(vec!["attachments-deadbeef01/1/grew.bin".into()]))
        .unwrap();
    app.poll_import();
    assert_eq!(app.attachments.len(), attachments::MAX_IMAGES);
    assert_eq!(app.error, tr("Each file must be 12 MiB or smaller."));
    assert!(!orphan_batch.exists());
}

#[test]
fn folderless_attachment_preview_rpc_fetches_and_ignores_stale_replies() {
    let (ctx, mut app, mut peer) = desktop();
    let rel = "attachments-0123456789abcdef0123456789abcdef/notes.txt";
    let mut snap = snapshot("folderless-s1", None);
    snap["replay"][1]["attachments"] = json!([{
        "name": "notes.txt",
        "relative_path": rel,
        "media_type": "text/plain",
        "size_bytes": 42,
        "is_image": false
    }]);
    app.accept_snapshot(&snap, None, false);

    let att = attachments::from_wire_json(None, &snap["replay"][1]["attachments"][0]).unwrap();
    assert!(att.abs_path.is_none());

    app.open_preview(&ctx, att.clone());
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attachment_preview");
    assert_eq!(
        params,
        json!({"session_id": "folderless-s1", "relative_path": rel})
    );
    peer.reply(
        id,
        "attachment_preview",
        Ok(json!({
            "name": "notes.txt",
            "relative_path": rel,
            "media_type": "text/plain",
            "size_bytes": 42,
            "is_image": false,
            "data_base64": null,
            "text_preview": "Full remote preview text"
        })),
    );
    app.receive(&ctx);
    assert!(matches!(
        app.preview_remote
            .as_ref()
            .map(attachments::RemotePreview::state),
        Some(attachments::PreviewRemoteState::Text {
            content,
            truncated: false
        }) if content == "Full remote preview text"
    ));

    // Stale reply after closing preview must be ignored.
    app.open_preview(&ctx, att);
    let (stale_id, method, _) = peer.next().unwrap();
    assert_eq!(method, "attachment_preview");
    app.close_preview();
    peer.reply(
        stale_id,
        "attachment_preview",
        Ok(json!({"text_preview": "Stale text"})),
    );
    app.receive(&ctx);
    assert!(app.preview_attachment.is_none());
    assert!(app.preview_remote.is_none());
}
