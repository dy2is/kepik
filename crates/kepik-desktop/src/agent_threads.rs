//! Inspect children on the parent's existing socket. The editor, stream,
//! interrupt target and saved draft always belong to the attached root.
use super::*;
use crate::design::{elide, icon, icons as ic, shape, symbol, type_scale as ty, Kind};
use conversation::MessageAction;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, NodeId};

    fn inspect(ctx: &Context, app: &mut Desktop, width: f32, click: Option<NodeId>) -> FullOutput {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 530.))),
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
        ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| app.thread_view(ui, false, true));
        })
    }

    fn button<'a>(
        output: &'a FullOutput,
        text: &str,
    ) -> Option<(NodeId, &'a egui::accesskit::Node)> {
        output
            .platform_output
            .accesskit_update
            .as_ref()?
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(tr(text)))
            .map(|(id, node)| (*id, node))
    }

    fn visible(output: &FullOutput, text: &str) -> bool {
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(line)
                if line.galley.text() == text
                    && shape.clip_rect.contains_rect(Rect::from_min_size(line.pos, line.galley.size())))
        })
    }

    #[test]
    fn subagent_inspection_stop_targets_the_whole_reply_once_and_back_only_navigates() {
        for width in [320., 365., 366., 640.] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            fonts(&ctx);
            let (bridge, mut peer) = bridge::fixture::pair();
            let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
            app.online = true;
            app.theme.motion = false;
            app.session = "root".into();
            app.draft = "unsent correction".into();
            app.conversation.attach(&json!({
                "session":{"session_id":"root"},"running":true,
                "replay":[
                    {"event":"turn_start","session":"root","turn_id":"parent"},
                    {"event":"subagent_spawn","session":"root","handle":"one","name":"Oak",
                      "child_session_id":"child","mode":"rw"},
                    {"event":"subagent_spawn","session":"root","handle":"two","child_session_id":"other"}
                ]
            }));
            app.open_agent(0, true);
            let out = inspect(&ctx, &mut app, width, None);
            let (back, _) = button(&out, "Back to conversation").unwrap();
            let (stop, node) = button(&out, "Stop entire reply").unwrap();
            let scope = tr("Includes the main reply and all running sub-agents.");
            assert_ne!(back, stop);
            assert_eq!(node.description(), Some(scope));
            assert!(visible(&out, tr("Stop entire reply")) && visible(&out, scope));
            assert!(visible(
                &out,
                &format!("{} · {}", tr("Read-only view"), tr("Agent can edit files"))
            ));
            inspect(&ctx, &mut app, width, Some(back));
            assert!(!app.threads.inspecting() && app.conversation.busy());
            assert!(peer.next().is_none());
            app.open_agent(0, true);
            let out = inspect(&ctx, &mut app, width, None);
            let (stop, _) = button(&out, "Stop entire reply").unwrap();
            inspect(&ctx, &mut app, width, Some(stop));
            let (id, method, params) = peer.next().unwrap();
            assert_eq!(method, "interrupt");
            assert_eq!(params, json!({"session_id":"root","mode":"now"}));
            peer.reply(
                id,
                &method,
                Ok(json!({"session_id":"root","delivery":"accepted"})),
            );
            app.receive(&ctx);
            let pending = inspect(&ctx, &mut app, width, Some(stop));
            assert!(button(&pending, "Stopping…").unwrap().1.is_disabled());
            assert!(peer.next().is_none() && app.threads.inspecting());
            peer.push(bridge::Notice::Frame(json!({
                "event":"turn_end","session":"root","turn_id":"parent","reason":"interrupted"
            })));
            app.receive(&ctx);
            let ended = inspect(&ctx, &mut app, width, None);
            assert!(button(&ended, "Stopping…").is_none());
            assert!(button(&ended, "Stop entire reply").is_none());
            assert_eq!(app.draft, "unsent correction");
        }
    }

    #[test]
    fn subagent_inspection_uses_the_matching_parent_outcome_and_recorded_file_access() {
        let theme = Theme::new(Color32::BLUE, false, false);
        for (status, report_ok, expected) in [
            ("completed", true, "Succeeded"),
            ("completed", false, "Unverified"),
            ("aborted", false, "Interrupted"),
            ("failed", false, "Failed"),
        ] {
            let mut parent = Conversation::default();
            parent.attach(&json!({
                "session":{"session_id":"root"},"running":false,
                "replay":[
                    {"event":"turn_start","session":"root","turn_id":"parent"},
                    {"event":"subagent_spawn","session":"root","handle":"one","call_id":"c",
                        "child_session_id":"child","mode":"ro"},
                    {"event":"subagent_finish","session":"root","handle":"one","call_id":"c",
                        "status":status,"report_ok":report_ok},
                    {"event":"tool_result","session":"root","tool":"spawn","call_id":"c",
                        "status":"succeeded","executed":true},
                    {"event":"turn_end","session":"root","turn_id":"parent","reason":"done"}
                ]
            }));
            let mut inspector = Inspector::default();
            inspector.open(&parent, 0, true);
            let (label, _, mode) = inspector.task_status(&parent, theme).unwrap();
            assert_eq!(label, tr(expected));
            assert_eq!(mode, Some(tr("Agent has read-only file access")));
            inspector.stack[0].handle = "another".into();
            assert!(inspector.task_status(&parent, theme).is_none());
        }
    }

    #[test]
    fn reconnect_pauses_child_and_library_polls_until_attach_settles() {
        let ctx = Context::default();
        let (bridge, mut peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
        app.online = true;
        app.session = "root".into();
        app.conversation = root();
        app.open_agent(0, true);
        peer.push(bridge::Notice::Frame(json!({"event":bridge::RECONNECTED})));
        app.receive(&ctx);
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "attach");
        app.refresh_sessions();
        app.poll_library(&ctx);
        app.poll_thread(&ctx);
        assert!(peer.next().is_none());
        peer.reply(id, "attach", Err("refused".into()));
        app.receive(&ctx);
        app.poll_library(&ctx);
        app.poll_thread(&ctx);
        assert_eq!(peer.next().unwrap().1, "library");
        assert_eq!(peer.next().unwrap().1, "subagent_thread");
        assert!(peer.next().is_none());
    }

    #[test]
    fn subagent_inspection_loading_errors_do_not_change_the_task_outcome() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        fonts(&ctx);
        let (bridge, mut peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
        app.online = true;
        app.theme.motion = false;
        app.session = "root".into();
        app.conversation = root();
        app.open_agent(0, true);
        app.poll_thread(&ctx);
        let (id, _, _) = peer.next().unwrap();
        app.threads.receive(id, Err("fixture unavailable".into()));
        let out = inspect(&ctx, &mut app, 420., None);
        assert!(visible(&out, tr("Could not load sub-agent messages.")));
        assert!(visible(&out, tr("Running")) && !visible(&out, tr("Failed")));
        assert!(visible(&out, tr("Read-only view")));
        let (retry, _) = button(&out, "Reload messages").unwrap();
        inspect(&ctx, &mut app, 420., Some(retry));
        app.poll_thread(&ctx);
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(method, "subagent_thread");
        assert_eq!(params["child_session_id"], "child");
        app.threads.receive(
            id,
            Ok(json!({
                "session_id":"child","parent_session_id":"root","handle":"one",
                "finished":true,"last_event_n":22,"replay":[]
            })),
        );
        let done = inspect(&ctx, &mut app, 420., None);
        assert!(visible(&done, tr("Unverified")));
        assert!(button(&done, "Reload messages").is_none());
        app.conversation.frame(&json!({
            "event":"subagent_finish","session":"root","handle":"one","status":"failed"
        }));
        let failed = inspect(&ctx, &mut app, 420., None);
        assert!(visible(&failed, tr("Failed")));
        assert!(button(&failed, "Stop entire reply").is_some());
        assert!(app.conversation.active(1));
        assert!(peer.next().is_none());
    }

    #[test]
    fn twelve_running_agents_stay_readable_and_each_chip_opens_its_own() {
        for width in [320., 460., 900.] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            fonts(&ctx);
            let (bridge, _peer) = bridge::fixture::pair();
            let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
            app.theme.motion = false;
            let spawns: Vec<_> = (0..12)
                .map(|n| {
                    json!({"event":"subagent_spawn","session":"root","handle":format!("sub_{n}"),
                    "name":format!("Agent {n}"),"child_session_id":format!("child_{n}")})
                })
                .collect();
            app.conversation
                .attach(&json!({"session":{"session_id":"root","running":true},"replay":spawns}));
            let mut time = 0.;
            let mut strip = |app: &mut Desktop, ordinals: &[usize], events| {
                time += 0.1;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 54.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    CentralPanel::default()
                        .frame(Frame::NONE)
                        .show(ctx, |ui| app.active_agents_list(ui, ordinals, true));
                })
            };
            let all: Vec<usize> = (0..12).collect();
            strip(&mut app, &all, vec![]);
            let out = strip(&mut app, &all, vec![]);
            assert!(visible(&out, &format!("{} · 12", tr("Running"))));
            assert!(visible(&out, "Agent 0"), "names are not cut at {width}");
            assert!(!visible(&out, "Agent 11"));
            // A plain vertical wheel reaches the last agent.
            let wheel = vec![
                Event::PointerMoved(pos2(200., 27.)),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0., -9000.),
                    modifiers: Modifiers::NONE,
                },
            ];
            strip(&mut app, &all, wheel);
            for _ in 0..20 {
                strip(&mut app, &all, vec![]);
            }
            let out = strip(&mut app, &all, vec![]);
            assert!(visible(&out, "Agent 11"), "{width}");
            for n in &all {
                let name = format!("Agent {n}, {}", tr("Running"));
                let target = button(&out, &name).unwrap().0;
                let click = Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target,
                    data: None,
                });
                strip(&mut app, &all, vec![click]);
                assert_eq!(app.threads.stack[0].child, format!("child_{n}"));
            }
            // An agent that finishes during a click must not hand it over.
            app.threads.root();
            let at = |out: &FullOutput| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == "Agent 9" => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
            };
            let press = |pos, pressed| {
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]
            };
            strip(&mut app, &[9, 10], vec![]);
            let pos = at(&strip(&mut app, &[9, 10], vec![])).unwrap();
            strip(&mut app, &[9, 10], press(pos, true));
            strip(&mut app, &[10], press(pos, false));
            assert!(!app.threads.inspecting(), "the click began on Agent 9");
        }
    }

    fn root() -> Conversation {
        let mut c = Conversation::default();
        c.attach(&json!({"session":{"session_id":"root","running":true},"replay":[
            {"event":"subagent_spawn","session":"root","child_session_id":"child","handle":"one"},
            {"event":"subagent_spawn","session":"root","child_session_id":"other","handle":"two"}
        ]}));
        c
    }

    fn spawn_again(parent: &mut Conversation, handle: &str, child: &str) {
        let session = parent.session_id().to_owned();
        let turn = format!("next-{}", parent.agents().len());
        parent.frame(&json!({"event":"turn_start","session":session,"turn_id":turn}));
        parent.frame(&json!({
            "event":"subagent_spawn","session":session,"turn_id":turn,
            "handle":handle,"child_session_id":child
        }));
    }

    #[test]
    fn play_refreshes_an_open_child_from_its_cursor_even_with_a_late_final_page() {
        for late in [false, true] {
            let ctx = Context::default();
            let (bridge, mut peer) = bridge::fixture::pair();
            let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
            app.online = true;
            app.conversation = root();
            app.open_agent(0, true);
            app.poll_thread(&ctx);
            let (id, _, _) = peer.next().unwrap();
            let mut page = json!({
                "parent_session_id":"root","session_id":"child","handle":"one",
                "last_event_n":20,"finished":!late,"replay":[]
            });
            app.threads.receive(id, Ok(page.clone()));
            let stale = late.then(|| {
                app.threads.stack[0].due = Instant::now();
                app.poll_thread(&ctx);
                peer.next().unwrap().0
            });
            spawn_again(&mut app.conversation, "one", "child");
            app.poll_thread(&ctx);
            let (fresh, method, params) = peer.next().expect("resumed child poll");
            assert_eq!(method, "subagent_thread");
            assert_eq!(params["since_event_n"], 20);
            assert_eq!(app.threads.stack[0].ordinal, 2);
            page["finished"] = json!(true);
            if let Some(id) = stale {
                app.threads.receive(id, Ok(page.clone()));
                assert_eq!(app.threads.stack[0].pending, Some(fresh));
                assert!(!app.threads.stack[0].done);
            }
            page["last_event_n"] = json!(23);
            page["replay"] = json!([
                {"session":"child","event":"turn_start","turn_id":"resumed"},
                {"session":"child","event":"assistant","text":"New report"},
                {"session":"child","event":"turn_end","reason":"done"}
            ]);
            app.threads.receive(fresh, Ok(page));
            let view = &app.threads.stack[0];
            assert!(view.done);
            assert_eq!(view.transcript.latest_closed_turn(), Some("resumed"));
            app.poll_thread(&ctx);
            assert!(peer.next().is_none());
        }
    }

    #[test]
    fn only_a_new_spawn_matching_the_whole_thread_identity_wakes_the_inspector() {
        let mut parent = root();
        let mut inspector = Inspector::default();
        spawn_again(&mut parent, "one", "child");
        inspector.open(&parent, 0, true); // User selected the historical row.
        let thread = &mut inspector.stack[0];
        thread.done = true;
        thread.follow_resume(&parent);
        spawn_again(&mut parent, "one", "different");
        spawn_again(&mut parent, "different", "child");
        thread.follow_resume(&parent);
        thread.parent = "another".into();
        spawn_again(&mut parent, "one", "child");
        thread.follow_resume(&parent);
        assert!(thread.done);
        assert_eq!(thread.ordinal, 0);
    }

    #[test]
    fn switching_children_drops_late_frames_and_rejects_mismatched_cursors() {
        let root = root();
        let mut inspector = Inspector::default();
        inspector.open(&root, 0, true);
        inspector.stack[0].pending = Some(1);
        inspector.open(&root, 1, true);
        inspector.stack[0].pending = Some(2);
        inspector.receive(1, Err("stale".into()));
        assert_eq!(inspector.stack[0].pending, Some(2));
        assert!(inspector.stack[0].error.is_none());
        let mut page = json!({"session_id":"other","parent_session_id":"root","handle":"two","last_event_n":20,"replay":[]});
        inspector.receive(2, Ok(page.clone()));
        let thread = &mut inspector.stack[0];
        assert_eq!(thread.cursor, Some(20));
        assert_eq!(thread.transcript.session_id(), "other");
        page["last_event_n"] = json!(4);
        assert!(thread.apply(&page).is_err());
        page["last_event_n"] = json!(21);
        page["handle"] = json!("one");
        assert!(thread.apply(&page).is_err());
        assert_eq!(thread.cursor, Some(20));
        inspector.back();
        assert!(!inspector.inspecting() && root.busy());
    }

    #[test]
    fn nested_inspection_returns_to_its_parent_and_resets_on_attach() {
        let root = root();
        let mut inspector = Inspector::default();
        inspector.open(&root, 0, true);
        inspector.stack[0].apply(&json!({
            "session_id":"child","parent_session_id":"root","handle":"one","last_event_n":8,
            "replay":[{"session":"child","event":"subagent_spawn","child_session_id":"leaf","handle":"two"}]
        })).unwrap();
        inspector.open(&root, 0, false);
        assert_eq!(inspector.stack.len(), 2);
        assert_eq!(inspector.stack[1].parent, "child");
        assert_eq!(inspector.stack[1].child, "leaf");
        inspector.back();
        assert_eq!(inspector.stack[0].cursor, Some(8));
        inspector.attached("another");
        assert!(!inspector.inspecting() && !inspector.expanded);
    }
}

