//! Follow-ups use the actor's durable queue. Only the daemon can mark a
//! message delivered. A normal send never requests cancellation.
use super::*;
use design::{icon_button, icons as ic, type_scale, Kind};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Queue {
    revision: u64,
    waiting: Vec<Entry>,
}

#[derive(Clone)]
struct Entry {
    id: String,
    client_id: Option<Arc<str>>,
    text: String,
    claimed: bool,
    failure: Option<Arc<FailedFollowUp>>,
}

// Labels are cloned for retained animation and measured on every frame.
// Bound them once, keeping the complete failed draft separately for restore.
fn queue_label(text: &str, extra: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    const PREVIEW_BYTES: usize = 256;
    let mut label = if text.len() <= PREVIEW_BYTES {
        text.to_owned()
    } else {
        let end = text
            .grapheme_indices(true)
            .take_while(|(start, _)| *start <= PREVIEW_BYTES)
            .last()
            .map_or(0, |(start, _)| start);
        format!("{}…", &text[..end])
    };
    if extra > 0 {
        label.push_str(&format!(" (+{extra})"));
    }
    label
}

struct FailedFollowUp {
    session: String,
    draft: String,
    attachments: Vec<Value>,
}

fn failed_promotion(item: &Value) -> bool {
    item["state"] == "expired" && item["reason"] == "promote_failed"
}

fn failed_receipt<'a>(reply: &'a Value, session: &str, client_id: &str) -> Option<&'a str> {
    let qid = reply["qid"].as_str().filter(|id| !id.is_empty())?;
    if reply["accepted"] != true || reply["session_id"] != session || reply["cqid"] != client_id {
        return None;
    }
    reply["queue"]
        .as_array()?
        .iter()
        .any(|item| {
            failed_promotion(item)
                && item["origin_session"] == session
                && item["cqid"] == client_id
                && item["qid"] == qid
        })
        .then_some(qid)
}

enum RowAction {
    Cancel(String),
    Restore(String),
    Dismiss(String),
}

