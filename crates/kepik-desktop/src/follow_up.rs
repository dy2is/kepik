//! Follow-ups use the actor's durable queue. Only the daemon can mark a
//! message delivered. A normal send never requests cancellation.
use super::*;
use design::{icon_button, icons as ic, type_scale, Kind};

#[derive(Default)]
pub(crate) struct Queue {
    revision: u64,
    waiting: Vec<Entry>,
}

struct Entry {
    id: String,
    text: String,
    claimed: bool,
}

impl Queue {
    pub(crate) fn update(&mut self, value: &Value) {
        let Some(items) = value["queue"].as_array() else {
            return;
        };
        self.revision = self.revision.wrapping_add(1);
        self.waiting = items
            .iter()
            .filter_map(|item| {
                let state = item["state"].as_str()?;
                if !matches!(state, "queued" | "injecting") {
                    return None;
                }
                Some(Entry {
                    id: item["qid"].as_str().filter(|id| !id.is_empty())?.into(),
                    text: item["text"].as_str()?.into(),
                    claimed: state == "injecting",
                })
            })
            .collect();
    }
}

pub(super) struct Pending {
    session: String,
    revision: u64,
    action: Action,
}

enum Action {
    Send { client_id: String, text: String },
    Cancel { id: String },
}

impl Desktop {
    pub(super) fn play_target(&self) -> Option<&str> {
        if self.conversation.can_resume(&self.session)
            && self.draft.is_empty()
            && self.pending_override.is_none()
            && !self.session.is_empty()
        {
            self.conversation.latest_closed_turn()
        } else {
            None
        }
    }

    pub(super) fn ready_to_send(&self) -> bool {
        !self.threads.blocking()
            && self.online
            && !self.controls_locked()
            && !self.override_indeterminate_block
            && !self.conversation.blocked()
            && !self.stopping
            && !self.send_on_attach
            && self.edit_draft.is_none()
            && (!self.draft.trim().is_empty() || self.play_target().is_some())
            && (!self.conversation.busy()
                || (!self.session.is_empty()
                    && self.pending_override.is_none()
                    && self.conversation.can_follow_up(&self.session)))
    }

    pub(super) fn send_follow_up(&mut self) {
        let client_id = format!("desktop-{}", uuid::Uuid::new_v4());
        let Some(id) = self.request(
            "queue",
            json!({
                "session_id":self.session, "text":self.draft, "mode":"seam",
                "reconciliation":"merge_queued_followup", "cqid":client_id,
            }),
        ) else {
            return;
        };
        self.submitting = Some(id);
        self.follow_up = Some(Pending {
            session: self.session.clone(),
            revision: self.conversation.queue.revision,
            action: Action::Send {
                client_id,
                text: self.draft.clone(),
            },
        });
    }

    fn remove_follow_up(&mut self, qid: String) {
        if !self.online
            || self.controls_locked()
            || self.threads.blocking()
            || !self
                .conversation
                .queue
                .waiting
                .iter()
                .any(|entry| entry.id == qid && !entry.claimed)
        {
            return;
        }
        let Some(id) = self.request("queue_cancel", json!({"session_id":self.session,"qid":qid}))
        else {
            return;
        };
        self.submitting = Some(id);
        self.follow_up = Some(Pending {
            session: self.session.clone(),
            revision: self.conversation.queue.revision,
            action: Action::Cancel { id: qid },
        });
    }