#[derive(Default)]
pub(super) struct Inspector {
    stack: Vec<Thread>,
    exiting: Option<Thread>,
    thread_gen: u64,
    pub expanded: bool,
    pub expand_on_attach: Option<String>,
    pub side_sheet: bool,
}

struct Thread {
    parent: String,
    handle: String,
    child: String,
    ordinal: usize,
    seen_agents: usize,
    name: String,
    transcript: Conversation,
    cursor: Option<u64>,
    pending: Option<u64>,
    due: Instant,
    done: bool,
    error: Option<String>,
}

impl Inspector {
    pub fn inspecting(&self) -> bool {
        !self.stack.is_empty()
    }

    pub fn blocking(&self) -> bool {
        self.inspecting() && !self.side_sheet
    }

    fn task_status(
        &self,
        root: &Conversation,
        theme: Theme,
    ) -> Option<(&'static str, Color32, Option<&'static str>)> {
        let (thread, ancestors) = self.stack.split_last()?;
        let parent = ancestors.last().map_or(root, |t| &t.transcript);
        let agent = parent.agents().get(thread.ordinal)?;
        if parent.session_id() != thread.parent
            || agent.session != thread.child
            || agent.handle != thread.handle
        {
            return None;
        }
        // A final transcript page also covers orphaned or interrupted
        // children. Only the parent's matching result can confirm success.
        let (status, _, color) = parent.agent_style(thread.ordinal, theme);
        let (status, color) = if thread.done && parent.active(thread.ordinal) {
            (tr("Unverified"), theme.muted)
        } else {
            (status, color)
        };
        Some((status, color, agent.file_access_label()))
    }

