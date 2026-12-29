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
    assert_eq!(app.draft_attachments[&scratch].len(), 1);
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
    assert!(app.draft_attachments.is_empty());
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
    let (ctx, mut app, mut peer) = desktop();
    app.project = Some(PathBuf::from("chosen"));
    app.session = "existing".into();
    app.panel = Some(Panel::Project);
    app.draft = "unsent text".into();
    app.tools = vec!["exec".into()];
    app.capabilities_report = Some(json!({"effects_posture":"machine"}));
    assert!(app.can_change_access());
    app.reset_connection();
    assert!(app.capabilities_report.is_none() && app.tools.is_empty());
    assert!(!app.can_change_access());
    peer.push(bridge::Notice::Ready);
    app.receive(&ctx);
    let (_, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params["session_id"], "existing");
    assert_eq!(app.draft, "unsent text");
    assert!(app.panel == Some(Panel::Project));
    assert!(!app.can_change_access());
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
        let request = AdminChange::Enter(Some(app.admin_draft()));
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
fn file_access_explanations_follow_the_connection_and_reported_tools() {
    let (_, mut app, _) = desktop();
    app.project = Some(PathBuf::from("Almanach"));
    app.model = "Gemini API (text)".into();
    app.tools = vec!["read".into(), "edit".into()];
    assert!(!app.text_only_connection());
    assert_eq!(
        app.folder_capability(),
        tr("Kepik can read and change files inside this folder without asking for each edit.")
    );
    app.route = "Gemini API (text)".into();
    assert_eq!(
        app.folder_capability(),
        tr("The selected connection only supports text.")
    );
    app.route = "Default".into();
    app.tools.pop();
    assert_eq!(app.folder_capability(), tr("File editing is unavailable."));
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
