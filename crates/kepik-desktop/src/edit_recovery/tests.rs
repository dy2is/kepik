use super::*;
use bridge::fixture::{pair, Peer};

const PROMPT: &str = "Keep this question";

fn snapshot(sid: &str, with_turn: bool) -> Value {
    let replay = if with_turn {
        json!([
            {"event":"turn_start","session":sid,"turn_id":"t1","journal_n":1},
            {"event":"user","session":sid,"turn_id":"t1","journal_n":2,"text":PROMPT},
            {"event":"turn_end","session":sid,"turn_id":"t1","journal_n":3,"reason":"done"}
        ])
    } else {
        json!([])
    };
    json!({
        "session":{"session_id":sid, "folderless":false, "cwd":"work", "model":"fixture"},
        "attached":true, "running":false, "recovery_required":false,
        "replay":replay, "live_tail":[]
    })
}

fn editing() -> (Context, Desktop, Peer, u64) {
    let ctx = Context::default();
    let (bridge, mut peer) = pair();
    let project = Some(PathBuf::from("work"));
    let mut app = Desktop::with_bridge(&ctx, project.clone(), bridge, Preferences::default());
    app.online = true;
    app.accept_snapshot(&snapshot("here", true), project, false);
    app.branch(conversation::Branch {
        turn: "t1".into(),
        draft: Some(PROMPT.into()),
    });
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "edit_turn");
    assert_eq!(params["session_id"], "here");
    assert_eq!(params["turn_id"], "t1");
    assert!(app.locked() && app.draft.is_empty());
    (ctx, app, peer, id)
}

fn edit_with_attachment(prompt: &str) -> (Context, Desktop, Peer, u64) {
    let ctx = Context::default();
    let (bridge, mut peer) = pair();
    let project = Some(PathBuf::from("work"));
    let mut app = Desktop::with_bridge(&ctx, project.clone(), bridge, Preferences::default());
    app.online = true;
    let mut replay = snapshot("here", true);
    let first = &mut replay["replay"][1];
    first["text"] = json!(prompt);
    first["attachments"] = json!([{
        "relative_path":"attachments-aabbccddff/1/photo.png",
        "name":"photo.png", "is_image":true, "size_bytes":42
    }]);
    // The following turn deliberately has the same text but a different file.
    replay["replay"].as_array_mut().unwrap().extend([
        json!({"event":"turn_start","session":"here","turn_id":"t2","journal_n":4}),
        json!({"event":"user","session":"here","turn_id":"t2","journal_n":5,"text":prompt,
            "attachments":[{"relative_path":"attachments-aabbccddff/2/other.txt","name":"other.txt"}]}),
        json!({"event":"turn_end","session":"here","turn_id":"t2","journal_n":6,"reason":"done"}),
    ]);
    app.accept_snapshot(&replay, project, false);
    app.branch(conversation::Branch {
        turn: "t1".into(),
        draft: Some(prompt.into()),
    });
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "edit_turn");
    assert_eq!(params["turn_id"], "t1");
    assert_eq!(params["latest_turn_id"], "t2");
    assert!(app.attachments.is_empty());
    (ctx, app, peer, id)
}

#[test]
fn edit_keeps_the_selected_attachment_even_without_text_or_acknowledgement() {
    for prompt in ["", PROMPT] {
        for acknowledged in [true, false] {
            let (ctx, mut app, mut peer, edit) = edit_with_attachment(prompt);
            if acknowledged {
                peer.reply(
                    edit,
                    "edit_turn",
                    Ok(json!({"session_id":"here","turn_id":"t1","removed_turns":2})),
                );
                app.receive(&ctx);
                let id = reload(&mut peer);
                peer.reply(id, "attach", Ok(snapshot("here", false)));
            } else {
                peer.push(Notice::Offline("lost connection".into()));
            }
            app.receive(&ctx);
            assert_eq!(app.draft, prompt);
            assert_eq!(app.attachments.len(), 1);
            let image = &app.attachments[0];
            assert_eq!(image.relative_path, "attachments-aabbccddff/1/photo.png");
            assert!(image.is_image);
            assert_eq!(image.size_bytes, 42);
            assert!(!app.send_on_attach && !app.carry_draft);
            assert_no_submission(&mut peer);
        }
    }
}

#[test]
fn edit_stores_the_entire_prompt_separately_if_another_file_arrives() {
    for prompt in ["", PROMPT] {
        let (ctx, mut app, mut peer, edit) = edit_with_attachment(prompt);
        let other = app.conversation.edit_attachments("t2");
        assert_eq!(other.len(), 1);
        app.attachments.clone_from(&other);
        app.draft = prompt.to_owned();
        peer.reply(edit, "edit_turn", Err("replay changed".into()));
        app.receive(&ctx);
        let id = reload(&mut peer);
        peer.reply(id, "attach", Ok(snapshot("here", true)));
        app.receive(&ctx);
        assert_eq!(app.attachments, other);
        let (saved, text) = app.drafts.first_key_value().unwrap();
        assert!(saved.starts_with('@'));
        assert_eq!(text, prompt);
        assert_eq!(app.draft_scopes[saved], app.project);
        assert_eq!(app.draft_details[saved].attachments[0].name, "photo.png");
        assert_no_submission(&mut peer);
    }
}

fn reload(peer: &mut Peer) -> u64 {
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(method, "attach");
    assert_eq!(params, json!({"session_id":"here"}));
    id
}

fn assert_no_submission(peer: &mut Peer) {
    while let Some((_, method, _)) = peer.next() {
        assert!(
            matches!(method.as_str(), "settings" | "capabilities" | "library"),
            "{method}"
        );
    }
}

