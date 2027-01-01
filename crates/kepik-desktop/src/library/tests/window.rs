//! Drive the real update loop, including the keyboard path and modal focus.
//! The transport peer is in memory. No account or desktop preference is read.
use super::*;
use eframe::App;
use egui::accesskit::Role;

#[test]
fn first_history_uses_the_destination_navigation_width_on_every_frame() {
    for (width, compact) in [(839., false), (840., false), (900., true), (1240., false)] {
        let mut w = Window::new();
        w.width = width;
        w.app.prefs.compact = compact;
        w.app.theme.motion = true;
        w.app.prefs.reduce_motion = false;
        w.app.library = Library::default();
        w.frame(vec![]);
        w.frame(vec![]);
        w.app.library.publish(&Request::default(), &page(0, 4));
        let wide = width >= 840. && !compact;
        let mut samples = 0;
        for i in 0..24 {
            let out = w.frame(vec![]);
            let tree = out.platform_output.accesskit_update.as_ref().unwrap();
            for (_, node) in &tree.nodes {
                if node.label() == Some(tr("Search conversations")) {
                    if let Some(b) = node.bounds() {
                        assert_eq!(b.width() > 100., wide, "frame {i} at {width}: {b:?}");
                        samples += 1;
                    }
                }
            }
        }
        assert!(samples >= 12);
    }
}

#[test]
fn minimum_window_keeps_error_and_undo_below_the_editor_at_large_text() {
    let mut window = Window::new();
    window.app.archived = Some("s0001".to_owned());
    window.app.error = "Local connection interrupted.".to_owned();
    window.app.offline = true;
    window.app.online = false;
    window.app.project = Some(PathBuf::from("Almanach"));
    let ctx = &window.ctx;
    let mut frame = eframe::Frame::_new_kittest();
    let mut paint = || {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(460., 530.) / 1.3)),
                ..Default::default()
            },
            |ctx| window.app.update(ctx, &mut frame),
        )
    };
    paint();
    let out = paint();
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let bounds = |name| {
        tree.nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some(name))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    let send = bounds(tr("Send message   Enter"));
    let reconnect = bounds(tr("Reconnect"));
    let undo = bounds(tr("Undo"));
    assert!(send.y1 <= reconnect.y0, "{send:?} overlaps {reconnect:?}");
    assert!(reconnect.y1 <= undo.y0, "{reconnect:?} overlaps {undo:?}");
    assert!(undo.y1 <= 530. / 1.3 + 1.);
}

struct Window {
    ctx: Context,
    app: Desktop,
    peer: Peer,
    time: f64,
    width: f32,
}

impl Window {
    fn new() -> Self {
        let (ctx, mut app, peer) = desktop();
        ctx.enable_accesskit();
        app.prefs.channel = updates::Channel::Off;
        app.prefs.reduce_motion = true;
        app.theme.motion = false;
        app.session = "s0002".into();
        app.model = "Gemini".into();
        app.draft = "keep this paragraph".into();
        app.library.publish(&Request::default(), &page(0, 4));
        Self {
            ctx,
            app,
            peer,
            time: 0.,
            width: 900.,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.window_frame(events, false)
    }

    fn window_frame(&mut self, events: Vec<Event>, close: bool) -> FullOutput {
        self.time += 1. / 60.;
        let mut input = RawInput {
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 640.))),
            events,
            ..Default::default()
        };
        if close {
            input
                .viewports
                .entry(ViewportId::ROOT)
                .or_default()
                .events
                .push(ViewportEvent::Close);
        }
        let mut frame = eframe::Frame::_new_kittest();
        self.ctx.run(input, |ctx| self.app.update(ctx, &mut frame))
    }

    fn sidebar_center(&mut self, label: &str) -> Pos2 {
        self.frame(vec![]);
        let out = self.frame(vec![]);
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        let rect = nodes
            .iter()
            .filter_map(|(_, node)| {
                node.label()
                    .filter(|s| s.starts_with(label))
                    .and_then(|_| node.bounds())
            })
            .find(|r| r.x0 < 300.)
            .unwrap_or_else(|| panic!("missing sidebar control {label}"));
        pos2(
            (rect.x0 + rect.x1) as f32 * 0.5,
            (rect.y0 + rect.y1) as f32 * 0.5,
        )
    }

    fn click_in_sidebar(&mut self, label: &str) -> FullOutput {
        let pos = self.sidebar_center(label);
        let mut button = |pressed| {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ])
        };
        button(true);
        button(false)
    }

    fn key(&mut self, key: Key) -> FullOutput {
        let modifiers = if matches!(key, Key::K | Key::N) {
            Modifiers::COMMAND | Modifiers::CTRL
        } else {
            Modifiers::NONE
        };
        let events = [true, false].map(|pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        });
        self.frame(events.into())
    }

    fn open(&mut self) -> FullOutput {
        self.frame(vec![]);
        self.key(Key::K);
        let (id, method, params) = self.peer.next().unwrap();
        assert_eq!(method, "library");
        assert_eq!(params["offset"], 0);
        self.peer.reply(id, &method, Ok(page(0, 4)));
        self.frame(vec![]);
        self.frame(vec![])
    }
}