    pub fn back(&mut self) {
        if let Some(popped) = self.stack.pop() {
            if self.stack.is_empty() {
                self.exiting = Some(popped);
            } else {
                self.exiting = None;
            }
            self.thread_gen = self.thread_gen.wrapping_add(1);
        }
    }

    pub fn truncate(&mut self, len: usize) {
        if len == 0 {
            self.root();
            return;
        }
        if len < self.stack.len() {
            self.stack.truncate(len);
            self.exiting = None;
            self.thread_gen = self.thread_gen.wrapping_add(1);
        }
    }

    pub fn root(&mut self) {
        if let Some(last) = self.stack.pop() {
            self.stack.clear();
            self.exiting = Some(last);
            self.thread_gen = self.thread_gen.wrapping_add(1);
        }
    }

    pub fn clear_exiting(&mut self) {
        self.exiting = None;
    }

    pub fn attached(&mut self, sid: &str) {
        self.stack.clear();
        self.exiting = None;
        self.side_sheet = false;
        self.expanded = self.expand_on_attach.take().as_deref() == Some(sid);
    }

    fn open(&mut self, root: &Conversation, ordinal: usize, from_root: bool) {
        if from_root {
            self.stack.clear();
        }
        let parent = self.stack.last().map_or(root, |t| &t.transcript);
        let Some(agent) = parent.agents().get(ordinal) else {
            return;
        };
        self.exiting = None;
        self.stack.push(Thread {
            parent: parent.session_id().into(),
            child: agent.session.clone(),
            handle: agent.handle.clone(),
            ordinal,
            seen_agents: parent.agents().len(),
            name: agent.name.clone(),
            transcript: Conversation::child(&agent.objective),
            cursor: None,
            pending: None,
            due: Instant::now(),
            done: false,
            error: None,
        });
        self.thread_gen = self.thread_gen.wrapping_add(1);
        self.expanded = true;
    }

