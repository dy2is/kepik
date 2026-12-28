//! Follow-ups use the actor's durable queue. Only the daemon can mark a
//! message delivered. A normal send never requests cancellation.
use super::*;
use design::{icon_button, icons as ic, type_scale, Kind};

#[derive(Default)]
pub(crate) struct Queue {
    revision: u64,
    waiting: Vec<Entry>,
}

#[derive(Clone)]
struct Entry {
    id: String,
    text: String,
    claimed: bool,
}

#[derive(Clone)]
struct FollowUpSnapshot {
    session: String,
    entries: Vec<Entry>,
}

fn queue_natural_height(n: usize) -> f32 {
    if n == 0 {
        0.
    } else if n == 1 {
        52.
    } else {
        let rows = n as f32 * 32. + (n.saturating_sub(1) as f32) * 2.;
        (6. + 24. + 2. + rows + 6.).min(132.)
    }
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
                let raw_text = item["text"].as_str().filter(|s| !s.trim().is_empty());
                let attachments = item["attachments"].as_array();
                let att_count = attachments.map_or(0, Vec::len);
                let label = match (raw_text, att_count) {
                    (Some(text), 0) => text.to_owned(),
                    (Some(text), n) => format!("{} (+{n})", text.trim()),
                    (None, 0) => return None,
                    (None, 1) => attachments?
                        .iter()
                        .find_map(|a| a["name"].as_str().filter(|s| !s.is_empty()))?
                        .to_owned(),
                    (None, n) => {
                        let first = attachments?
                            .iter()
                            .find_map(|a| a["name"].as_str().filter(|s| !s.is_empty()))?;
                        format!("{first} (+{})", n - 1)
                    }
                };
                Some(Entry {
                    id: item["qid"].as_str().filter(|id| !id.is_empty())?.into(),
                    text: label,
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
    Send {
        client_id: String,
        text: String,
        attachment_ids: Vec<String>,
    },
    Cancel {
        id: String,
    },
}

impl Desktop {
    pub(super) fn play_target(&self) -> Option<&str> {
        if self.conversation.can_resume(&self.session)
            && self.draft.is_empty()
            && self.attachments.is_empty()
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
            && self.permissions.error.is_empty()
            && !self.controls_locked()
            && !self.override_indeterminate_block
            && !self.conversation.blocked()
            && !self.stopping
            && !self.send_on_attach
            && self.edit_draft.is_none()
            && (self.attachments.is_empty() || self.pending_override.is_none())
            && (!self.draft.trim().is_empty()
                || !self.attachments.is_empty()
                || self.play_target().is_some())
            && (!self.conversation.busy()
                || (!self.session.is_empty()
                    && self.pending_override.is_none()
                    && self.conversation.can_follow_up(&self.session)))
    }

    pub(super) fn send_follow_up(&mut self) {
        let client_id = format!("desktop-{}", uuid::Uuid::new_v4());
        let mut params = json!({
            "session_id":self.session, "text":self.draft, "mode":"seam",
            "reconciliation":"merge_queued_followup", "cqid":client_id,
        });
        self.include_attachments(&mut params);
        let Some(id) = self.request("queue", params) else {
            return;
        };
        self.submitting = Some(id);
        self.follow_up = Some(Pending {
            session: self.session.clone(),
            revision: self.conversation.queue.revision,
            action: Action::Send {
                client_id,
                text: self.draft.clone(),
                attachment_ids: self.attachments.iter().map(|a| a.id.clone()).collect(),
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
        if let Action::Send {
            text,
            attachment_ids,
            ..
        } = pending.action
        {
            self.release_follow_up(&text, &attachment_ids);
        }
        self.focus = true;
    }

    fn release_follow_up(&mut self, text: &str, attachment_ids: &[String]) {
        self.attachments.retain(|a| !attachment_ids.contains(&a.id));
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
        if let Action::Send {
            client_id,
            text,
            attachment_ids,
        } = pending.action
        {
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
                self.release_follow_up(&text, &attachment_ids);
            }
        }
    }

    fn follow_up_retained(
        &self,
        ctx: &Context,
    ) -> Option<design::motion::Retained<FollowUpSnapshot>> {
        let current = (!self.conversation.queue.waiting.is_empty()).then(|| FollowUpSnapshot {
            session: self.session.clone(),
            entries: self.conversation.queue.waiting.clone(),
        });
        design::motion::retain(
            ctx,
            Id::new(("follow-up-bar", &self.session)),
            current.as_ref(),
            self.theme.motion,
            design::motion::PresenceSpec::FAST,
        )
    }

    pub(super) fn follow_up_height(&self, ctx: &Context) -> f32 {
        let Some(retained) = self.follow_up_retained(ctx) else {
            return 0.;
        };
        let natural = queue_natural_height(retained.value.entries.len());
        if retained.presence.active {
            natural
        } else {
            (natural * retained.presence.spatial.clamp(0., 1.)).round()
        }
    }

    pub(super) fn follow_up_bar(&mut self, ui: &mut Ui, rect: &mut Rect) {
        let Some(retained) = self.follow_up_retained(ui.ctx()) else {
            return;
        };
        let presence = retained.presence;
        let natural_h = queue_natural_height(retained.value.entries.len());
        let k = presence.spatial.clamp(0., 1.);
        let h = if presence.active {
            natural_h
        } else {
            (natural_h * k).round()
        };
        if h <= 0. {
            return;
        }
        let slide_y = if presence.active { 6. * (1. - k) } else { 0. };
        let queue = &retained.value.entries;
        let queue_session = &retained.value.session;
        let t = self.theme;
        let card = Rect::from_min_size(rect.left_top(), vec2(rect.width(), h));
        let full_card = Rect::from_min_size(
            rect.left_top() + vec2(0., slide_y),
            vec2(rect.width(), natural_h),
        );
        rect.min.y = card.bottom();
        let can_cancel = presence.interactive
            && self.online
            && !self.controls_locked()
            && !self.threads.blocking();
        let mut cancel = None;

        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("follow-up-presence", queue_session))
                .max_rect(full_card),
            |ui| {
                if !presence.active {
                    ui.set_clip_rect(ui.clip_rect().intersect(card));
                }
                presence.apply(ui);
                if queue.len() == 1 {
                    let entry = &queue[0];
                    let label = if entry.claimed {
                        tr("Sending follow-up…")
                    } else {
                        tr("Queued")
                    };
                    // A queue advance during a press must not cancel the next message.
                    let key = format!("follow-up/{queue_session}/{}", entry.id);
                    workspace::area(ui, &key, full_card, |ui| {
                        let progress = design::motion::Spring::FastEffects.sample(
                            ui.ctx(),
                            ui.id().with("claimed"),
                            entry.claimed,
                            t.motion,
                        );
                        ui.painter().rect(
                            full_card,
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
                            let text =
                                workspace::middle_elide(ui.painter(), &entry.text, font.clone(), w);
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
                    let key = format!("follow-up-queue/{queue_session}");
                    workspace::area(ui, &key, full_card, |ui| {
                        ui.painter().rect(
                            full_card,
                            design::shape::LARGE,
                            t.container,
                            Stroke::new(1.0_f32, t.outline),
                            StrokeKind::Inside,
                        );
                        let inner = full_card.shrink2(vec2(10., 5.));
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
                                .id_salt(("follow-up-list", queue_session))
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
                                            let progress = design::motion::Spring::FastEffects
                                                .sample(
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
                                            let ink =
                                                if entry.claimed { t.on_accent } else { t.text };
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
                                                    let reserve =
                                                        if entry.claimed { 8. } else { 40. };
                                                    let w =
                                                        (ui.available_width() - reserve).max(1.);
                                                    let text = workspace::middle_elide(
                                                        ui.painter(),
                                                        &entry.text,
                                                        font.clone(),
                                                        w,
                                                    );
                                                    let preview = ui.add_sized(
                                                        vec2(w, 30.),
                                                        Label::new(
                                                            RichText::new(text)
                                                                .font(font)
                                                                .color(ink),
                                                        )
                                                        .truncate(),
                                                    );
                                                    ui.ctx().accesskit_node_builder(
                                                        preview.id,
                                                        |node| node.set_label(entry.text.as_str()),
                                                    );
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
            },
        );
        if let Some(qid) = cancel {
            if presence.interactive {
                self.remove_follow_up(qid);
            }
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

#[test]
fn queue_formats_attachment_only_and_mixed_labels() {
    let mut queue = Queue::default();
    queue.update(&json!({
        "queue": [
            {"qid": "q1", "text": "Plain text", "state": "queued"},
            {
                "qid": "q2",
                "text": "",
                "state": "queued",
                "attachments": [{"name": "spec.pdf"}]
            },
            {
                "qid": "q3",
                "text": "   ",
                "state": "queued",
                "attachments": [{"name": "a.png"}, {"name": "b.png"}, {"name": "c.png"}]
            },
            {
                "qid": "q4",
                "text": "Compare these",
                "state": "queued",
                "attachments": [{"name": "a.csv"}, {"name": "b.csv"}]
            }
        ]
    }));
    let labels: Vec<&str> = queue.waiting.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(
        labels,
        vec!["Plain text", "spec.pdf", "a.png (+2)", "Compare these (+2)",]
    );
}