#[test]
fn background_turn_confirms_window_close_until_work_finishes() {
    let mut w = Window::new();
    w.width = 620.;
    w.app.project = Some(PathBuf::from("Almanach"));
    w.app.draft.clear();
    w.app.conversation.attach(&json!({
        "session":{"session_id":"s0002"}, "running":true,
        "replay":[{"session":"s0002","event":"turn_start","turn_id":"t"}]
    }));
    w.frame(vec![]);
    w.key(Key::N);
    let (id, method, _) = w.peer.next().unwrap();
    assert_eq!(method, "library");
    let mut active = page(0, 4);
    active["sessions"][2]["running"] = json!(true);
    w.peer.reply(id, "library", Ok(active));
    assert!(w.app.session.is_empty() && !w.app.locked() && w.app.drafts.is_empty());
    let cancelled = |out: FullOutput| {
        out.viewport_output[&ViewportId::ROOT]
            .commands
            .iter()
            .any(|command| matches!(command, ViewportCommand::CancelClose))
    };
    assert!(cancelled(w.window_frame(vec![], true)));
    assert!(w.app.panel == Some(Panel::Exit));
    w.frame(vec![]);
    w.key(Key::Escape);
    assert!(w.app.panel.is_none() && !w.app.close && w.app.library.is_running("s0002"));

    // The activity poll must still run when the sidebar list is hidden.
    w.time += 4.1;
    w.frame(vec![]);
    let (id, method, params) = w.peer.next().expect("refresh hidden activity");
    assert_eq!(method, "library");
    assert_eq!(params["if_activity_snapshot"], "fixture");
    let mut done = page(0, 4);
    done["sessions"][2]["running"] = json!(false);
    w.peer.reply(id, "library", Ok(done));
    assert!(!cancelled(w.window_frame(vec![], true)));
    assert!(w.app.panel.is_none() && !w.app.library.has_running());
}

#[test]
fn cancelled_close_brings_back_a_minimized_window_to_show_the_question() {
    for minimized in [true, false] {
        let mut w = Window::new();
        w.frame(vec![]);
        let mut input = RawInput {
            time: Some(1.),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 640.))),
            ..Default::default()
        };
        let viewport = input.viewports.entry(ViewportId::ROOT).or_default();
        viewport.minimized = Some(minimized);
        viewport.events.push(ViewportEvent::Close);
        let mut frame = eframe::Frame::_new_kittest();
        let out = w.ctx.run(input, |ctx| w.app.update(ctx, &mut frame));
        let commands = &out.viewport_output[&ViewportId::ROOT].commands;
        assert!(commands.contains(&ViewportCommand::CancelClose));
        assert!(w.app.panel == Some(Panel::Exit));
        for command in [ViewportCommand::Minimized(false), ViewportCommand::Focus] {
            assert_eq!(commands.contains(&command), minimized, "{command:?}");
        }
    }
}