#[test]
fn lost_edit_reply_restores_the_prompt_even_if_the_turn_was_removed() {
    let (ctx, mut app, mut peer, _) = editing();
    peer.push(Notice::Offline("lost connection".into()));
    app.receive(&ctx);
    assert!(app.offline && !app.online && app.conversation.blocked());
    assert_eq!(app.draft, PROMPT);
    assert!(app.edit_draft.is_none() && !app.send_on_attach && !app.carry_draft);
    assert!(app.error.contains(tr(UNCONFIRMED)));
    app.submit();
    assert!(peer.next().is_none());

    let (bridge, mut reconnected) = pair();
    app.bridge = bridge;
    app.offline = false;
    reconnected.push(Notice::Ready);
    app.receive(&ctx);
    let id = reload(&mut reconnected);
    app.draft.push_str(" revised");
    app.submit();
    assert_no_submission(&mut reconnected);
    reconnected.reply(id, "attach", Ok(snapshot("here", false)));
    app.receive(&ctx);
    assert!(app.conversation.is_empty() && !app.conversation.blocked());
    assert_eq!(app.draft, format!("{PROMPT} revised"));
    assert!(app.error.contains(tr(UNCONFIRMED)) && app.error.contains("lost connection"));
    assert_no_submission(&mut reconnected);
}

#[test]
fn incomplete_or_rejected_edits_require_replay_and_never_resubmit() {
    for reply in [
        Ok(json!({"session_id":"here","turn_id":"t1"})),
        Ok(json!({"session_id":"other","turn_id":"t1","removed_turns":1})),
        Ok(json!({"session_id":"here","turn_id":"old","removed_turns":1})),
        Ok(json!({"session_id":"here","turn_id":"t1","removed_turns":0})),
        Err("changed during edit".to_owned()),
    ] {
        let (ctx, mut app, mut peer, edit) = editing();
        let rejected = reply.is_err();
        peer.reply(edit + 1, "edit_turn", reply.clone());
        app.receive(&ctx);
        assert!(app.locked() && app.edit_draft.is_some());
        assert!(peer.next().is_none());
        peer.reply(edit, "edit_turn", reply);
        app.receive(&ctx);
        assert_eq!(app.draft, PROMPT);
        assert!(app.conversation.blocked() && app.edit_draft.is_none());
        let id = reload(&mut peer);
        app.submit();
        assert!(peer.next().is_none());
        peer.reply(id, "attach", Ok(snapshot("here", rejected)));
        app.receive(&ctx);
        assert!(!app.locked() && !app.conversation.blocked());
        assert_eq!(app.draft, PROMPT);
        assert!(app.error.contains(tr(UNCONFIRMED)));
        if rejected {
            assert!(app.error.contains("changed during edit"));
        }
        assert_no_submission(&mut peer);
        app.attach("here");
        let next = reload(&mut peer);
        peer.reply(next, "attach", Ok(snapshot("here", rejected)));
        app.receive(&ctx);
        assert!(app.error.is_empty(), "the warning is shown once");
        assert_no_submission(&mut peer);
    }
}

#[test]
fn failed_reload_keeps_the_prompt_but_never_leaks_the_warning_to_a_different_session() {
    let (ctx, mut app, mut peer, edit) = editing();
    peer.reply(edit, "edit_turn", Ok(json!({})));
    app.receive(&ctx);
    let id = reload(&mut peer);
    peer.reply(id, "attach", Err("replay unavailable".into()));
    app.receive(&ctx);
    assert!(!app.locked() && app.conversation.blocked());
    assert_eq!(app.draft, PROMPT);
    app.submit();
    assert!(peer.next().is_none());
    let root = app.project.clone();
    app.activate_blank("", root.clone(), false);
    assert!(app.edit_warning.is_none());
    assert!(app.error.is_empty() && app.draft.is_empty());
    assert_eq!(app.drafts["here"], PROMPT);
    app.accept_snapshot(&snapshot("other", false), root.clone(), false);
    assert!(app.error.is_empty() && app.draft.is_empty());
    app.accept_snapshot(&snapshot("here", false), root, false);
    assert_eq!(app.draft, PROMPT);
    assert!(app.error.is_empty());
    assert!(peer.next().is_none());
}

#[test]
fn restoring_a_prompt_cannot_overwrite_another_draft() {
    let (ctx, mut app, mut peer, edit) = editing();
    app.draft = "Newer local text".into();
    peer.reply(edit, "edit_turn", Err("replay changed".into()));
    app.receive(&ctx);
    let id = reload(&mut peer);
    peer.reply(id, "attach", Ok(snapshot("here", false)));
    app.receive(&ctx);
    assert_eq!(app.draft, "Newer local text");
    let (saved, text) = app.drafts.first_key_value().unwrap();
    assert!(saved.starts_with('@'));
    assert_eq!(text, PROMPT);
    assert_eq!(app.draft_scopes[saved], app.project);
    assert_no_submission(&mut peer);
}

#[test]
fn acknowledged_edit_returns_to_the_composer_without_a_warning_or_a_send() {
    let (ctx, mut app, mut peer, edit) = editing();
    peer.reply(
        edit,
        "edit_turn",
        Ok(json!({
            "session_id":"here","turn_id":"t1","removed_turns":1
        })),
    );
    app.receive(&ctx);
    let id = reload(&mut peer);
    peer.reply(id, "attach", Ok(snapshot("here", false)));
    app.receive(&ctx);
    assert_eq!(app.draft, PROMPT);
    assert!(app.error.is_empty() && app.focus && !app.locked());
    assert_no_submission(&mut peer);
}