    fn restore_folds(&mut self, folds: &reasoning_folds::Folds) {
        if let Some(thread) = self.stack.last_mut() {
            thread
                .transcript
                .restore_folds(&thread.child, folds.choices(&thread.child));
        }
    }

    pub fn take_new_folds(&mut self) -> impl Iterator<Item = (&str, Vec<(String, bool)>)> {
        self.stack
            .iter_mut()
            .chain(&mut self.exiting)
            .map(|thread| (thread.child.as_str(), thread.transcript.take_new_folds()))
    }

    pub fn receive(&mut self, id: u64, result: Result<Value, String>) {
        // A parent may have an outstanding refresh when a grandchild opens.
        let Some(thread) = self.stack.iter_mut().find(|t| t.pending == Some(id)) else {
            return;
        };
        thread.pending = None;
        thread.error = result.and_then(|v| thread.apply(&v)).err();
        thread.due = Instant::now() + Duration::from_millis(550);
    }
}

impl Thread {
    // Play can resume this child in place while its inspector stays open.
    // Only follow spawns observed after opening, so selecting an older row
    // in the transcript still selects that row.
    fn follow_resume(&mut self, parent: &Conversation) {
        if self.parent != parent.session_id() || self.seen_agents == parent.agents().len() {
            return;
        }
        let start = self.seen_agents;
        self.seen_agents = parent.agents().len();
        if let Some((ordinal, _)) = parent
            .agents()
            .iter()
            .enumerate()
            .skip(start)
            .rfind(|(_, a)| a.session == self.child && a.handle == self.handle)
        {
            // Keep the journal cursor and scroll state. A late reply from the
            // previous attempt must not mark the new attempt as finished.
            self.ordinal = ordinal;
            self.pending = None;
            self.done = false;
            self.error = None;
            self.due = Instant::now();
        }
    }