#[test]
fn background_turn_keyboard_new_keeps_the_admin_session_bound_while_busy() {
    let mut w = Window::new();
    w.app.project = Some(PathBuf::from("Almanach"));
    w.app.elevation.bind("s0002");
    w.app.conversation.attach(&json!({
        "session":{"session_id":"s0002"}, "running":true,
        "replay":[{"session":"s0002","event":"turn_start","turn_id":"t"}]
    }));
    w.frame(vec![]);
    w.key(Key::N);
    assert!(w.app.admin_active() && !w.app.can_start_conversation());
    assert_eq!(w.app.draft, "keep this paragraph");
    assert!(w.app.scope.pending.is_none() && w.peer.next().is_none());
    w.peer.push(Notice::Frame(json!({
        "session":"s0002","event":"turn_end","turn_id":"t","reason":"done"
    })));
    w.frame(vec![]);
    assert!(w.app.admin_active() && w.app.can_start_conversation());
}

#[test]
fn sidebar_pin_and_unpin_report_save_errors_and_allow_retry() {
    for pinned in [false, true] {
        let mut w = Window::new();
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("desktop.json");
        let path = dir.path().join("desktop-library.json");
        w.app.library.load_marks(Some(prefs.clone()));
        w.app
            .library
            .marks
            .apply("s0001", Change::Pin(pinned))
            .unwrap();
        w.app.library.rebuild();
        let saved = std::fs::read(&path).unwrap();
        let click = |w: &mut Window| {
            let row = w.sidebar_center("Revision 1");
            w.frame(vec![Event::PointerMoved(row)]);
            w.click_in_sidebar(tr("Conversation options"));
            w.click_in_sidebar(if pinned { tr("Unpin") } else { tr("Pin") });
        };
        let is_pinned = |w: &Window| {
            w.app
                .library
                .recent
                .iter()
                .find(|row| row.id == "s0001")
                .unwrap()
                .pinned
        };

        // A broken file discovered at save time must not be overwritten.
        std::fs::write(&path, b"{").unwrap();
        click(&mut w);
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        assert_eq!(is_pinned(&w), pinned);
        assert!(w.app.panel.is_none() && w.app.library.unavailable);
        let out = w.frame(vec![]);
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let error = tr("Could not save your changes on this device.");
        assert_eq!(w.app.error, error);
        let banner = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Label && n.value() == Some(error))
            .and_then(|(_, n)| n.bounds())
            .expect("visible save error in the workspace");
        assert!(banner.width() > 0. && banner.height() > 0. && banner.y1 <= 640.);

        std::fs::write(&path, saved).unwrap();
        click(&mut w);
        assert_eq!(is_pinned(&w), !pinned);
        let persisted = Marks::load(Some(prefs)).unwrap();
        assert_eq!(persisted.get("s0001").pinned, !pinned);
        assert!(!w.app.library.unavailable && w.app.error.is_empty());
        assert_eq!(w.app.session, "s0002");
        assert_eq!(w.app.draft, "keep this paragraph");
        assert!(w.peer.next().is_none());
    }
}

#[test]
fn session_usage_opens_only_for_the_attached_chat_and_preserves_its_draft() {
    for active in [false, true] {
        let mut w = Window::new();
        w.app.conversation.attach(&json!({
            "session":{"session_id":"s0002"},
            "session_usage":{"attempts":23,"observations":22,"input_tokens":270000,
                "output_tokens":15530,"cache_read_tokens":230144,"partial":true}
        }));
        let row = w.sidebar_center(if active { "Revision 2" } else { "Revision 1" });
        w.frame(vec![Event::PointerMoved(row)]);
        w.click_in_sidebar(tr("Conversation options"));
        let out = w.frame(Vec::new());
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let visible = tree
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(tr("Token usage")));
        assert_eq!(visible, active);
        if active {
            w.click_in_sidebar(tr("Token usage"));
            assert!(w.app.panel == Some(Panel::Usage));
            for width in [900., 380.] {
                w.width = width;
                w.frame(vec![]);
                let out = w.frame(vec![]);
                let tree = out.platform_output.accesskit_update.as_ref().unwrap();
                for label in ["270 000", "15 530", "230 144", tr("Cached input")] {
                    assert!(
                        tree.nodes.iter().any(|(_, n)| n.value() == Some(label)),
                        "{width} {label}"
                    );
                }
            }
            w.key(Key::Escape);
            assert!(w.app.panel.is_none());
        }
        assert_eq!(w.app.session, "s0002");
        assert_eq!(w.app.draft, "keep this paragraph");
        assert!(w.peer.next().is_none());
    }
}

