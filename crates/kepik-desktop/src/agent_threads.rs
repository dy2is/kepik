//! Inspect children on the parent's existing socket. The editor, stream,
//! interrupt target and saved draft always belong to the attached root.
use super::*;
use crate::design::{elide, icon, icons as ic, shape, symbol, type_scale as ty, Kind};
use conversation::MessageAction;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> Conversation {
        let mut c = Conversation::default();
        c.attach(&json!({"session":{"session_id":"root","running":true},"replay":[
            {"event":"subagent_spawn","session":"root","child_session_id":"child","handle":"one"},
            {"event":"subagent_spawn","session":"root","child_session_id":"other","handle":"two"}
        ]}));
        c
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
        self.panel = None;
        self.focus = false;
    }

    pub(super) fn poll_thread(&mut self, ctx: &Context) {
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
                back = icon(ui, t, ic::ARROW_LEFT, tr("Back")).clicked();
            }
            let (r, _) = ui.allocate_exact_size(vec2(32., 32.), Sense::hover());
            agent_mark::paint(ui.painter(), r, &parent, ordinal, t);
            let reserve = if side_sheet || self.conversation.busy() {
                48.
            } else {
                8.
            };
            let title_budget = (ui.available_width() - reserve).max(24.);
            let title_font = ty::emphasized(ty::title_medium());
            let sub_w = ui
                .painter()
                .layout_no_wrap(tr("Sub-agent").into(), ty::body_medium(), t.muted)
                .size()
                .x;
            let show_sub = title_budget > sub_w + 96.;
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
                ui.label(
                    RichText::new(tr("Sub-agent"))
                        .font(ty::body_medium())
                        .color(t.muted),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if side_sheet {
                    close = icon(ui, t, ic::X, tr("Close")).clicked();
                } else if self.conversation.busy() {
                    ui.add_enabled_ui(!self.stopping && self.online, |ui| {
                        let tip = if self.stopping {
                            tr("Stopping…")
                        } else {
                            tr("Stop this turn")
                        };
                        stop_clicked =
                            design::icon_button(ui, t, ic::STOP, tip, Kind::Stop, Vec2::splat(40.))
                                .clicked();
                    });
                }
            });
        });

        if !side_sheet || stack_len > 1 {
            ui.horizontal_wrapped(|ui| {
                if !side_sheet {
                    ui.add_space(12.);
                }
                ui.spacing_mut().item_spacing = vec2(4., 2.);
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
            });
            ui.add_space(4.);
        }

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
                    ui.colored_label(t.error, error);
                    icon(ui, t, ic::ARROW_CLOCKWISE, tr("Try again")).clicked()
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
        if view.transcript.session_id().is_empty() && view.error.is_none() {
            design::motion::waiting(ui, t, tr("Waiting for Kepik…"));
        } else if let Some(MessageAction::OpenAgent(n)) = view.transcript.show(ui, &t, false) {
            if interactive {
                self.open_agent(n, false);
                ui.ctx().request_repaint();
            }
        }
    }

    pub(super) fn active_agents_list(
        &mut self,
        ui: &mut Ui,
        ordinals: &[usize],
        interactive: bool,
    ) {
        let t = self.theme;
        let mut selected = None;
        ScrollArea::horizontal()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add_space(10.);
                    ui.label(
                        RichText::new(tr("Running"))
                            .color(t.muted)
                            .font(ty::body_medium()),
                    );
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
                        if agent_button(
                            ui,
                            t,
                            &self.conversation,
                            n,
                            false,
                            (width + 60.).min(170.),
                        )
                        .clicked()
                            && interactive
                        {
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
        .on_hover_text(format!("{} · {label}\n{}", a.name, a.objective))
}