    fn apply(&mut self, page: &Value) -> Result<(), String> {
        let next = page["last_event_n"].as_u64();
        if page["parent_session_id"] != self.parent
            || page["handle"] != self.handle
            || page["session_id"] != self.child
            || next < self.cursor
            || !page["replay"].is_array()
        {
            return Err(tr("Incomplete session snapshot.").into());
        }
        self.done = page["finished"] == true;
        self.transcript.thread_page(&self.child, page, self.done);
        self.cursor = next;
        Ok(())
    }
}

impl Desktop {
    pub(super) fn open_agent(&mut self, ordinal: usize, from_root: bool) {
        self.threads.open(&self.conversation, ordinal, from_root);
        self.threads.restore_folds(&self.folds);
        self.panel = None;
        self.focus = false;
    }

    pub(super) fn poll_thread(&mut self, ctx: &Context) {
        if self.scope.expected.is_some() {
            return;
        }
        if let Some(thread) = self.threads.stack.first_mut() {
            thread.follow_resume(&self.conversation);
        }
        let Some(view) = self.threads.stack.last_mut() else {
            return;
        };
        if !self.online || view.done || view.pending.is_some() || view.error.is_some() {
            return;
        }
        let wait = view.due.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            design::motion::request_repaint_if_visible(ctx, Some(wait));
            return;
        }
        let mut params =
            json!({"session_id":view.parent,"child_session_id":view.child,"handle":view.handle});
        if let Some(cursor) = view.cursor {
            params["since_event_n"] = json!(cursor);
        }
        match self.bridge.request("subagent_thread", params) {
            Ok(id) => view.pending = Some(id),
            Err(err) => view.error = Some(err),
        }
    }

    pub(super) fn thread_view(&mut self, ui: &mut Ui, side_sheet: bool, interactive: bool) {
        let t = self.theme;
        let gen = self.threads.thread_gen;
        let (stack_len, crumbs, top_snapshot) = if let Some(top) = self.threads.stack.last() {
            let crumbs: Vec<String> = self
                .threads
                .stack
                .iter()
                .map(|thread| thread.name.clone())
                .collect();
            (
                self.threads.stack.len(),
                crumbs,
                (top.parent.clone(), top.ordinal, top.name.clone()),
            )
        } else if let Some(exiting) = &self.threads.exiting {
            (
                1,
                vec![exiting.name.clone()],
                (
                    exiting.parent.clone(),
                    exiting.ordinal,
                    exiting.name.clone(),
                ),
            )
        } else {
            return;
        };
        let (parent, ordinal, name) = top_snapshot;
        let (status, color, file_access) = self
            .threads
            .task_status(&self.conversation, t)
            .unwrap_or((tr("Sub-agent"), t.muted, None));

        let mut back = false;
        let mut close = false;
        let mut stop_clicked = false;
        let mut nav: Option<usize> = None;

        ui.add_space(6.);
        ui.horizontal(|ui| {
            if !side_sheet {
                ui.add_space(8.);
            }
            if !side_sheet || stack_len > 1 {
                let destination = if stack_len > 1 {
                    tr("Back to parent sub-agent")
                } else {
                    tr("Back to conversation")
                };
                back = icon(ui, t, ic::ARROW_LEFT, destination).clicked();
            }
            let (r, _) = ui.allocate_exact_size(vec2(32., 32.), Sense::hover());
            agent_mark::paint(ui.painter(), r, &parent, ordinal, t);
            let reserve = if side_sheet { 48. } else { 8. };
            let title_budget = (ui.available_width() - reserve).max(24.);
            let title_font = ty::emphasized(ty::title_medium());
            let sub_w = ui
                .painter()
                .layout_no_wrap(status.into(), ty::body_medium(), color)
                .size()
                .x;
            let show_sub = title_budget > sub_w + 36.;
            let name_w = if show_sub {
                (title_budget - sub_w - 10.).max(24.)
            } else {
                title_budget
            };
            let elided_name = elide(ui.painter(), &name, title_font.clone(), name_w);
            let label = ui.label(RichText::new(&elided_name).font(title_font).color(t.text));
            if elided_name != name {
                label.on_hover_text(&name);
            }
            if show_sub {
                ui.label(RichText::new(status).font(ty::body_medium()).color(color));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if side_sheet {
                    close = icon(ui, t, ic::X, tr("Back to conversation")).clicked();
                }
            });
        });

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4., 2.);
            if !side_sheet || stack_len > 1 {
                if !side_sheet {
                    let conv = ui
                        .add(
                            Label::new(
                                RichText::new(tr("Conversation"))
                                    .font(ty::label_large())
                                    .color(t.primary),
                            )
                            .sense(Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if conv.clicked() {
                        nav = Some(0);
                    }
                    ui.label(RichText::new("›").font(ty::label_large()).color(t.muted));
                }
                for (i, crumb) in crumbs.iter().enumerate() {
                    let crumb = elide(ui.painter(), crumb, ty::label_large(), 120.);
                    if i > 0 {
                        ui.label(RichText::new("›").font(ty::label_large()).color(t.muted));
                    }
                    let is_current = i + 1 == crumbs.len();
                    if is_current {
                        ui.label(
                            RichText::new(crumb)
                                .font(ty::emphasized(ty::label_large()))
                                .color(t.text),
                        );
                    } else {
                        let r = ui
                            .add(
                                Label::new(
                                    RichText::new(crumb)
                                        .font(ty::label_large())
                                        .color(t.primary),
                                )
                                .sense(Sense::click()),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand);
                        if r.clicked() {
                            nav = Some(i + 1);
                        }
                    }
                }
                ui.label(RichText::new("·").color(t.muted));
            }
            let viewer = tr("Read-only view");
            let details = file_access.map_or_else(
                || viewer.to_owned(),
                |access| format!("{viewer} · {access}"),
            );
            ui.label(
                RichText::new(details)
                    .font(ty::body_medium())
                    .color(t.muted),
            );
        });
        if side_sheet {
            panels::subtitle(ui, t, tr("Messages go to the main conversation."));
        } else if self.conversation.busy() {
            stop_clicked = self.thread_stop_button(ui, interactive);
        }
        ui.add_space(4.);

        if interactive {
            if stop_clicked {
                self.stop();
            }
            if close {
                self.threads.root();
                ui.ctx().request_repaint();
                return;
            }
            if back {
                self.threads.back();
                ui.ctx().request_repaint();
                return;
            }
            if let Some(len) = nav {
                self.threads.truncate(len);
                ui.ctx().request_repaint();
                return;
            }
        }

        let Some(view) = self
            .threads
            .stack
            .last_mut()
            .or(self.threads.exiting.as_mut())
        else {
            return;
        };
        let switch_p = design::motion::Presence::sample(
            ui.ctx(),
            Id::new(("agent-thread-switch", gen)),
            true,
            t.motion,
            design::motion::PresenceSpec::FAST,
        );
        ui.set_opacity(ui.opacity() * switch_p.effects);
        if let Some(error) = &view.error {
            let retry = ui
                .horizontal_wrapped(|ui| {
                    ui.colored_label(t.error, tr("Could not load sub-agent messages."))
                        .on_hover_text(error);
                    ui.add_enabled_ui(self.online, |ui| {
                        icon(ui, t, ic::ARROW_CLOCKWISE, tr("Reload messages")).clicked()
                    })
                    .inner
                })
                .inner;
            if retry && interactive {
                view.error = None;
                view.due = Instant::now();
                ui.ctx().request_repaint();
            }
        }
        view.transcript.configure(
            self.prefs.smooth && t.motion,
            self.prefs.summaries,
            self.prefs.expand_tools,
        );
        view.transcript
            .set_reasoning_view(self.prefs.reasoning_view);
        if view.transcript.session_id().is_empty() && view.error.is_none() {
            design::motion::waiting(ui, t, tr("Waiting for Kepik…"));
        } else if let Some(MessageAction::OpenAgent(n)) = view.transcript.show(ui, &t, false) {
            if interactive {
                self.open_agent(n, false);
                ui.ctx().request_repaint();
            }
        }
    }

    fn thread_stop_button(&self, ui: &mut Ui, interactive: bool) -> bool {
        let t = self.theme;
        let pending = self.stopping();
        let enabled = interactive
            && self.online
            && !pending
            && !self.session.is_empty()
            && self.conversation.session_id() == self.session;
        let stop = tr("Stop entire reply");
        let label = if pending { tr("Stopping…") } else { stop };
        let scope = tr("Includes the main reply and all running sub-agents.");
        let width = ui.available_width();
        let text_width = ui
            .painter()
            .layout_no_wrap(stop.into(), ty::emphasized(ty::label_large()), t.text)
            .size()
            .x;
        let button_width = (text_width + 56.).min(width);
        let glyph = if text_width + 43. <= width {
            ic::STOP
        } else {
            ""
        };
        let button = |ui: &mut Ui| {
            ui.add_enabled_ui(enabled, |ui| {
                let response =
                    design::control(ui, t, glyph, label, Kind::Stop, vec2(button_width, 44.));
                ui.ctx()
                    .accesskit_node_builder(response.id, |node| node.set_description(scope));
                response.clicked()
            })
            .inner
        };
        // A delayed release on a previous turn must not stop its successor.
        ui.push_id(
            (
                "thread-stop",
                &self.session,
                self.conversation.latest_turn(),
            ),
            |ui| {
                if width < button_width + 132. {
                    let clicked = button(ui);
                    panels::subtitle(ui, t, scope);
                    clicked
                } else {
                    ui.horizontal(|ui| {
                        let clicked = button(ui);
                        panels::subtitle(ui, t, scope);
                        clicked
                    })
                    .inner
                }
            },
        )
        .inner
    }

    pub(super) fn active_agents_list(
        &mut self,
        ui: &mut Ui,
        ordinals: &[usize],
        interactive: bool,
    ) {
        let t = self.theme;
        let mut selected = None;
        // A plain mouse wheel moves the strip too.
        ui.style_mut().always_scroll_the_only_direction = true;
        ScrollArea::horizontal()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add_space(10.);
                    let mut title = tr("Running").to_owned();
                    if ordinals.len() > 1 {
                        title.push_str(&format!(" · {}", ordinals.len()));
                    }
                    ui.label(RichText::new(title).color(t.muted).font(ty::body_medium()));
                    for &n in ordinals {
                        let Some(agent) = self.conversation.agents().get(n) else {
                            continue;
                        };
                        let width = ui
                            .painter()
                            .layout_no_wrap(
                                agent.name.clone(),
                                ty::emphasized(ty::label_large()),
                                t.text,
                            )
                            .size()
                            .x;
                        // The others move when an agent finishes. A click must
                        // stay with the agent it started on.
                        let width = (width + 60.).min(170.);
                        let chip = ui.push_id(n, |ui| {
                            agent_button(ui, t, &self.conversation, n, false, width)
                        });
                        if chip.inner.clicked() && interactive {
                            selected = Some(n);
                        }
                    }
                });
            });
        if let Some(n) = selected {
            self.open_agent(n, true);
        }
    }

    pub(super) fn agent_list(&self, ui: &mut Ui) -> Option<usize> {
        let mut open = None;
        let current = self.threads.stack.first().map(|t| t.ordinal);
        for n in 0..self.conversation.agents().len() {
            ui.horizontal(|ui| {
                ui.add_space(16.);
                if agent_button(
                    ui,
                    self.theme,
                    &self.conversation,
                    n,
                    current == Some(n),
                    ui.available_width(),
                )
                .clicked()
                {
                    open = Some(n);
                }
            });
        }
        open
    }
}

