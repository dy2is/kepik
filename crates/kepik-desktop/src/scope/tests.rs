use super::*;
use bridge::fixture::{pair, Peer};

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
        "connection_name":"work",
        "attached":true,"live_tail":[],"recovery_required":false,"running":false,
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
        bridge,
        plan,
        stage: Stage::Starting,
    });
    peer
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
fn attachments_join_the_current_draft_without_a_turn_or_scope_switch() {
    let (_, mut app, mut peer) = desktop();
    let (tx, rx) = std::sync::mpsc::channel();
    app.importing = Some(rx);
    app.draft = "Compare".into();
    assert!(!app.can_navigate());
    tx.send(Ok(vec![
        "attachments-one/1/file.csv".into(),
        "attachments-one/2/data".into(),
    ]))
    .unwrap();
    app.poll_import();
    assert!(app.can_navigate());
    assert!(
        app.draft.starts_with("Compare\n")
            && app.draft.contains("file.csv")
            && app.draft.contains("/data")
    );
    assert!(peer.next().is_none());
    let root = tempfile::tempdir().unwrap();
    app.project = Some(root.path().join("active"));
    app.propose_folder(root.path().to_owned());
    assert!(matches!(
        app.scope.proposal.unwrap().destination,
        Destination::Blank { carry: false }
    ));
}