impl Entry {
    fn controls(
        &self,
        ui: &mut Ui,
        t: Theme,
        size: f32,
        enabled: bool,
        action: &mut Option<RowAction>,
    ) {
        if self.claimed {
            return;
        }
        ui.push_id(self.failure.is_some(), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                let mut button = |icon, label| {
                    icon_button(ui, t, icon, label, Kind::Plain, Vec2::splat(size)).clicked()
                };
                if self.failure.is_some() {
                    if button(ic::UNDO, tr("Restore draft")) {
                        *action = Some(RowAction::Restore(self.id.clone()));
                    }
                    if button(ic::X, tr("Dismiss")) {
                        *action = Some(RowAction::Dismiss(self.id.clone()));
                    }
                } else if button(ic::X, tr("Remove queued message")) {
                    *action = Some(RowAction::Cancel(self.id.clone()));
                }
            });
        });
    }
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
    /// A message is still waiting for the daemon to deliver it.
    pub(crate) fn has_waiting(&self) -> bool {
        self.waiting.iter().any(|entry| entry.failure.is_none())
    }

    pub(crate) fn update(&mut self, value: &Value) {
        let Some(items) = value["queue"].as_array() else {
            return;
        };
        self.revision = self.revision.wrapping_add(1);
        self.waiting = items
            .iter()
            .filter_map(|item| {
                let state = item["state"].as_str()?;
                let failed = failed_promotion(item);
                if !matches!(state, "queued" | "injecting") && !failed {
                    return None;
                }
                let raw_text = item["text"].as_str().filter(|s| !s.trim().is_empty());
                let attachments = item["attachments"].as_array();
                let att_count = attachments.map_or(0, Vec::len);
                let label = match (raw_text, att_count) {
                    (Some(text), 0) => queue_label(text, 0),
                    (Some(text), n) => queue_label(text.trim(), n),
                    (None, 0) => return None,
                    (None, n) => {
                        let first = attachments?
                            .iter()
                            .find_map(|a| a["name"].as_str().filter(|s| !s.is_empty()))?;
                        queue_label(first, n - 1)
                    }
                };
                Some(Entry {
                    id: item["qid"].as_str().filter(|id| !id.is_empty())?.into(),
                    client_id: item["cqid"].as_str().map(Arc::from),
                    text: label,
                    claimed: state == "injecting",
                    failure: if failed {
                        Some(Arc::new(FailedFollowUp {
                            session: item["origin_session"]
                                .as_str()
                                .filter(|s| !s.is_empty())?
                                .into(),
                            draft: item["text"].as_str().unwrap_or_default().into(),
                            attachments: attachments.cloned().unwrap_or_default(),
                        }))
                    } else {
                        None
                    },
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
            && !self.default_access_unconfirmed()
            && !self.controls_locked()
            && !self.override_indeterminate_block
            && !self.conversation.blocked()
            && !self.stopping()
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
                .any(|entry| entry.id == qid && !entry.claimed && entry.failure.is_none())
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
        // The actor can accept an item and fail to start its turn before the
        // acknowledgement arrives. Only a matching terminal receipt proves
        // non-delivery. Keep this submission in the composer for review.
        if let Action::Send {
            client_id,
            text,
            attachment_ids,
        } = &pending.action
        {
            if let Some(qid) = failed_receipt(&reply, &self.session, client_id) {
                if self.conversation.queue.revision == pending.revision {
                    self.conversation.queue.update(&reply);
                }
                if self.draft == *text && self.attachments.iter().map(|a| &a.id).eq(attachment_ids)
                {
                    self.mark_follow_up_handled(qid);
                }
                self.error = tr("Follow-up was not sent. Review your draft and try again.").into();
                self.focus = true;
                return;
            }
        }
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
            self.settle_follow_ups();
        }
    }

    /// Lost acknowledgement: reconcile the exact submission against its own
    /// session. Never replay it or clear unrelated text after reconnecting.
    pub(super) fn reconcile_follow_up(&mut self, snapshot: &Value) -> Option<String> {
        if self.submitting.is_some() {
            return None;
        }
        let pending = self.follow_up.take()?;
        if pending.session != self.session || snapshot["session"]["session_id"] != self.session {
            return None;
        }
        let Action::Send {
            client_id,
            text,
            attachment_ids,
        } = pending.action
        else {
            return None;
        };
        let mut matches = snapshot["queue"]
            .as_array()?
            .iter()
            .filter(|item| item["cqid"] == client_id);
        let item = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        if matches!(
            item["state"].as_str(),
            Some("queued" | "injecting" | "promoted" | "injected")
        ) {
            self.release_follow_up(&text, &attachment_ids);
            return None;
        }
        // A live queue event can precede the lost reply. Compare its server
        // ID before the new snapshot replaces the old queue.
        let qid = item["qid"].as_str().filter(|id| !id.is_empty())?;
        let files = item["attachments"].as_array().into_iter().flatten();
        if !failed_promotion(item)
            || item["origin_session"] != self.session
            || self.conversation.queue.waiting.iter().any(|entry| {
                entry.client_id.as_deref() == Some(client_id.as_str()) && entry.id != qid
            })
            || item["text"] != text
            || self.draft != text
            || !self.attachments.iter().map(|a| &a.id).eq(&attachment_ids)
            || !self
                .attachments
                .iter()
                .map(|a| Some(a.relative_path.as_str()))
                .eq(files.map(|file| file["relative_path"].as_str()))
        {
            return None;
        }
        self.mark_follow_up_handled(qid);
        Some(tr("Follow-up was not sent. Review your draft and try again.").into())
    }

    fn mark_follow_up_handled(&mut self, qid: &str) {
        self.handled_follow_ups
            .entry(self.session.clone())
            .or_default()
            .insert(qid.to_owned());
    }

    fn follow_up_handled(&self, session: &str, qid: &str) -> bool {
        self.library.follow_up_settled(session, qid)
            || self
                .handled_follow_ups
                .get(session)
                .is_some_and(|ids| ids.contains(qid))
    }

    /// A restored message is only in the composer until it is sent. Save its
    /// queue ID at that point, so closing earlier cannot lose the text.
    pub(super) fn settle_follow_ups(&mut self) {
        let Some(ids) = self.handled_follow_ups.get(&self.session) else {
            return;
        };
        if !self
            .library
            .settle_follow_ups(&self.session, ids.iter().cloned())
        {
            self.error = tr("Could not save your changes on this device.").into();
        }
    }

    fn dismiss_follow_up(&mut self, qid: &str) {
        self.mark_follow_up_handled(qid);
        if !self
            .library
            .settle_follow_ups(&self.session, [qid.to_owned()])
        {
            self.error = tr("Could not save your changes on this device.").into();
        }
    }

    fn restore_failed_follow_up(&mut self, session: &str, qid: &str) {
        if self.session != session
            || !self.can_add_to_conversation()
            || self.send_on_attach
            || self.follow_up_handled(session, qid)
        {
            return;
        }
        let Some(failed) = self
            .conversation
            .queue
            .waiting
            .iter()
            .find(|entry| entry.id == qid)
            .and_then(|entry| entry.failure.clone())
            .filter(|failure| failure.session == session)
        else {
            return;
        };
        if !self.draft.is_empty()
            || !self.attachments.is_empty()
            || self.edit_draft.is_some()
            || !self.can_carry_draft()
        {
            self.error = tr("Finish your current draft before restoring this message.").into();
            return;
        }
        // Resolve only the saved relative paths under this conversation's
        // project. A missing copy stays visible and fails the normal submit
        // check until the user removes or replaces it.
        let root = self.project.as_deref();
        let Some(files) = failed
            .attachments
            .iter()
            .map(|raw| {
                let path = raw["relative_path"].as_str()?;
                attachments::from_imported_path(root?, path.to_owned()).or_else(|| {
                    attachments::from_wire_json(root, raw).filter(|a| a.abs_path.is_some())
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            self.error = tr("Cannot restore this message with its attachments.").into();
            return;
        };
        if let Err(message) = attachments::validate_limits(&files) {
            self.error = message.into();
            return;
        }
        self.error.clear();
        if files.iter().any(|file| !file.belongs_to(root)) {
            self.error = tr("An attachment is unavailable. Remove it or attach it again.").into();
        }
        self.draft.clone_from(&failed.draft);
        self.attachments = files;
        self.editor = Default::default();
        self.focus = true;
        self.mark_follow_up_handled(qid);
    }

    fn follow_up_retained(
        &self,
        ctx: &Context,
    ) -> Option<design::motion::Retained<FollowUpSnapshot>> {
        let entries: Vec<_> = self
            .conversation
            .queue
            .waiting
            .iter()
            .filter(|entry| {
                entry.failure.as_ref().is_none_or(|failed| {
                    failed.session == self.session
                        && !self.follow_up_handled(&self.session, &entry.id)
                })
            })
            .cloned()
            .collect();
        let current = (!entries.is_empty()).then(|| FollowUpSnapshot {
            session: self.session.clone(),
            entries,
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
            natural_h.min(rect.height())
        } else {
            (natural_h * k).round().min(rect.height())
        };
        if h <= 0. {
            return;
        }
        let slide_y = if presence.active { 4. * (1. - k) } else { 0. };
        let queue = &retained.value.entries;
        let queue_session = &retained.value.session;
        let t = self.theme;
        let card = Rect::from_min_size(rect.left_top(), vec2(rect.width(), h));
        let full_card = Rect::from_min_size(
            rect.left_top() + vec2(0., slide_y),
            vec2(rect.width(), if presence.active { h } else { natural_h }),
        );
        rect.min.y = card.bottom();
        let can_act = presence.interactive && self.can_add_to_conversation();
        let mut action = None;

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
                    let label = if entry.failure.is_some() {
                        tr("Not sent")
                    } else if entry.claimed {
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
                        let status = if entry.failure.is_some() {
                            t.error
                        } else if entry.claimed {
                            t.on_accent
                        } else {
                            t.primary
                        };
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.;
                            ui.add_space(10.);
                            ui.label(
                                RichText::new(if entry.failure.is_some() {
                                    ic::WARNING
                                } else if entry.claimed {
                                    ic::SEND
                                } else {
                                    ic::CLOCK
                                })
                                .font(design::symbol(20.))
                                .color(status),
                            );
                            ui.label(
                                RichText::new(label)
                                    .font(type_scale::emphasized(type_scale::label_large()))
                                    .color(status),
                            );
                            let font = type_scale::body_medium();
                            let reserve = if entry.failure.is_some() {
                                112.
                            } else if entry.claimed {
                                16.
                            } else {
                                58.
                            };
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
                            let size = (full_card.height() - 4.).clamp(40., 48.);
                            entry.controls(ui, t, size, can_act, &mut action);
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
                        // Three rows and their gaps need 100 points. Reclaim
                        // the heading first when the composer needs the space.
                        let inner = full_card.shrink2(vec2(10., 4.));
                        workspace::area(ui, "follow-up-inner", inner, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.;
                            let show_title = full_card.height() >= natural_h;
                            let title = if queue.iter().any(|entry| entry.failure.is_some()) {
                                tr("Follow-ups")
                            } else {
                                tr("Queued")
                            };
                            let heading = format!("{} ({})", title, queue.len());
                            if show_title {
                                ui.spacing_mut().interact_size.y = 22.;
                                ui.horizontal(|ui| {
                                    ui.set_height(22.);
                                    ui.spacing_mut().item_spacing.x = 6.;
                                    ui.label(
                                        RichText::new(ic::CLOCK)
                                            .font(design::symbol(16.))
                                            .color(t.primary),
                                    );
                                    ui.label(
                                        RichText::new(heading.as_str())
                                            .font(
                                                type_scale::emphasized(type_scale::label_medium()),
                                            )
                                            .color(t.primary),
                                    );
                                });
                            }
                            ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                            ScrollArea::vertical()
                                .id_salt(("follow-up-list", queue_session))
                                .animated(t.motion)
                                .min_scrolled_height(0.)
                                .max_height(ui.available_height())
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
                                            let badge_ink = if entry.failure.is_some() {
                                                t.error
                                            } else if entry.claimed {
                                                t.on_accent
                                            } else {
                                                t.muted
                                            };
                                            let badge = if entry.failure.is_some() {
                                                tr("Not sent").to_owned()
                                            } else if entry.claimed {
                                                tr("Sending…").to_owned()
                                            } else if show_title {
                                                format!("#{}", index + 1)
                                            } else {
                                                format!("#{}/{}", index + 1, queue.len())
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
                                                    let reserve = if entry.failure.is_some() {
                                                        78.
                                                    } else if entry.claimed {
                                                        8.
                                                    } else {
                                                        40.
                                                    };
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
                                                        |node| {
                                                            node.set_label(entry.text.as_str());
                                                            if !show_title && index == 0 {
                                                                node.set_description(
                                                                    heading.as_str(),
                                                                );
                                                            }
                                                        },
                                                    );
                                                    preview.on_hover_text(&entry.text);
                                                    entry.controls(
                                                        ui,
                                                        t,
                                                        32.,
                                                        can_act,
                                                        &mut action,
                                                    );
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
        if can_act && queue_session == &self.session {
            match action {
                Some(RowAction::Cancel(qid)) => self.remove_follow_up(qid),
                Some(RowAction::Restore(qid)) => self.restore_failed_follow_up(queue_session, &qid),
                Some(RowAction::Dismiss(qid)) => self.dismiss_follow_up(&qid),
                None => {}
            }
        }
    }
}

#[test]
fn failed_follow_up_restores_only_the_matching_draft_without_sending_or_cancelling() {
    let ctx = Context::default();
    let (bridge, mut peer) = bridge::fixture::pair();
    let project = tempfile::tempdir().unwrap();
    let mut app = Desktop::with_bridge(
        &ctx,
        Some(project.path().to_owned()),
        bridge,
        Preferences::default(),
    );
    app.online = true;
    app.session = "work".into();
    app.theme.motion = false;
    let rel = "attachments-abcdef1234/1/notes.txt";
    let present = "attachments-abcdef1234/2/other.txt";
    std::fs::create_dir_all(project.path().join("attachments-abcdef1234/2")).unwrap();
    std::fs::write(project.path().join(present), "fixture").unwrap();
    let expired = json!({
        "state":"expired","reason":"promote_failed","origin_session":"work",
        "qid":"q","cqid":"pending","text":"  original  ",
        "attachments":[{"name":"notes.txt","relative_path":rel},
                       {"name":"other.txt","relative_path":present}]
    });
    app.conversation.queue.update(&json!({"queue":[expired]}));
    app.restore_failed_follow_up("other", "q");
    app.restore_failed_follow_up("work", "stale");
    assert!(app.draft.is_empty() && app.attachments.is_empty());
    app.draft = "newer".into();
    app.restore_failed_follow_up("work", "q");
    assert_eq!(app.draft, "newer");
    assert!(app.attachments.is_empty());
    app.draft.clear();
    app.remove_follow_up("q".into());
    app.restore_failed_follow_up("work", "q");
    assert_eq!(app.draft, "  original  ");
    assert_eq!(app.attachments[0].relative_path, rel);
    assert_eq!(app.attachments[1].size_bytes, 7);
    assert_eq!(
        app.error,
        tr("An attachment is unavailable. Remove it or attach it again.")
    );
    app.submit();
    assert!(peer.next().is_none());
    assert!(app.follow_up_retained(&ctx).is_none());
    app.draft.clear();
    app.attachments.clear();
    app.conversation.queue.update(&json!({"queue":[expired]}));
    assert!(app.follow_up_retained(&ctx).is_none());
}

#[test]
fn handled_failed_follow_up_stays_hidden_after_a_restart_once_dismissed_or_sent() {
    let home = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    // The daemon replays every failed row, including those already handled.
    let open = || {
        let (bridge, peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.library
            .load_marks(Some(home.path().join("desktop.json")));
        app.online = true;
        app.theme.motion = false;
        let failed = ["dismissed", "restored"].map(|qid| {
            json!({
                "state":"expired","reason":"promote_failed","origin_session":"work",
                "qid":qid,"text":qid
            })
        });
        app.accept_snapshot(
            &json!({
                "session":{"session_id":"work","folderless":true,"cwd":"","model":"fixture"},
                "attached":true,"running":false,"recovery_required":false,
                "replay":[],"live_tail":[],
                "queue":failed
            }),
            None,
            false,
        );
        (app, peer)
    };
    let rows = |app: &Desktop| {
        app.follow_up_retained(&ctx).map_or(vec![], |shown| {
            shown.value.entries.iter().map(|e| e.id.clone()).collect()
        })
    };
    let (mut app, _peer) = open();
    assert_eq!(rows(&app), ["dismissed", "restored"]);
    app.dismiss_follow_up("dismissed");
    assert!(app.error.is_empty());
    app.restore_failed_follow_up("work", "restored");
    assert_eq!(app.draft, "restored");
    assert!(rows(&app).is_empty());

    // Closing before the restored text is sent must not lose it.
    let (mut app, mut peer) = open();
    assert_eq!(rows(&app), ["restored"]);
    app.restore_failed_follow_up("work", "restored");
    app.submit();
    let (id, method, params) = peer.next().unwrap();
    assert_eq!(
        (method.as_str(), &params["text"]),
        ("chat", &json!("restored"))
    );
    peer.reply(
        id,
        &method,
        Ok(
            json!({"accepted":true,"delivery":"accepted","session_id":"work",
            "accepted_event_n":7,"accepted_event_id":"e_journal_work_7"}),
        ),
    );
    app.receive(&ctx);
    assert!(app.draft.is_empty() && app.error.is_empty());

    let (mut app, _peer) = open();
    assert!(rows(&app).is_empty());
    app.restore_failed_follow_up("work", "restored");
    assert!(app.draft.is_empty(), "a sent message is not offered twice");
}

#[test]
fn failed_follow_up_shows_restore_for_terminal_failures_only() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    fonts(&ctx);
    let (bridge, mut peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.session = "work".into();
    app.theme.motion = false;
    let mut failed = json!({
        "state":"expired","reason":"promote_failed","origin_session":"work",
        "qid":"failed","text":"restore this message"
    });
    let mut wrong = failed.clone();
    wrong["origin_session"] = json!("elsewhere");
    let mut cancelled = failed.clone();
    cancelled["state"] = json!("cancelled");
    let mut other = failed.clone();
    other["reason"] = json!("recovery_required");
    app.conversation
        .queue
        .update(&json!({"queue":[wrong, cancelled, other]}));
    assert!(app.follow_up_retained(&ctx).is_none());
    for mixed in [false, true] {
        let mut rows = vec![failed.clone()];
        if mixed {
            rows.push(json!({"state":"queued","qid":"waiting","text":"still queued"}));
        }
        app.conversation.queue.update(&json!({"queue":rows}));
        let out = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let mut rect = Rect::from_min_size(ui.max_rect().min, vec2(320., 160.));
                app.follow_up_bar(ui, &mut rect);
            });
        });
        let tree = out.platform_output.accesskit_update.unwrap();
        let has = |label| {
            tree.nodes
                .iter()
                .any(|(_, node)| node.label() == Some(tr(label)))
        };
        assert!(has("Restore draft") && has("Dismiss"));
        assert_eq!(has("Remove queued message"), mixed);
    }
    failed["attachments"] = json!([{"name":"bad","relative_path":"../bad"}]);
    app.conversation.queue.update(&json!({"queue":[failed]}));
    app.restore_failed_follow_up("work", "failed");
    assert!(app.draft.is_empty() && app.attachments.is_empty());
    app.conversation.queue.update(&json!({"queue":[{
        "state":"expired","reason":"promote_failed","origin_session":"work",
        "qid":"valid","text":"my draft"
    }]}));
    app.restore_failed_follow_up("work", "valid");
    assert_eq!(app.draft, "my draft");
    assert!(peer.next().is_none());
}

#[test]
fn failed_follow_up_bounds_unicode_labels_and_restores_the_entire_message() {
    let ctx = Context::default();
    let (bridge, mut peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.session = "work".into();
    // The preview boundary falls inside a single emoji grapheme.
    let prefix = "a".repeat(252);
    let original = format!("{prefix}{} suite", "👩‍🚀".repeat(5800));
    let rows = (0..32)
        .map(|id| {
            json!({
                "state":"expired","reason":"promote_failed","origin_session":"work",
                "qid":format!("q{id}"),"text":original
            })
        })
        .collect::<Vec<_>>();
    app.conversation.queue.update(&json!({"queue":rows}));
    let label = format!("{prefix}…");
    let entries = &app.conversation.queue.waiting;
    assert_eq!(entries.len(), 32);
    assert!(entries.iter().all(|entry| entry.text == label));
    assert_eq!(queue_label(&original, 2), format!("{label} (+2)"));
    app.restore_failed_follow_up("work", "q31");
    assert_eq!(app.draft, original);
    assert!(peer.next().is_none());
}

#[test]
fn failed_follow_up_immediate_expiry_preserves_the_composer_for_manual_retry() {
    let ctx = Context::default();
    let (bridge, mut peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.session = "work".into();
    app.online = true;
    app.draft = "original".into();
    app.send_follow_up();
    let (id, method, params) = peer.next().unwrap();
    let expired = json!({
        "state":"expired","reason":"promote_failed","origin_session":"work",
        "qid":"q","cqid":params["cqid"],"text":"original"
    });
    app.conversation.queue.update(&json!({"queue":[expired]}));
    peer.reply(
        id,
        &method,
        Ok(json!({
            "accepted":true,"session_id":"work","delivery":"expired",
            "qid":"q","cqid":params["cqid"],"queue":[expired]
        })),
    );
    app.receive(&ctx);
    assert!(!app.override_indeterminate_block);
    assert_eq!(app.draft, "original");
    assert_eq!(
        app.error,
        tr("Follow-up was not sent. Review your draft and try again.")
    );
    assert!(app.follow_up_retained(&ctx).is_none());
    assert!(peer.next().is_none());
}

#[test]
fn unsent_follow_ups_survive_a_handshake_until_manual_retry() {
    for cancel in [false, true] {
        let (bridge, mut peer) = bridge::fixture::pair();
        let ctx = Context::default();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.session = "test".into();
        let queue = if cancel {
            json!([{"qid":"q","text":"Follow up","state":"queued"}])
        } else {
            json!([])
        };
        if cancel {
            app.conversation.queue.update(&json!({"queue":queue}));
            app.remove_follow_up("q".into());
        } else {
            app.draft = "Follow up".into();
            app.send_follow_up();
        }
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, if cancel { "queue_cancel" } else { "queue" });
        peer.push(bridge::Notice::Frame(
            json!({"event":bridge::RECONNECTED,"lost_sends":[]}),
        ));
        app.receive(&ctx);
        assert_eq!(app.submitting, Some(id));
        let (reload, attach, _) = peer.next().unwrap();
        assert_eq!(attach, "attach");
        peer.push(bridge::Notice::Unsent {
            id,
            method,
            turn: None,
        });
        peer.reply(
            reload,
            "attach",
            Ok(json!({
                "session":{"session_id":"test","folderless":true,"cwd":"","model":"fixture"},
                "attached":true,"running":false,"live_tail":[],"recovery_required":false,
                "replay":[],"queue":queue
            })),
        );
        app.receive(&ctx);
        assert!(app.submitting.is_none() && app.follow_up.is_none());
        assert_eq!(app.draft, if cancel { "" } else { "Follow up" });
        assert_eq!(app.error, tr(bridge::UNSENT));
        assert_eq!(app.conversation.queue.has_waiting(), cancel);
        while let Some((_, method, _)) = peer.next() {
            assert_eq!(method, "library");
        }
        app.error.clear();
        if cancel {
            app.remove_follow_up("q".into());
        } else {
            app.send_follow_up();
        }
        let (id, method, params) = peer.next().unwrap();
        peer.reply(
            id,
            &method,
            Ok(json!({"accepted":true,"session_id":"test",
            "cqid":params["cqid"],"qid":"q","delivery":"queued","queue":[]})),
        );
        app.receive(&ctx);
        assert!(app.submitting.is_none() && app.follow_up.is_none());
        assert!(app.draft.is_empty() && app.error.is_empty());
        assert!(!app.conversation.queue.has_waiting());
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