#[test]
fn sidebar_copies_the_target_conversation_id_without_switching() {
    let mut w = Window::new();
    let row = w.sidebar_center("Revision 1");
    w.frame(vec![Event::PointerMoved(row)]);
    w.click_in_sidebar(tr("Conversation options"));
    let out = w.click_in_sidebar(tr("Copy conversation ID"));
    assert!(matches!(
        out.platform_output.commands.as_slice(),
        [OutputCommand::CopyText(text)] if text == "s0001"
    ));
    assert!(!design::motion::is_any_menu_open(&w.ctx));
    assert_eq!(w.app.session, "s0002");
    assert_eq!(w.app.draft, "keep this paragraph");
    assert!(w.app.panel.is_none() && w.peer.next().is_none());
}

#[test]
fn disclosing_a_running_child_preserves_the_parent_and_its_draft() {
    let mut w = Window::new();
    w.app.conversation.attach(
        &json!({"session":{"session_id":"s0002","running":true},"running":true,
        "replay":[{"event":"subagent_spawn","session":"s0002","child_session_id":"child",
            "handle":"alpha","name":"Oak"}]}),
    );
    w.click_in_sidebar(tr("Show sub-agents"));
    assert!(w.app.threads.expanded && w.app.panel.is_none());
    assert!(w.peer.next().is_none());
    w.click_in_sidebar("Oak, ");
    assert!(w.app.threads.inspecting());
    w.frame(vec![]);
    let (_, method, params) = w.peer.next().unwrap();
    assert_eq!(method, "subagent_thread");
    assert_eq!(
        params,
        json!({"session_id":"s0002","child_session_id":"child","handle":"alpha"})
    );
    w.click_in_sidebar("Revision 2");
    assert!(!w.app.threads.inspecting() && w.app.conversation.busy());
    assert_eq!(w.app.draft, "keep this paragraph");
    assert!(w.peer.next().is_none());
}

#[test]
fn disclosing_a_child_in_another_project_requires_the_same_grant_as_its_parent() {
    let mut w = Window::new();
    let mut rows = page(0, 4);
    rows["sessions"][1]["has_subagents"] = json!(true);
    w.app.library.publish(&Request::default(), &rows);
    w.click_in_sidebar(tr("Show sub-agents"));
    assert!(w.app.panel == Some(Panel::Grant));
    assert_eq!(w.app.threads.expand_on_attach.as_deref(), Some("s0001"));
    assert!(w.app.project.is_none() && w.app.scope.pending.is_none());
    w.key(Key::Escape);
    assert!(w.app.panel.is_none() && w.app.threads.expand_on_attach.is_none());
    assert!(w.peer.next().is_none());
    assert_eq!(w.app.draft, "keep this paragraph");
}

#[test]
fn first_question_reaches_provider_choices_directly_without_submitting_or_attaching() {
    let mut w = Window::new();
    w.width = 460. / 1.3;
    w.app.session.clear();
    w.app.model.clear();
    w.app.accounts.info = json!({});
    w.app.accounts.filter = 2;
    w.frame(vec![]);
    w.key(Key::Enter);
    let (id, method, params) = w.peer.next().expect("refresh the available connections");
    assert_eq!(method, "settings");
    assert_eq!(params["op"], "status");
    assert!(w.app.panel == Some(Panel::Accounts));
    assert_eq!(w.app.accounts.filter, 0);
    w.peer
        .reply(id, &method, Ok(json!({"default_available":false})));
    w.frame(vec![]);
    w.frame(vec![]);
    w.key(Key::Escape);
    w.frame(vec![]);
    assert!(w.app.panel.is_none() && w.app.project.is_none() && w.app.session.is_empty());
    w.frame(vec![Event::Text("!".into())]);
    assert_eq!(w.app.draft, "keep this paragraph!");
    assert!(w.peer.next().is_none());
}