fn agent_button(
    ui: &mut Ui,
    t: Theme,
    root: &Conversation,
    n: usize,
    selected: bool,
    width: f32,
) -> Response {
    let a = &root.agents()[n];
    let (label, glyph, color) = root.agent_style(n, t);
    let (r, response) = ui.allocate_exact_size(vec2(width, 48.), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Button,
            response.enabled(),
            selected,
            format!("{}, {label}", a.name),
        )
    });
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    if !a.objective.is_empty() {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(a.task_description())
        });
    }
    if ui.is_rect_visible(r) {
        let p = ui.painter();
        let state = design::Interaction::sample(&response, t);
        let radius = shape::button(Kind::Plain, r.height(), state.press);
        if selected {
            p.rect_filled(r, radius, t.accent);
        }
        let ink = if selected { t.on_accent } else { t.primary };
        state.paint(p, r, radius, ink, ink);
        let mark = Rect::from_center_size(r.left_center() + vec2(21., 0.), vec2(30., 30.));
        agent_mark::interactive(p, mark, root.session_id(), n, t, &response);
        let status = width > 180.;
        let name = elide(
            p,
            &a.name,
            ty::emphasized(ty::label_large()),
            width - if status { 76. } else { 48. },
        );
        p.text(
            r.left_center() + vec2(42., 0.),
            Align2::LEFT_CENTER,
            name,
            ty::emphasized(ty::label_large()),
            if selected { t.on_accent } else { t.text },
        );
        if status {
            p.text(
                r.right_center() - vec2(16., 0.),
                Align2::CENTER_CENTER,
                glyph,
                symbol(16.),
                if selected { t.on_accent } else { color },
            );
        }
    }
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(a.hint(label))
}