    pub(super) fn follow_up_reply(&mut self, id: u64, method: &str, result: Result<Value, String>) {
        if self.submitting != Some(id)
            || !self.follow_up.as_ref().is_some_and(|p| {
                p.session == self.session
                    && matches!(
                        (&p.action, method),
                        (Action::Send { .. }, "queue") | (Action::Cancel { .. }, "queue_cancel")
                    )
            })
        {
            return;
        }
        let pending = self.follow_up.take().expect("checked above");
        self.submitting = None;
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                self.error = error;
                self.focus = true;
                return;
            }
        };
        let confirmed = reply["accepted"] == true
            && match &pending.action {
                Action::Send { client_id, .. } => {
                    reply["session_id"] == self.session
                        && reply["cqid"] == *client_id
                        && reply["qid"].as_str().is_some_and(|x| !x.is_empty())
                        && matches!(
                            reply["delivery"].as_str(),
                            Some("queued" | "promoted" | "duplicate")
                        )
                }
                Action::Cancel { id } => reply["qid"] == *id,
            };
        if !confirmed {
            self.error =
                tr("Delivery is uncertain. Reload this conversation before sending again.").into();
            self.override_indeterminate_block = true;
            return;
        }
        // An injection can overtake its acknowledgement on the socket.
        // Never use an older response to resurrect a delivered queue item.
        if self.conversation.queue.revision == pending.revision {
            self.conversation.queue.update(&reply);
        }
        if let Action::Send { text, .. } = pending.action {
            self.release_follow_up(&text);
        }
        self.focus = true;
    }

    fn release_follow_up(&mut self, text: &str) {
        if self.draft == text {
            self.editor = Default::default();
            self.draft.clear();
        }
    }

    /// Lost acknowledgement: reconcile the exact submission against its own
    /// session. Never replay it or clear unrelated text after reconnecting.
    pub(super) fn reconcile_follow_up(&mut self, snapshot: &Value) {
        if self.submitting.is_some() {
            return;
        }
        let Some(pending) = self.follow_up.take() else {
            return;
        };
        if pending.session != self.session {
            return;
        }
        if let Action::Send { client_id, text } = pending.action {
            if snapshot["queue"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| {
                    item["cqid"] == client_id
                        && matches!(
                            item["state"].as_str(),
                            Some("queued" | "injecting" | "promoted" | "injected")
                        )
                })
            {
                self.release_follow_up(&text);
            }
        }
    }

    pub(super) fn follow_up_height(&self) -> f32 {
        let n = self.conversation.queue.waiting.len();
        if n == 0 {
            0.
        } else if n == 1 {
            52.
        } else {
            let rows = n as f32 * 32. + (n.saturating_sub(1) as f32) * 2.;
            (6. + 24. + 2. + rows + 6.).min(132.)
        }
    }

    pub(super) fn follow_up_bar(&mut self, ui: &mut Ui, rect: &mut Rect) {
        let h = self.follow_up_height();
        if h <= 0. {
            return;
        }
        let queue = &self.conversation.queue.waiting;
        let t = self.theme;
        let card = Rect::from_min_size(rect.left_top(), vec2(rect.width(), h));
        rect.min.y = card.bottom();
        let can_cancel = self.online && !self.controls_locked() && !self.threads.blocking();
        let mut cancel = None;

        if queue.len() == 1 {
            let entry = &queue[0];
            let label = if entry.claimed {
                tr("Sending follow-up…")
            } else {
                tr("Queued")
            };
            // A queue advance during a press must not cancel the next message.
            let key = format!("follow-up/{}/{}", self.session, entry.id);
            workspace::area(ui, &key, card, |ui| {
                let progress = design::motion::Spring::FastEffects.sample(
                    ui.ctx(),
                    ui.id().with("claimed"),
                    entry.claimed,
                    t.motion,
                );
                ui.painter().rect(
                    card,
                    design::shape::LARGE,
                    t.container.lerp_to_gamma(t.accent, progress),
                    Stroke::new(1.0_f32, t.outline),
                    StrokeKind::Inside,
                );
                let ink = if entry.claimed { t.on_accent } else { t.text };
                let status = if entry.claimed {
                    t.on_accent
                } else {
                    t.primary
                };
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.;
                    ui.add_space(10.);
                    ui.label(
                        RichText::new(if entry.claimed { ic::SEND } else { ic::CLOCK })
                            .font(design::symbol(20.))
                            .color(status),
                    );
                    ui.label(
                        RichText::new(label)
                            .font(type_scale::emphasized(type_scale::label_large()))
                            .color(status),
                    );
                    let font = type_scale::body_medium();
                    let reserve = if entry.claimed { 16. } else { 58. };
                    let w = (ui.available_width() - reserve).max(1.);
                    let text = workspace::middle_elide(ui.painter(), &entry.text, font.clone(), w);
                    let preview = ui.add_sized(
                        vec2(w, 44.),
                        Label::new(RichText::new(text).font(font).color(ink)).truncate(),
                    );
                    ui.ctx().accesskit_node_builder(preview.id, |node| {
                        node.set_label(entry.text.as_str())
                    });
                    preview.on_hover_text(&entry.text);
                    if !entry.claimed {
                        ui.add_enabled_ui(can_cancel, |ui| {
                            if icon_button(
                                ui,
                                t,
                                ic::X,
                                tr("Remove queued message"),
                                Kind::Plain,
                                Vec2::splat(48.),
                            )
                            .clicked()
                            {
                                cancel = Some(entry.id.clone());
                            }
                        });
                    }
                });
            });
        } else {
            let key = format!("follow-up-queue/{}", self.session);
            workspace::area(ui, &key, card, |ui| {
                ui.painter().rect(
                    card,
                    design::shape::LARGE,
                    t.container,
                    Stroke::new(1.0_f32, t.outline),
                    StrokeKind::Inside,
                );
                let inner = card.shrink2(vec2(10., 5.));
                workspace::area(ui, "follow-up-inner", inner, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.;
                    ui.horizontal(|ui| {
                        ui.set_height(22.);
                        ui.spacing_mut().item_spacing.x = 6.;
                        ui.label(
                            RichText::new(ic::CLOCK)
                                .font(design::symbol(16.))
                                .color(t.primary),
                        );
                        ui.label(
                            RichText::new(format!("{} ({})", tr("Queued"), queue.len()))
                                .font(type_scale::emphasized(type_scale::label_medium()))
                                .color(t.primary),
                        );
                    });
                    ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                    ScrollArea::vertical()
                        .id_salt(("follow-up-list", &self.session))
                        .animated(t.motion)
                        .max_height((inner.height() - 24.).max(32.))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.;
                            for (index, entry) in queue.iter().enumerate() {
                                ui.push_id(&entry.id, |ui| {
                                    let (row_rect, _) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 32.),
                                        Sense::hover(),
                                    );
                                    let progress = design::motion::Spring::FastEffects.sample(
                                        ui.ctx(),
                                        ui.id().with("claimed"),
                                        entry.claimed,
                                        t.motion,
                                    );
                                    if progress > 0. {
                                        ui.painter().rect_filled(
                                            row_rect,
                                            design::shape::SMALL,
                                            t.high.lerp_to_gamma(t.accent, progress),
                                        );
                                    }
                                    let ink = if entry.claimed { t.on_accent } else { t.text };
                                    let badge_ink =
                                        if entry.claimed { t.on_accent } else { t.muted };
                                    let badge = if entry.claimed {
                                        tr("Sending…").to_owned()
                                    } else {
                                        format!("#{}", index + 1)
                                    };
                                    workspace::area(ui, &entry.id, row_rect, |ui| {
                                        ui.horizontal_centered(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.;
                                            ui.add_space(4.);
                                            ui.label(
                                                RichText::new(badge)
                                                    .font(type_scale::emphasized(
                                                        type_scale::label_medium(),
                                                    ))
                                                    .color(badge_ink),
                                            );
                                            let font = type_scale::body_medium();
                                            let reserve = if entry.claimed { 8. } else { 40. };
                                            let w = (ui.available_width() - reserve).max(1.);
                                            let text = workspace::middle_elide(
                                                ui.painter(),
                                                &entry.text,
                                                font.clone(),
                                                w,
                                            );
                                            let preview = ui.add_sized(
                                                vec2(w, 30.),
                                                Label::new(
                                                    RichText::new(text).font(font).color(ink),
                                                )
                                                .truncate(),
                                            );
                                            ui.ctx().accesskit_node_builder(preview.id, |node| {
                                                node.set_label(entry.text.as_str())
                                            });
                                            preview.on_hover_text(&entry.text);
                                            if !entry.claimed {
                                                ui.add_enabled_ui(can_cancel, |ui| {
                                                    if icon_button(
                                                        ui,
                                                        t,
                                                        ic::X,
                                                        tr("Remove queued message"),
                                                        Kind::Plain,
                                                        Vec2::splat(32.),
                                                    )
                                                    .clicked()
                                                    {
                                                        cancel = Some(entry.id.clone());
                                                    }
                                                });
                                            }
                                        });
                                    });
                                });
                            }
                        });
                });
            });
        }
        if let Some(qid) = cancel {
            self.remove_follow_up(qid)
        }
    }
}