#[test]
fn compact_header_keeps_the_granted_folder_visible_and_identifiable() {
    let mut w = Window::new();
    w.width = 460. / 1.3;
    w.app.project = Some(PathBuf::from("Almanach"));
    w.frame(vec![]);
    let out = w.frame(vec![]);
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let hint = format!("{} · Almanach", tr("Working in"));
    let r = tree
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == Role::Label && node.value() == Some(&hint))
                .then(|| node.bounds())
                .flatten()
        })
        .expect("visible folder cue");
    assert!(r.width() >= 48. && r.y1 <= 52.);
}

#[test]
fn enter_opens_the_same_thread_as_the_visual_and_announced_selection() {
    let mut window = Window::new();
    let output = window.open();
    assert_eq!(window.app.library.cursor, Some(2));
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    assert!(tree
        .nodes
        .iter()
        .any(|(_, node)| node.role() == Role::Status
            && node
                .label()
                .is_some_and(|s| s.contains("3 / 4") && s.contains("Revision 2"))));
    window.key(Key::Enter);
    assert!(window.app.panel.is_none());
    assert!(
        window.peer.next().is_none(),
        "must not switch to the first result"
    );
    assert_eq!(window.app.draft, "keep this paragraph");
    window.open();
    window.key(Key::ArrowUp);
    assert_eq!(window.app.library.cursor, Some(1));
    window.key(Key::Enter);
    assert!(window.app.panel == Some(Panel::Grant));
    assert!(window.app.project.is_none() && window.app.scope.pending.is_none());
    assert!(window.peer.next().is_none());
    window.frame(vec![]);
    window.frame(vec![]);
    window.key(Key::Escape);
    window.frame(vec![]);
    window.frame(vec![]);
    assert!(window.app.panel == Some(Panel::History));
    window.frame(vec![Event::Text("keep".into())]);
    assert_eq!(window.app.library.filter.query, "keep");
    assert_eq!(window.app.draft, "keep this paragraph");
}

#[test]
fn crossing_compact_width_keeps_the_search_caret_and_draft_separate() {
    let mut window = Window::new();
    window.width = 600.;
    window.open();
    window.frame(vec![Event::Text("Revs".into())]);
    window.key(Key::ArrowLeft);
    window.width = 599.;
    window.frame(vec![]);
    window.frame(vec![Event::Text("i".into())]);
    window.width = 700.;
    window.frame(vec![Event::Text("ew".into())]);
    assert_eq!(window.app.library.filter.query, "Reviews");
    assert_eq!(window.app.draft, "keep this paragraph");
    window.key(Key::Escape);
    assert!(window.app.panel.is_none());
    assert!(
        window.peer.next().is_none(),
        "a short input burst must not start an expensive query"
    );
}

#[test]
fn stale_submit_cannot_unlock_the_editor_or_replace_a_draft() {
    let mut window = Window::new();
    window.app.submit();
    let (active, method, _) = window.peer.next().unwrap();
    assert_eq!(method, "chat");
    window.peer.reply(active + 1, "chat", Ok(json!({})));
    window.frame(vec![]);
    assert_eq!(window.app.submitting, Some(active));
    assert_eq!(window.app.draft, "keep this paragraph");
    window.app.submit();
    assert!(window.peer.next().is_none());
    let out = window.open();
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    assert!(tree.nodes.iter().any(|(_, n)| n.role() == Role::Status
        && n.label()
            .is_some_and(|s| s.contains(window.app.navigation_hint()))));
    window.key(Key::ArrowUp);
    window.key(Key::Enter);
    assert!(window.app.panel == Some(Panel::History));
    assert!(window.peer.next().is_none());
    window
        .peer
        .reply(active, "chat", Err("fixture refusal".into()));
    window.frame(vec![]);
    assert!(window.app.submitting.is_none());
    assert_eq!(window.app.draft, "keep this paragraph");
}