#[test]
fn queued_cancel_tracks_message_identity_at_compact_width() {
    let (bridge, _peer) = bridge::fixture::pair();
    let ctx = Context::default();
    ctx.enable_accesskit();
    fonts(&ctx);
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.session = "test".into();
    app.theme.motion = false;
    let mut frame = |id: &str, state: &str| {
        let text = "Long queued message ".repeat(20);
        app.conversation
            .queue
            .update(&json!({"queue":[{"qid":id,"text":text,"state":state}]}));
        let mut right = 0.;
        let out = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let mut rect = Rect::from_min_size(ui.max_rect().min, vec2(320., 160.));
                right = rect.right();
                app.follow_up_bar(ui, &mut rect);
            });
        });
        let tree = out.platform_output.accesskit_update.unwrap();
        tree.nodes
            .into_iter()
            .find(|(_, n)| n.label() == Some(tr("Remove queued message")))
            .map(|(id, n)| {
                let bounds = n.bounds().unwrap();
                assert!(
                    bounds.x1 - bounds.x0 >= 47.99
                        && bounds.y1 - bounds.y0 >= 47.99
                        && bounds.x1 <= f64::from(right)
                );
                id
            })
    };
    let first = frame("a", "queued").unwrap();
    assert_eq!(frame("a", "queued"), Some(first));
    assert_ne!(frame("b", "queued").unwrap(), first);
    assert!(frame("b", "injecting").is_none());
}