#[test]
fn closing_dialog_restores_the_composer_for_typing_and_explicit_send() {
    for motion in [true, false] {
        for accept in [true, false] {
            let mut w = Window::new();
            w.app.prefs.reduce_motion = !motion;
            w.app.theme.motion = motion;
            w.frame(vec![]);
            let root = PathBuf::from("Almanach");
            w.app.resume(&w.ctx, "next", Some(root.clone()));
            for _ in 0..24 {
                w.frame(vec![]);
            }
            assert!(w.app.panel == Some(Panel::Grant));
            if accept {
                // A fast local bridge can return while the outgoing sheet is visible.
                w.app.panel = None;
                for _ in 0..3 {
                    w.frame(vec![]);
                }
                let snapshot = json!({"session":{"session_id":"next","folderless":false,"cwd":root,"model":"Gemini"},"attached":true,"live_tail":[],"recovery_required":false,"running":false,"replay":[]});
                w.app.accept_snapshot(&snapshot, Some(root), true);
            } else {
                w.key(Key::Escape);
            }
            for _ in 0..25 {
                w.frame(vec![]);
            }
            assert!(w.app.panel.is_none());
            assert!(
                w.peer.next().is_none(),
                "dismissal must never submit a message"
            );
            w.frame(vec![Event::Text("!".into())]);
            assert_eq!(
                w.app.draft, "keep this paragraph!",
                "motion={motion} accept={accept}"
            );
            w.key(Key::Enter);
            let (_, method, params) = w.peer.next().expect("send from the keyboard");
            assert_eq!(method, "chat");
            assert_eq!(params["session_id"], if accept { "next" } else { "s0002" });
            assert_eq!(params["text"], "keep this paragraph!");
            assert!(w.peer.next().is_none());
        }
    }
}

#[test]
fn a_click_on_a_blocked_conversation_explains_and_can_stop_the_reply() {
    let mut w = Window::new();
    w.app.conversation.attach(&json!({
        "session":{"session_id":"s0002"}, "running":true,
        "replay":[{"session":"s0002","event":"turn_start","turn_id":"t"}]
    }));
    // The row looks unavailable before anyone clicks on it.
    w.frame(vec![]);
    let out = w.frame(vec![]);
    let ink = |out: &FullOutput, name: &str| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(line) if line.galley.job.text.starts_with(name) => {
                    Some(line.galley.job.sections[0].format.color)
                }
                _ => None,
            })
            .unwrap()
    };
    let t = w.app.theme;
    assert_eq!(ink(&out, "Revision 1"), t.text.gamma_multiply(0.38));

    w.click_in_sidebar("Revision 1");
    w.frame(vec![]);
    let out = w.frame(vec![]);
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let why = tr("A reply is running. Wait for it or stop it.");
    let status = tree
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Status && n.label() == Some(why));
    assert!(status.is_some(), "a click must always answer");
    assert!(w.app.panel.is_none() && w.app.scope.pending.is_none());

    let stop = tree
        .nodes
        .iter()
        .find_map(|(_, n)| {
            (n.label() == Some(tr("Stop")))
                .then(|| n.bounds())
                .flatten()
        })
        .expect("a way out");
    let pos = pos2(
        (stop.x0 + stop.x1) as f32 * 0.5,
        (stop.y0 + stop.y1) as f32 * 0.5,
    );
    for pressed in [true, false] {
        w.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
    assert_eq!(w.peer.next().unwrap().1, "interrupt");
}

#[test]
fn sidebar_words_can_go_on_to_a_search_in_messages() {
    for query in ["montant hors taxe", "Revision"] {
        let mut w = Window::new();
        w.app.library.sidebar_query = format!(" {query} ");
        w.click_in_sidebar(tr("Search in messages"));
        assert!(w.app.panel == Some(Panel::History));
        assert_eq!(w.app.library.filter.query, query);
        let (id, method, params) = w.peer.next().unwrap();
        assert_eq!((method.as_str(), &params["query"]), ("library", &json!("")));
        w.peer.reply(id, &method, Ok(page(0, 4)));
        w.frame(vec![]);
        w.time += 1.;
        w.frame(vec![]);
        w.frame(vec![]);
        let (_, method, params) = w.peer.next().expect("search the messages");
        assert_eq!(
            (method.as_str(), &params["query"]),
            ("library", &json!(query))
        );
    }
}
