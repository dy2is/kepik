//! Material transcript. Reserve tonal containment for the prompt, code and
//! related tool calls. Keep the answer itself on the reading surface.
use super::{tool_label, Activity, CommandReport, Conversation, PendingApproval, Row, Status};
use crate::design::icons as icon;
use crate::design::{
    control, elide,
    motion::{
        before_deadline, chevron, close_menu, collapsible, is_menu_open, is_window_minimized,
        menu_id, menu_popup, retain, Presence, PresenceSpec, Spring,
    },
    shape, symbol, type_scale as ty, Interaction, Kind, Theme,
};
use crate::{emoji::label, permissions::PermissionMode, tr};
use egui::{
    pos2, text::LayoutJob, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame,
    Id, Layout, Margin, Rect, Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit,
    TextFormat, Ui, UiBuilder, WidgetInfo, WidgetType,
};
use std::collections::BTreeSet;

mod motion;
mod prose;
mod reveal;
pub(super) use motion::Ink;
pub(crate) use prose::markdown;
#[cfg(test)]
pub(super) use prose::parsed_bytes;
pub(super) use prose::Chunks;
pub(super) use reveal::Reveal;

mod viewport;
pub(super) use viewport::LayoutCache;
use viewport::{hidden, PrevRow, RowState};

struct ActionTarget<'a> {
    row: usize,
    message: Rect,
    slot: Rect,
    mine: bool,
    turn: Option<&'a str>,
    can_override: bool,
}

const ACTION_SIZE: f32 = 34.;
const ACTION_GAP: f32 = 6.;

// Measure the largest possible strip with the row, independent of hover,
// animation and whether the current connection permits branching.
/// Space between a question and the written answer: more than between two
/// paragraphs of that answer.
const ANSWER_GAP: f32 = 18.;

fn reserve_actions(ui: &mut Ui, message: Rect, mine: bool) -> Rect {
    let width = ACTION_SIZE * if mine { 2. } else { 3. };
    let size = vec2(width, ACTION_SIZE);
    if mine && message.left() - ui.max_rect().left() >= width + ACTION_GAP {
        return Rect::from_min_size(
            message.left_bottom() - vec2(width + ACTION_GAP, ACTION_SIZE),
            size,
        );
    }

    let left = if mine {
        message.right() - width
    } else {
        message.left()
    };
    let slot = Rect::from_min_size(pos2(left, message.bottom() + ACTION_GAP), size);
    ui.add_space((slot.bottom() - ui.cursor().top()).max(0.));
    slot
}

impl Conversation {
    #[cfg(test)]
    pub(crate) fn transcript_entries_built(&self) -> usize {
        self.layout_cache.built_entries
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        available: bool,
    ) -> Option<super::MessageAction> {
        self.show_with_approval_mode(ui, theme, available, None)
    }

    pub(crate) fn show_with_approval_mode(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        available: bool,
        mode: Option<PermissionMode>,
    ) -> Option<super::MessageAction> {
        let mut action = None;
        let can_review = available && self.can_review_reply();
        let can_branch = available && !self.running && !self.blocked();
        let t = *theme;
        self.failed_commands();
        let reveal = self.reveal_command.take();
        if self.reveal.is_none() {
            self.reveal_row = None;
        }
        let now = ui.input(|i| i.time);
        if self
            .copied_action
            .is_some_and(|(_, until)| !before_deadline(ui.ctx(), until))
        {
            self.copied_action = None;
        }
        let active = self.running && !self.blocked();
        let minimized = is_window_minimized(ui.ctx());
        let animate = self.options.smooth && t.motion && active && !minimized;
        self.ink.advance(now, animate && self.streaming.is_some());
        self.reasoning_ink
            .advance(now, animate && self.thinking.is_some());
        self.settle_reasoning();
        // Use the full height to decide when to show Latest, so its own
        // footer cannot change the threshold or keep itself on screen.
        let history = ui.available_rect_before_wrap();
        let latest_footer = self.show_latest && history.height() >= 112.;
        let scroll_height = history.height() - if latest_footer { 48. } else { 0. };
        let scroll = ScrollArea::vertical()
            .id_salt(("transcript", &self.session))
            .min_scrolled_height(0.)
            .max_height(scroll_height)
            // egui's sticky end otherwise overrides a search target when an
            // old transcript first opens, or when moving away from Latest.
            .stick_to_bottom(self.reveal.is_none() && reveal.is_none())
            .animated(t.motion)
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let width = (ui.available_width() - 32.).clamp(1., 760.);
                // Include one-shot scroll targets before consulting the saved
                // width. Revealing a failed command can also open a tool burst.
                self.pinned_rows
                    .extend([reveal, self.reveal_row].into_iter().flatten());
                self.layout_cache.sync(
                    ui,
                    width,
                    self.options,
                    self.rows.len(),
                    !self.pinned_rows.is_empty(),
                );
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(width, 0.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.spacing_mut().item_spacing.y = shape::GAP;
                            ui.add_space(if width < 500. { 3. } else { 16. });
                            let mut layout = self.layout_cache.begin(ui, viewport);
                            let mut next_pinned = BTreeSet::new();
                            let mut action_targets = Vec::new();
                            let mut state = RowState::default();
                            let mut i = 0;
                            while i < self.rows.len() {
                                let pin = self
                                    .pinned_rows
                                    .range(i..)
                                    .next()
                                    .copied()
                                    .unwrap_or(usize::MAX);
                                if let Some((end, after)) = layout.skip(ui, pin) {
                                    state = after;
                                    i = end;
                                    continue;
                                }
                                if hidden(&self.rows[i], self.options.reasoning) {
                                    i += 1;
                                    continue;
                                }
                                let entry = layout.row(&self.rows, i, self.options);
                                let end = entry.end;
                                if let Some(burst) = entry.burst.as_deref() {
                                    if reveal.is_some_and(|r| (i..end).contains(&r)) {
                                        self.open_bursts.insert(i);
                                    }
                                    if state.prev_row == PrevRow::User {
                                        ui.add_space(2.);
                                    }
                                    let mut open = self.open_bursts.contains(&i);
                                    let session = &self.session;
                                    let rows = &mut self.rows;
                                    let mut animating = false;
                                    ui.push_id((session, "burst", i), |ui| {
                                        let group_moving =
                                            tool_burst(ui, t, &burst.summary, &mut open, |ui| {
                                                let mut pos = 0;
                                                for (offset, row) in
                                                    rows[i..end].iter_mut().enumerate()
                                                {
                                                    let Row::Activity(item) = row else { continue };
                                                    let idx = i + offset;
                                                    if reveal == Some(idx) {
                                                        ui.scroll_to_cursor(Some(Align::TOP));
                                                    }
                                                    ui.push_id((session, idx), |ui| {
                                                        animating |= activity(
                                                            ui,
                                                            t,
                                                            item,
                                                            pos == 0,
                                                            pos + 1 == burst.count,
                                                            active,
                                                            false,
                                                        );
                                                    });
                                                    pos += 1;
                                                }
                                            });
                                        animating |= group_moving;
                                    });
                                    if open {
                                        self.open_bursts.insert(i);
                                    } else {
                                        self.open_bursts.remove(&i);
                                    }
                                    if animating {
                                        next_pinned.insert(i);
                                    }
                                    state.prev_activity = false;
                                    state.prev_row = PrevRow::BurstOrActivity;
                                    state.trailing = 8.;
                                    layout.record(ui, state);
                                    i = end;
                                    continue;
                                }
                                let first = !state.prev_activity;
                                let last = entry.last_activity;
                                if reveal == Some(i) {
                                    ui.scroll_to_cursor(Some(Align::TOP));
                                }
                                let mut is_visible_activity = false;
                                match &self.rows[i] {
                                    Row::User(_) | Row::Assignment { .. } => {
                                        if state.prev_row != PrevRow::None {
                                            let want = if width < 500. { 8. } else { 14. };
                                            let extra = (want - state.trailing).max(0.);
                                            if extra > 0. {
                                                ui.add_space(extra);
                                            }
                                        }
                                        state.trailing = 0.;
                                    }
                                    Row::Assistant(_) => {
                                        if state.prev_row == PrevRow::User {
                                            ui.add_space(state.answer_gap);
                                        } else if state.prev_row == PrevRow::Assistant {
                                            ui.add_space(4.);
                                        }
                                        state.trailing = 0.;
                                    }
                                    Row::Activity(_) => {
                                        if first && state.prev_row == PrevRow::User {
                                            ui.add_space(2.);
                                        }
                                        state.trailing = 0.;
                                    }
                                    Row::Summary { .. } | Row::Error { .. } | Row::Note(_) => {
                                        let extra = if state.prev_row == PrevRow::None {
                                            4.
                                        } else {
                                            (4. - state.trailing).max(0.)
                                        };
                                        if extra > 0. {
                                            ui.add_space(extra);
                                        }
                                        state.trailing = 0.;
                                    }
                                    Row::Exchange { .. } => {
                                        let extra = if state.prev_row == PrevRow::None {
                                            5.
                                        } else {
                                            (5. - state.trailing).max(0.)
                                        };
                                        if extra > 0. {
                                            ui.add_space(extra);
                                        }
                                        state.trailing = 0.;
                                    }
                                }
                                let mut animating = false;
                                let mut folded = None;
                                let branch = || {
                                    if can_branch {
                                        self.branch_points.get(&i).map(String::as_str)
                                    } else {
                                        None
                                    }
                                };
                                ui.push_id((&self.session, i), |ui| match &mut self.rows[i] {
                                    Row::User(s) => {
                                        let atts = self
                                            .user_attachments
                                            .get(&i)
                                            .map(Vec::as_slice)
                                            .unwrap_or(&[]);
                                        let (bubble, clicked_att) = user(
                                            ui,
                                            t,
                                            s,
                                            atts,
                                            &self.thumbnails,
                                            self.omitted_image_rows
                                                .get(&i)
                                                .copied()
                                                .map(crate::preferences::locale::image_omission),
                                        );
                                        if let Some(att) = clicked_att {
                                            action =
                                                Some(super::MessageAction::PreviewAttachment(att));
                                        }
                                        Reveal::mark(&mut self.reveal, ui, t, i, bubble);
                                        let slot = reserve_actions(ui, bubble, true);
                                        // Buttons under the bubble already add most of it.
                                        state.answer_gap = (ANSWER_GAP
                                            - (slot.bottom() - bubble.bottom()))
                                        .max(8.);
                                        action_targets.push(ActionTarget {
                                            row: i,
                                            message: bubble,
                                            slot,
                                            mine: true,
                                            turn: branch(),
                                            can_override: false,
                                        });
                                        state.prev_row = PrevRow::User;
                                    }
                                    Row::Assistant(s) if !s.is_empty() => {
                                        let top = ui.cursor().top();
                                        if self.streaming == Some(i) && animate {
                                            prose::live_answer(ui, t, s, &self.ink);
                                        } else {
                                            prose::answer(ui, t, s);
                                        }
                                        let message = Rect::from_min_max(
                                            pos2(ui.max_rect().left(), top),
                                            pos2(ui.max_rect().right(), ui.cursor().top()),
                                        );
                                        Reveal::mark(&mut self.reveal, ui, t, i, message);
                                        let turn = branch();
                                        action_targets.push(ActionTarget {
                                            row: i,
                                            message,
                                            slot: reserve_actions(ui, message, false),
                                            mine: false,
                                            turn,
                                            // Only the latest closed turn may be overridden.
                                            can_override: turn.is_some()
                                                && self.latest_closed_turn.as_deref() == turn,
                                        });
                                        state.prev_row = PrevRow::Assistant;
                                    }
                                    Row::Assistant(_) => {}
                                    Row::Assignment {
                                        objective,
                                        prompt,
                                        open,
                                    } => {
                                        let _ = user(ui, t, objective, &[], &self.thumbnails, None);
                                        animating = disclosure(
                                            ui,
                                            t,
                                            icon::DRAFT,
                                            tr("Full assignment"),
                                            open,
                                            |ui| {
                                                plain(ui, prompt, ty::body_medium(), 20., t.muted);
                                            },
                                        );
                                        state.prev_row = PrevRow::Notice;
                                    }
                                    Row::Summary { text, open, note } => {
                                        let live = self.thinking == Some(i);
                                        let title = note.title(live);
                                        let ink = (live && animate).then_some(&self.reasoning_ink);
                                        let was_open = *open;
                                        animating = titled_disclosure(
                                            ui,
                                            t,
                                            Header {
                                                glyph: icon::BRAIN,
                                                title: &title.text,
                                                time: title.time.as_deref(),
                                                name: &title.name,
                                                live,
                                            },
                                            open,
                                            |ui| {
                                                prose::reasoning(ui, t, text, &mut note.body, ink);
                                            },
                                        );
                                        if *open != was_open {
                                            note.choice = Some(*open);
                                            folded = Some((note.id.clone(), *open));
                                        }
                                        ui.add_space(4.);
                                        state.prev_row = PrevRow::Notice;
                                        state.trailing = 4.;
                                    }
                                    Row::Activity(item) => {
                                        is_visible_activity = true;
                                        let queued = state.busy && item.status == Status::Pending;
                                        // Background children never queue the next parent tool.
                                        state.busy |=
                                            item.agent.is_none() && item.status == Status::Pending;
                                        if let Some(n) = item.agent {
                                            if spawn_row(
                                                ui,
                                                t,
                                                &self.session,
                                                n,
                                                &self.agents[n],
                                                item.status,
                                                (first, last),
                                            ) {
                                                action = Some(super::MessageAction::OpenAgent(n));
                                            }
                                        } else {
                                            animating =
                                                activity(ui, t, item, first, last, active, queued);
                                        }
                                        state.prev_row = PrevRow::BurstOrActivity;
                                        state.trailing = if last { 8. } else { 0. };
                                    }
                                    Row::Exchange { from, to, text } => {
                                        ui.label(
                                            RichText::new(format!("{from}  →  {to}"))
                                                .font(ty::title_small())
                                                .color(t.primary),
                                        );
                                        plain(ui, text, ty::body_large(), 24., t.text);
                                        ui.add_space(5.);
                                        state.prev_row = PrevRow::Notice;
                                        state.trailing = 5.;
                                    }
                                    Row::Error {
                                        superseded: true, ..
                                    } => {}
                                    Row::Error {
                                        text,
                                        chatgpt_usage,
                                        issue,
                                        attempts,
                                        expanded,
                                        superseded: false,
                                    } => {
                                        if *attempts > 1 {
                                            let label =
                                                format!("{text} · {attempts} {}", tr("attempts"));
                                            notice(ui, t.error, icon::WARNING, &label);
                                        } else {
                                            notice(ui, t.error, icon::WARNING, text);
                                        }
                                        if let Some(issue) =
                                            issue.as_deref().filter(|i| i.explained)
                                        {
                                            animating = disclosure(
                                                ui,
                                                t,
                                                icon::INFO,
                                                tr("Technical details"),
                                                expanded,
                                                |ui| {
                                                    plain(
                                                        ui,
                                                        &issue.detail,
                                                        ty::body_medium(),
                                                        20.,
                                                        t.muted,
                                                    );
                                                    copy(ui, t, &issue.detail);
                                                },
                                            );
                                        }
                                        if *chatgpt_usage {
                                            ui.hyperlink_to(
                                                tr("Manage ChatGPT usage"),
                                                kepik_types::CHATGPT_USAGE_URL,
                                            );
                                        }
                                        ui.add_space(4.);
                                        state.prev_row = PrevRow::Notice;
                                        state.trailing = 4.;
                                    }
                                    Row::Note(s) => {
                                        notice(ui, t.muted, icon::INFO, s);
                                        ui.add_space(4.);
                                        state.prev_row = PrevRow::Notice;
                                        state.trailing = 4.;
                                    }
                                });
                                if let Some((id, open)) = folded {
                                    self.folds.record(&id, open);
                                }
                                if animating {
                                    next_pinned.insert(i);
                                }
                                state.prev_activity = is_visible_activity;
                                layout.record(ui, state);
                                i = end;
                            }
                            if state.prev_row == PrevRow::User
                                && (!self.thread_tail.is_empty()
                                    || self.can_review_reply()
                                    || !self.pending_approvals.is_empty()
                                    || self.blocked_reason().is_some()
                                    || self.running)
                            {
                                ui.add_space(8.);
                            }
                            if !self.thread_tail.is_empty() {
                                prose::answer(ui, t, &self.thread_tail);
                            }
                            let failure = self.failure_link(ui, t);
                            let show_recovery = self.can_review_reply();
                            self.recovery_ui.show_with_presence(
                                ui,
                                t,
                                show_recovery,
                                can_review,
                                &self.session,
                            );
                            if !show_recovery {
                                if let Some(a) = self.render_approval_cards(ui, t, mode) {
                                    action = Some(a);
                                }
                                if self.pending_approvals.is_empty() {
                                    if let Some(reason) = self.blocked_reason() {
                                        // The window says once that the view is
                                        // out of date, beside the button for it.
                                        if !self.needs_reload() {
                                            notice(ui, t.error, icon::WARNING, reason);
                                        }
                                    } else if self.running {
                                        let mut progress = self.tool_progress();
                                        if self.waiting_since.is_some() {
                                            ui.ctx().request_repaint_after(
                                                std::time::Duration::from_secs(1),
                                            );
                                            if let Some(wait) = self.model_wait() {
                                                progress = Some(match progress {
                                                    Some(counts) => format!("{wait} · {counts}"),
                                                    None => wait,
                                                });
                                            }
                                        }
                                        if matches!(
                                            self.rows.last(),
                                            Some(Row::Activity(Activity {
                                                status: Status::Pending,
                                                ..
                                            }))
                                        ) {
                                            // The pending row has its own indicator. Keep
                                            // the counts without adding a second wave.
                                            if let Some(label) = progress {
                                                plain(ui, &label, ty::label_large(), 20., t.muted);
                                            }
                                        } else {
                                            motion::working(ui, t, progress.as_deref());
                                        }
                                    }
                                }
                            }
                            // The report action belongs to the failure message
                            // above it and paints nothing at all when the
                            // session is healthy.
                            if available && self.reportable() && self.report_slot(ui, t) {
                                action = Some(super::MessageAction::ReportProblem);
                            }
                            // Keep the action scopes from pulling the transcript cursor
                            // (and its bottom padding or Latest jump) back up to a button.
                            let mut controls = ui.new_child(
                                UiBuilder::new()
                                    .id_salt("message-actions")
                                    .max_rect(ui.min_rect()),
                            );
                            for target in action_targets {
                                let text = match &self.rows[target.row] {
                                    Row::User(s) | Row::Assistant(s) => s.as_str(),
                                    _ => continue,
                                };
                                let id =
                                    ui.make_persistent_id((&self.session, target.row, "actions"));
                                let mut copied_hit = false;
                                let copied = self
                                    .copied_action
                                    .is_some_and(|(r, until)| r == target.row && now < until);
                                let (mounted, bar_action) = render_action_bar(
                                    &mut controls,
                                    t,
                                    id,
                                    &target,
                                    text,
                                    copied,
                                    &mut copied_hit,
                                );
                                if mounted {
                                    next_pinned.insert(target.row);
                                }
                                if copied_hit {
                                    self.copied_action = Some((target.row, now + 1.4));
                                    ui.ctx().request_repaint();
                                }
                                if let Some(a) = bar_action {
                                    action = Some(a);
                                }
                            }
                            if let Some(index) = failure {
                                self.reveal_failure(index);
                                ui.ctx().request_repaint();
                            }
                            self.pinned_rows = next_pinned;
                            ui.add_space(if width < 500. { 2. } else { 18. });
                            if std::mem::take(&mut self.jump) {
                                ui.scroll_to_cursor(Some(Align::BOTTOM));
                            }
                        },
                    );
                });
            });
        let away_from_end = scroll.content_size.y - history.height() - scroll.state.offset.y > 88.;
        if self.show_latest != away_from_end {
            self.show_latest = away_from_end;
            ui.ctx().request_repaint();
        }
        if latest_footer && away_from_end {
            let latest_width = ui
                .painter()
                .layout_no_wrap(
                    tr("Latest").into(),
                    ty::emphasized(ty::label_large()),
                    t.text,
                )
                .size()
                .x
                + 64.;
            let rect = Rect::from_center_size(
                history.center_bottom() - vec2(0., 20.),
                vec2(latest_width.max(118.), 40.),
            );
            if history.contains_rect(rect) {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    if control(
                        ui,
                        t,
                        icon::ARROW_DOWN,
                        tr("Latest"),
                        Kind::Tonal,
                        rect.size(),
                    )
                    .clicked()
                    {
                        self.reveal = None;
                        self.jump = true;
                        ui.ctx().request_repaint();
                    }
                });
            }
        }
        action
    }
}

impl Conversation {
    fn render_approval_cards(
        &self,
        ui: &mut Ui,
        t: Theme,
        mode: Option<PermissionMode>,
    ) -> Option<super::MessageAction> {
        let id = ui.make_persistent_id(("approval-cards", &self.session));
        let current = (!self.pending_approvals.is_empty()).then_some(&self.pending_approvals);
        let retained = retain(ui.ctx(), id, current, t.motion, PresenceSpec::STANDARD)?;
        let presence = retained.presence;
        let gates = retained.value;
        let height_id = id.with("height");
        let prev_h = ui.ctx().data(|d| d.get_temp::<f32>(height_id));
        let origin = ui.cursor().min;
        let avail_w = ui.available_width().max(1.);
        let k = presence.spatial.clamp(0., 1.);
        let slide_y = if presence.active { 6. * (1. - k) } else { 0. };
        let mut child = ui.new_child(UiBuilder::new().id_salt(id.with("body")).max_rect(
            Rect::from_min_size(origin + vec2(0., slide_y), vec2(avail_w, 10_000.)),
        ));
        if !presence.active {
            let est_vis_h = (prev_h.unwrap_or(0.) * k).round();
            let clip = Rect::from_min_size(origin, vec2(avail_w, est_vis_h));
            child.set_clip_rect(ui.clip_rect().intersect(clip));
        }
        presence.apply(&mut child);
        let mode = mode.filter(|_| !self.view_only && !self.resync);
        let chosen = Self::paint_approval_cards(&mut child, t, &gates, mode);
        let natural_h = (child.min_rect().bottom() - origin.y - slide_y).max(0.);
        ui.ctx().data_mut(|d| d.insert_temp(height_id, natural_h));
        let vis_h = if presence.active {
            natural_h
        } else {
            (natural_h * k).round()
        };
        let span_w = child.min_rect().width().max(avail_w);
        ui.advance_cursor_after_rect(Rect::from_min_size(origin, vec2(span_w, vis_h)));
        if presence.interactive {
            chosen
        } else {
            None
        }
    }

    fn paint_approval_cards(
        ui: &mut Ui,
        t: Theme,
        gates: &[PendingApproval],
        mode: Option<PermissionMode>,
    ) -> Option<super::MessageAction> {
        let mut chosen = None;
        for gate in gates {
            // Gate identity must survive reordering or a reply from another client
            // between pointer press and release.
            let action = ui
                .push_id(&gate.gate_id, |ui| {
                    Frame::NONE
                        .fill(t.raised)
                        .stroke(Stroke::new(1.0_f32, t.primary.gamma_multiply(0.35)))
                        .corner_radius(shape::LARGE)
                        .inner_margin(Margin::symmetric(16, 14))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if gate.kind == "ask" {
                                ask_card(ui, t, gate)
                            } else {
                                approval_card(ui, t, gate, mode)
                            }
                        })
                        .inner
                })
                .inner;
            chosen = chosen.or(action);
        }
        chosen
    }

    fn failure_link(&self, ui: &mut Ui, t: Theme) -> Option<usize> {
        use kepik_types::command::CommandOutcome;
        let failures = self.command_failures.as_deref()?;
        let first = failures.first()?;
        let title = if failures.len() > 1 {
            format!("{} · {}", tr("Failed commands"), failures.len())
        } else {
            match first.outcome {
                CommandOutcome::Failed(code) => format!("{} · {code}", tr("Review failed command")),
                CommandOutcome::Timeout => tr("Review timed-out command").into(),
                CommandOutcome::Exited => return None,
            }
        };
        let width = ui
            .painter()
            .layout_no_wrap(title.clone(), ty::emphasized(ty::label_large()), t.text)
            .size()
            .x
            + 62.;
        let size = vec2(width.min(ui.available_width()), 34.);
        let link = control(ui, t, icon::WARNING, &title, Kind::Soft, size);
        if failures.len() == 1 {
            return link.clicked().then_some(first.at);
        }
        let mut selected = None;
        menu_popup(ui, t, &link, 312., |ui| {
            ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                for failure in failures {
                    let Row::Activity(item) = &self.rows[failure.at] else {
                        continue;
                    };
                    let status = match failure.outcome {
                        CommandOutcome::Timeout => tr("Timed out").to_owned(),
                        CommandOutcome::Failed(code) => code.to_string(),
                        CommandOutcome::Exited => continue,
                    };
                    let title = format!(
                        "{status} · {}",
                        item.target.lines().next().unwrap_or_default()
                    );
                    if control(ui, t, icon::TERMINAL, &title, Kind::Plain, vec2(300., 36.))
                        .clicked()
                    {
                        selected = Some(failure.at);
                        ui.close();
                    }
                }
            });
        });
        selected
    }

    /// The one inline action the failure message offers, plus the settled
    /// outcome of a report already requested. Returns true only when the
    /// operator clicked it this frame.
    fn report_slot(&self, ui: &mut Ui, t: Theme) -> bool {
        match &self.report {
            super::ReportState::Idle => report_button(ui, t, true),
            super::ReportState::Pending => {
                report_button(ui, t, false);
                false
            }
            // The page is already prefilled in the browser. Nothing was sent,
            // and no second button is left behind.
            super::ReportState::Opened => {
                notice(
                    ui,
                    t.muted,
                    icon::INFO,
                    tr("The issue page is prefilled in your browser. Nothing was sent."),
                );
                false
            }
            // The daemon's refusal stays next to the action, with no URL.
            super::ReportState::Failed(message) => {
                notice(ui, t.error, icon::WARNING, message);
                report_button(ui, t, true)
            }
        }
    }
}

/// One short inline action, sized to its label. Disabled while the request is
/// in flight, so a second click can never send a second report.
fn report_button(ui: &mut Ui, t: Theme, enabled: bool) -> bool {
    let label = tr(if enabled {
        "Report this problem"
    } else {
        "Preparing the report…"
    });
    ui.add_enabled_ui(enabled, |ui| inline_action(ui, t, label))
        .inner
}

fn inline_action(ui: &mut Ui, t: Theme, label: &str) -> bool {
    let width = (ui
        .painter()
        .layout_no_wrap(label.into(), ty::emphasized(ty::label_large()), t.text)
        .size()
        .x
        + 58.)
        .min(ui.available_width());
    control(
        ui,
        t,
        icon::ARROW_SQUARE_OUT,
        label,
        Kind::Soft,
        vec2(width, 34.),
    )
    .clicked()
}

fn render_action_bar(
    ui: &mut Ui,
    t: Theme,
    id: Id,
    target: &ActionTarget<'_>,
    text: &str,
    copied: bool,
    copied_hit: &mut bool,
) -> (bool, Option<super::MessageAction>) {
    let slots = if target.turn.is_none() {
        1
    } else if target.mine || !target.can_override {
        2
    } else {
        3
    };
    let mut bar = target.slot;
    let width = ACTION_SIZE * slots as f32;
    if target.mine {
        bar.min.x = bar.right() - width;
    } else {
        bar.max.x = bar.left() + width;
    }
    let overflow_id = id.with("overflow");
    let popup_id = menu_id(overflow_id);
    let menu_open = is_menu_open(ui.ctx(), popup_id);
    let focused_inside_bar = ui.ctx().memory(|m| {
        m.focused().is_some_and(|f| {
            f == id.with(false)
                || (slots >= 2 && f == id.with(true))
                || (slots == 3 && f == overflow_id)
        })
    });
    // Both the hit region and the painted strip follow this frame's scroll
    // offset. Never pin a distant end-of-message action over visible text.
    let bounds = target.message.union(bar);
    let scroll_clip = ui.clip_rect();
    if !scroll_clip.intersects(bar) {
        if menu_open {
            close_menu(ui.ctx(), popup_id);
        }
        return (false, None);
    }
    crate::design::motion::watch_hover_rect(ui, bounds);
    let hover = ui.rect_contains_pointer(bounds);
    let active = hover || menu_open || copied || focused_inside_bar;
    let presence = Presence::sample(
        ui.ctx(),
        id.with("presence"),
        active,
        t.motion,
        PresenceSpec::FAST,
    );
    if !presence.mounted {
        return (false, None);
    }

    let slide_y = -4.0 * (1.0 - presence.spatial.clamp(0., 1.));
    let bar_rect = bar.translate(vec2(0., slide_y));

    let action = ui
        .scope_builder(
            UiBuilder::new()
                .id_salt(("action-bar-ui", target.row))
                .max_rect(bar_rect),
            |ui| {
                ui.set_clip_rect(scroll_clip.intersect(bar_rect.expand(4.)));
                presence.apply(ui);
                ui.painter().rect(
                    bar_rect,
                    CornerRadius::same(shape::full(ACTION_SIZE)),
                    t.container,
                    Stroke::new(1.0_f32, t.outline.gamma_multiply(0.65)),
                    StrokeKind::Inside,
                );
                let mut override_choice: Option<u8> = None;
                for slot in 0..slots {
                    let r = Rect::from_min_size(
                        bar_rect.min + vec2(slot as f32 * ACTION_SIZE, 0.),
                        egui::Vec2::splat(ACTION_SIZE),
                    );
                    if slot == 2 {
                        let tip = tr("More actions");
                        let sense = if presence.interactive {
                            Sense::click()
                        } else {
                            Sense::hover()
                        };
                        let button = ui.interact(r, overflow_id, sense);
                        let button = if presence.interactive {
                            button.on_hover_cursor(CursorIcon::PointingHand)
                        } else {
                            button
                        };
                        button.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::Button, button.enabled(), tip)
                        });
                        let focus = button.has_focus();
                        let hot = button.hovered() || focus || menu_open;
                        let p = ui.painter();
                        action_background(p, &button, menu_open, t);
                        let ink = if hot { t.primary } else { t.muted };
                        p.text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            icon::DOTS_THREE,
                            symbol(18.),
                            ink,
                        );
                        if !menu_open && presence.interactive {
                            button.clone().on_hover_text(tip);
                        }
                        let font = ty::emphasized(ty::label_large());
                        let items = [
                            tr("Force a response (override a refusal)"),
                            tr("Force with an operator note…"),
                        ];
                        let w = items
                            .iter()
                            .map(|label| {
                                ui.painter()
                                    .layout_no_wrap(label.to_string(), font.clone(), t.text)
                                    .size()
                                    .x
                            })
                            .fold(0_f32, f32::max)
                            + 24.;
                        let w = w.min((ui.ctx().screen_rect().width() - 40.).max(48.));
                        if !presence.interactive && is_menu_open(ui.ctx(), popup_id) {
                            close_menu(ui.ctx(), popup_id);
                        }
                        menu_popup(ui, t, &button, w, |ui| {
                            for (choice, label) in items.iter().enumerate() {
                                let line = ui.painter().layout(
                                    (*label).into(),
                                    font.clone(),
                                    t.text,
                                    w - 24.,
                                );
                                let size = vec2(w, (line.size().y + 16.).max(48.));
                                let (item, resp) = ui.allocate_exact_size(size, Sense::click());
                                resp.widget_info(|| {
                                    WidgetInfo::labeled(WidgetType::Button, resp.enabled(), label)
                                });
                                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                let p = ui.painter();
                                Interaction::sample(&resp, t).paint(
                                    p,
                                    item,
                                    shape::MEDIUM.into(),
                                    t.text,
                                    t.primary,
                                );
                                p.galley_with_override_text_color(
                                    item.left_center() + vec2(12., -line.size().y * 0.5),
                                    line,
                                    if resp.hovered() || resp.has_focus() {
                                        t.primary
                                    } else {
                                        t.text
                                    },
                                );
                                if resp.clicked() {
                                    override_choice = Some(choice as u8);
                                    ui.close();
                                }
                            }
                        });
                        continue;
                    }
                    let second = slot == 1;
                    let (glyph, tip) = match (second, target.mine, copied) {
                        (false, _, true) => (icon::CHECK, tr("Copied")),
                        (false, _, false) => (icon::COPY, tr("Copy")),
                        (true, true, _) => (
                            icon::PENCIL_SIMPLE,
                            tr("Edit message and remove later messages"),
                        ),
                        (true, false, _) => (icon::GIT_BRANCH, tr("Continue in a new branch")),
                    };
                    let sense = if presence.interactive {
                        Sense::click()
                    } else {
                        Sense::hover()
                    };
                    let button = ui.interact(r, id.with(second), sense);
                    let button = if presence.interactive {
                        button.on_hover_cursor(CursorIcon::PointingHand)
                    } else {
                        button
                    };
                    button.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Button, button.enabled(), tip)
                    });
                    let focus = button.has_focus();
                    let hot = button.hovered() || focus;
                    let p = ui.painter();
                    action_background(p, &button, false, t);
                    let ink = if hot || (!second && copied) {
                        t.primary
                    } else {
                        t.muted
                    };
                    p.text(r.center(), Align2::CENTER_CENTER, glyph, symbol(18.), ink);
                    let button = if presence.interactive {
                        button.on_hover_text(tip)
                    } else {
                        button
                    };
                    if presence.interactive && button.clicked() {
                        if second {
                            return Some(super::MessageAction::Branch(super::Branch {
                                turn: target.turn?.to_owned(),
                                draft: target.mine.then(|| text.to_owned()),
                            }));
                        }
                        ui.ctx().copy_text(text.to_owned());
                        *copied_hit = true;
                    }
                }
                match override_choice {
                    Some(0) => {
                        return Some(super::MessageAction::OverrideRefusal {
                            turn: target.turn?.to_owned(),
                        })
                    }
                    Some(1) => {
                        return Some(super::MessageAction::OverrideWithNote {
                            turn: target.turn?.to_owned(),
                        })
                    }
                    _ => {}
                }
                None
            },
        )
        .inner;

    (true, if presence.interactive { action } else { None })
}

fn action_background(p: &egui::Painter, button: &egui::Response, selected: bool, t: Theme) {
    let state = Interaction::sample(button, t);
    let rect = button.rect.shrink(1.);
    let radius = shape::button(Kind::Plain, rect.height(), state.press);
    if selected {
        p.rect_filled(rect, radius, t.high);
    }
    state.paint(p, rect, radius, t.primary, t.primary);
}

struct Header<'a> {
    glyph: &'a str,
    title: &'a str,
    /// Painted after the title, but absent from the accessible name.
    time: Option<&'a str>,
    name: &'a str,
    live: bool,
}

fn disclosure(
    ui: &mut Ui,
    t: Theme,
    glyph: &str,
    title: &str,
    open: &mut bool,
    add: impl FnOnce(&mut Ui),
) -> bool {
    let header = Header {
        glyph,
        title,
        time: None,
        name: title,
        live: false,
    };
    titled_disclosure(ui, t, header, open, add)
}

fn titled_disclosure(
    ui: &mut Ui,
    t: Theme,
    header: Header<'_>,
    open: &mut bool,
    add: impl FnOnce(&mut Ui),
) -> bool {
    let Header {
        glyph,
        title,
        time,
        name,
        live,
    } = header;
    let font = ty::emphasized(ty::label_large());
    let measure =
        |text: String, font: FontId| ui.painter().layout_no_wrap(text, font, t.muted).size().x;
    // Size the time for zeros, so the header does not shake at each digit.
    let time_width = time.map_or(0., |time| {
        let widest = time.replace(|c: char| c.is_ascii_digit(), "0");
        10. + measure(widest, ty::label_large())
    });
    let width = (measure(title.into(), font.clone()) + time_width + 76.).min(ui.available_width());
    let (rect, response) = ui.allocate_exact_size(vec2(width, 48.), Sense::click());
    if response.clicked() {
        *open = !*open;
    }
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::Button, response.enabled(), *open, name));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(*open));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    let state = Interaction::sample(&response, t);
    let radius = shape::button(Kind::Plain, rect.height(), state.press);
    let emphasis = Spring::Effects.sample(ui.ctx(), response.id.with("summary"), *open, t.motion);
    p.rect_filled(rect, radius, t.container.gamma_multiply(emphasis));
    state.paint(p, rect, radius, t.text, t.primary);
    let y = rect.center().y;
    p.text(
        pos2(rect.left() + 18., y),
        Align2::CENTER_CENTER,
        glyph,
        symbol(20.),
        if live { t.primary } else { t.tertiary },
    );
    let title = elide(p, title, font.clone(), (width - time_width - 69.).max(1.));
    let title = p.text(
        pos2(rect.left() + 35., y),
        Align2::LEFT_CENTER,
        title,
        font,
        t.muted.lerp_to_gamma(t.text, emphasis),
    );
    if let Some(time) = time {
        p.text(
            pos2(title.right() + 10., y),
            Align2::LEFT_CENTER,
            time,
            ty::label_large(),
            t.muted,
        );
    }
    let angle =
        Spring::FastSpatial.sample(ui.ctx(), response.id.with("disclosure"), *open, t.motion);
    chevron(p, pos2(rect.right() - 18., y), angle, t.muted);
    let col = collapsible(ui, response.id.with("body"), *open, t.motion, |ui| {
        let body = Frame::new()
            .inner_margin(Margin {
                left: 24,
                right: 8,
                top: 8,
                bottom: 6,
            })
            .show(ui, add);
        // The rail starts level with the first line, not against the header.
        let mut rect = body.response.rect;
        rect.min.y += 8.;
        rail(ui, rect, rect.left() + 9., t.outline);
        ui.add_space(6.);
    });
    // A disclosure click changes both widths, even without animation.
    response.clicked()
        || (col.mounted && (!col.active || col.spatial < 0.999 || col.effects < 0.999))
}

fn rail(ui: &Ui, rect: Rect, x: f32, color: Color32) {
    let bar = Rect::from_min_max(pos2(x - 1.5, rect.top()), pos2(x + 1.5, rect.bottom()));
    ui.painter()
        .rect_filled(bar, shape::full(bar.width()), color);
}

fn plain(ui: &mut Ui, text: &str, font_id: FontId, height: f32, color: Color32) {
    label(
        ui,
        LayoutJob::simple_format(
            text.to_owned(),
            TextFormat {
                font_id,
                color,
                line_height: Some(height),
                ..Default::default()
            },
        ),
    );
}

fn user(
    ui: &mut Ui,
    t: Theme,
    prompt: &str,
    attachments: &[crate::attachments::Attachment],
    thumbnails: &crate::attachments::ThumbnailCache,
    image_note: Option<String>,
) -> (Rect, Option<crate::attachments::Attachment>) {
    let width = (ui.available_width() * 0.84 - 36.).max(1.);
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        let mut clicked = None;
        let resp = Frame::new()
            .fill(t.accent)
            .corner_radius(CornerRadius {
                nw: shape::LARGE_PLUS,
                ne: shape::LARGE_PLUS,
                sw: shape::LARGE_PLUS,
                se: shape::XS,
            })
            .inner_margin(Margin::symmetric(18, 12))
            .show(ui, |ui| {
                ui.set_max_width(width);
                // The normal selection fill is also the bubble's background.
                ui.visuals_mut().selection.bg_fill = t.on_accent.gamma_multiply(0.16);
                if !attachments.is_empty() {
                    clicked = crate::attachments::render_bubble_attachments(
                        ui,
                        t,
                        attachments,
                        thumbnails,
                    );
                    if !prompt.is_empty() {
                        ui.add_space(8.);
                    }
                }
                if !prompt.is_empty() || attachments.is_empty() {
                    plain(ui, prompt, ty::body_large(), 24., t.on_accent);
                }
                if let Some(note) = image_note {
                    ui.add_space(6.);
                    ui.add(
                        egui::Label::new(
                            RichText::new(note)
                                .font(ty::body_small())
                                .color(t.on_accent),
                        )
                        .wrap()
                        .selectable(false),
                    );
                }
            })
            .response;
        (resp.rect, clicked)
    })
    .inner
}

fn notice(ui: &mut Ui, color: Color32, glyph: &str, text: &str) {
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(glyph).font(symbol(20.)).color(color));
        plain(ui, text, ty::body_medium(), 20., color);
    });
}

fn copy(ui: &mut Ui, t: Theme, content: &str) {
    copy_button(ui, t, content, tr("Copy"), 112.);
}

fn copy_button(ui: &mut Ui, t: Theme, content: &str, label: &str, width: f32) {
    let id = ui.next_auto_id().with("copied");
    let now = ui.input(|i| i.time);
    let until = ui.data(|d| d.get_temp::<f64>(id));
    let active = until.is_some_and(|end| before_deadline(ui.ctx(), end));
    if until.is_some() && !active {
        ui.data_mut(|d| d.remove::<f64>(id));
    }
    let (glyph, title) = if active {
        (icon::CHECK, tr("Copied"))
    } else {
        (icon::COPY, label)
    };
    let available = ui.available_width().max(1.);
    let response = if available < 112. {
        crate::design::icon_button(ui, t, glyph, title, Kind::Plain, vec2(36., 36.))
    } else {
        control(
            ui,
            t,
            glyph,
            title,
            Kind::Plain,
            vec2(width.min(available), 36.),
        )
    };
    if response.clicked() {
        ui.ctx().copy_text(content.to_owned());
        ui.data_mut(|d| d.insert_temp(id, now + 1.6));
        ui.ctx().request_repaint();
    }
}

impl Status {
    pub(super) fn label(self) -> &'static str {
        tr(match self {
            Self::Pending => "Running",
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::NotStarted => "Not started",
            Self::Refused => "Refused",
            Self::Skipped => "Not executed",
            Self::Cached => "Cached",
            Self::Exited => "Finished",
            Self::CheckFiles => "Check files",
            Self::NoMatch => "No match",
            Self::Started => "Started",
            Self::Interrupted => "Interrupted",
            Self::Timeout => "Timed out",
            Self::Unverified => "Unverified",
        })
    }

    pub(super) fn style(self, t: Theme) -> (&'static str, &'static str, Color32) {
        let (glyph, color) = match self {
            Self::Pending => (icon::HOURGLASS_SIMPLE, t.primary),
            Self::Succeeded => (icon::CHECK, t.success),
            Self::Refused => (icon::MINUS_CIRCLE, t.error),
            Self::Skipped => (icon::MINUS_CIRCLE, t.muted),
            Self::Cached | Self::Started => (icon::CLOCK, t.muted),
            Self::Exited => (icon::TERMINAL, t.muted),
            Self::CheckFiles => (icon::INFO, t.primary),
            Self::NoMatch => (icon::MAGNIFYING_GLASS, t.muted),
            Self::Interrupted => (icon::STOP, t.muted),
            Self::Failed | Self::NotStarted | Self::Timeout | Self::Unverified => {
                (icon::WARNING, t.error)
            }
        };
        (self.label(), glyph, color)
    }
}

fn spawn_row(
    ui: &mut Ui,
    t: Theme,
    seed: &str,
    n: usize,
    agent: &super::Agent,
    status: Status,
    (first, last): (bool, bool),
) -> bool {
    if first {
        ui.add_space(6.);
    }
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 62.), Sense::click());
    let (label, glyph, color) = status.style(t);
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            response.enabled(),
            format!("{} {}, {label}", tr("Sub-agent"), agent.name),
        )
    });
    if !agent.objective.is_empty() {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(agent.task_description())
        });
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let state = Interaction::sample(&response, t);
        let shape = state.list_radius(first, last);
        p.rect_filled(rect, shape, t.container);
        state.paint(p, rect, shape, t.text, t.primary);
        let center = rect.left_center() + vec2(30., 0.);
        crate::agent_mark::interactive(
            p,
            Rect::from_center_size(center, vec2(42., 42.)),
            seed,
            n,
            t,
            &response,
        );
        let x = rect.left() + 58.;
        let y = rect.center().y;
        p.text(
            pos2(rect.right() - 19., y),
            Align2::CENTER_CENTER,
            icon::CARET_RIGHT,
            symbol(16.),
            t.muted,
        );
        let mut end = rect.right() - 38.;
        if rect.width() > 365. {
            end = p
                .text(
                    pos2(end, y),
                    Align2::RIGHT_CENTER,
                    label,
                    ty::label_large(),
                    color,
                )
                .left()
                - 6.;
        }
        end = p
            .text(
                pos2(end, y),
                Align2::RIGHT_CENTER,
                glyph,
                symbol(16.),
                color,
            )
            .left()
            - 10.;
        let w = (end - x).max(1.);
        let name = elide(p, &agent.name, ty::emphasized(ty::title_medium()), w);
        let right = p
            .text(
                pos2(x, y - 10.),
                Align2::LEFT_CENTER,
                name,
                ty::emphasized(ty::title_medium()),
                t.text,
            )
            .right();
        let objective = agent.objective.lines().next().unwrap_or_default();
        let progress = (status == Status::Pending && !agent.active_tool.is_empty())
            .then(|| format!("{} · {}", tr("Last tool"), tool_label(&agent.active_tool)));
        // On narrow rows the tool alone can crowd the task off the second line.
        let compact = rect.width() <= 365. && !objective.is_empty();
        let action = progress
            .as_deref()
            .filter(|_| compact)
            .unwrap_or_else(|| tool_label("spawn"));
        let fits = end - right
            > 12.
                + p.layout_no_wrap(action.into(), ty::label_medium(), t.muted)
                    .size()
                    .x;
        if fits {
            p.text(
                pos2(right + 9., y - 10.),
                Align2::LEFT_CENTER,
                action,
                ty::label_medium(),
                t.muted,
            );
        }
        let detail;
        let subtitle = if let Some(tool) = progress.filter(|_| !(compact && fits)) {
            detail = format!("{tool} · {objective}");
            detail.as_str()
        } else {
            objective
        };
        let f = ty::body_medium();
        let line = elide(p, subtitle, f.clone(), w);
        p.text(pos2(x, y + 11.), Align2::LEFT_CENTER, line, f, t.muted);
    }
    if last {
        ui.add_space(8.);
    }
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(agent.hint(label))
        .clicked()
}

// Continuous segmented lists keep long tool runs scannable. Status gets its
// own slot so even very long file names cannot hide a failure or refusal.
fn activity(
    ui: &mut Ui,
    t: Theme,
    item: &mut Activity,
    first: bool,
    last: bool,
    active: bool,
    queued: bool,
) -> bool {
    if first {
        ui.add_space(6.);
    }
    let width = ui.available_width();
    let compact = width < 420.;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, if compact { 68. } else { 48. }), Sense::click());
    let (label, glyph, tone) = if queued {
        (tr("Queued"), icon::CLOCK, t.muted)
    } else {
        item.status.style(t)
    };
    let status = match (item.status, item.command.and_then(|c| c.code)) {
        (Status::Exited | Status::Failed, Some(code)) => format!("{label} · {code}"),
        _ => label.to_owned(),
    };
    let multiline = item.label == "exec" && item.target.contains('\n');
    let action = match item.label.as_str() {
        "update_plan" if item.status == Status::Succeeded => tr("Updated plan"),
        "load_skill" if item.status == Status::Succeeded => tr("Loaded skill"),
        name => tool_label(name),
    };
    let summary;
    let target = if multiline {
        summary = format!("{} {}", item.target.lines().count(), tr("lines"));
        summary.as_str()
    } else {
        item.target.as_str()
    };
    let title = format!("{action}   {target}");
    if response.clicked() {
        item.open = !item.open;
    }
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Button,
            response.enabled(),
            item.open,
            format!("{title}, {status}"),
        )
    });
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(item.open));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let body_id = response.id.with("body");
    let body_mounted = Presence::is_mounted(ui.ctx(), body_id.with("presence"));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let state = Interaction::sample(&response, t);
        // The layout and the receipt follow the click immediately. Only the
        // surface and the affordance settle, even for long, scrollable output.
        let angle = Spring::FastSpatial.sample(
            ui.ctx(),
            response.id.with("disclosure"),
            item.open,
            t.motion,
        );
        let fill =
            Spring::Effects.sample(ui.ctx(), response.id.with("surface"), item.open, t.motion);
        let shape = state.list_radius(first, last && !item.open && !body_mounted);
        painter.rect_filled(rect, shape, t.container.lerp_to_gamma(t.raised, fill));
        state.paint(painter, rect, shape, t.text, t.primary);
        let y = rect.center().y;
        let title_y = if compact { y - 11. } else { y };
        let status_y = if compact { y + 12. } else { y };
        let status_x = if compact {
            rect.left() + 42.
        } else {
            rect.right() - 143.
        };
        let limit = if compact {
            rect.right() - 40.
        } else {
            status_x - 12.
        };
        let start = rect.left() + 42.;
        let font = ty::title_small();
        let label = elide(painter, action, font.clone(), (limit - start).max(1.));
        let complete = label == action;
        if item.status == Status::Pending && !queued && t.motion && active {
            motion::wave(ui, t, rect.left() + 10., title_y, 24.);
        } else {
            painter.text(
                pos2(rect.left() + 22., title_y),
                Align2::CENTER_CENTER,
                glyph,
                symbol(20.),
                tone,
            );
        }
        let label_rect = painter.text(
            pos2(start, title_y),
            Align2::LEFT_CENTER,
            label,
            font,
            t.text,
        );
        let target_x = label_rect.right() + 12.;
        if complete && !target.is_empty() && limit - target_x > 24. {
            let font = ty::body_medium();
            let target = if matches!(item.label.as_str(), "read" | "write" | "edit") {
                crate::workspace::middle_elide(painter, target, font.clone(), limit - target_x)
            } else {
                elide(painter, target, font.clone(), limit - target_x)
            };
            painter.text(
                pos2(target_x, title_y),
                Align2::LEFT_CENTER,
                target,
                font,
                t.muted,
            );
        }
        painter.text(
            pos2(status_x, status_y),
            Align2::LEFT_CENTER,
            elide(
                painter,
                &status,
                ty::label_large(),
                if compact { width - 80. } else { 104. },
            ),
            ty::label_large(),
            tone,
        );
        chevron(painter, pos2(rect.right() - 23., y), angle, t.muted);
    }
    let col = collapsible(ui, body_id, item.open, t.motion, |ui| {
        Frame::new()
            .fill(t.base)
            .inner_margin(Margin::symmetric(16, 12))
            .corner_radius(shape::list(false, last, 0., 0.))
            .show(ui, |ui| {
                ui.set_width((width - 32.).max(1.));
                if item.label == "exec" && !item.target.is_empty() {
                    // PowerShell commands often wrap to dozens of lines
                    // without a newline. Bound the rendered height, keeping
                    // the full command scrollable and the exit code in view.
                    let command = ScrollArea::vertical()
                        .id_salt(("command", response.id))
                        .min_scrolled_height(180.)
                        .max_height(180.)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let font = if multiline {
                                ty::code_medium()
                            } else {
                                ty::title_small()
                            };
                            plain(ui, &item.target, font, 20., t.text);
                        });
                    if multiline || command.content_size.y > command.inner_rect.height() {
                        copy(ui, t, &item.target);
                    }
                } else if !item.target.is_empty() {
                    plain(ui, &item.target, ty::title_small(), 20., t.text);
                }
                if let Some(command) = item.command {
                    ui.add_space(4.);
                    if let Some(ms) = command.timeout_ms {
                        plain(
                            ui,
                            &format!("{} {ms} ms", tr("Time limit")),
                            ty::label_large(),
                            20.,
                            tone,
                        );
                    } else if let Some(code) = command.code {
                        plain(
                            ui,
                            &format!("{} {code}", tr("Exit code")),
                            ty::label_large(),
                            20.,
                            tone,
                        );
                    }
                }
                if item.truncated {
                    plain(ui, tr("Partial output"), ty::label_large(), 20., t.muted);
                }

                if let Some(hint) = item.command.and_then(CommandReport::access_detail) {
                    ui.add_space(4.);
                    plain(ui, hint, ty::body_medium(), 20., t.text);
                    if crate::elevation::can_offer_admin(ui.ctx())
                        && inline_action(ui, t, tr("Request administrator access"))
                    {
                        // Only request the confirmation UI. Never forward a command or replay it.
                        crate::elevation::request_admin(ui.ctx());
                    }
                }
                if let Some(hint) = item.command.and_then(|report| report.robocopy_hint) {
                    ui.add_space(4.);
                    plain(ui, tr(hint.trim_start()), ty::body_medium(), 20., t.text);
                }
                if !item.displayed_output().is_empty() {
                    ui.add_space(6.);
                    if item.label == "exec" {
                        // The transcript allocates its rows from zero height.
                        // Let short lines size themselves and cap long logs at
                        // twelve complete lines instead of the nested 64 px fallback.
                        ScrollArea::vertical()
                            .id_salt(("console", response.id))
                            .min_scrolled_height(240.)
                            .max_height(240.)
                            .stick_to_bottom(item.status == Status::Failed)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                plain(ui, item.displayed_output(), ty::code_medium(), 20., t.text);
                            });
                    } else {
                        let font = if item.reports.is_some() {
                            ty::body_medium()
                        } else {
                            ty::code_medium()
                        };
                        plain(ui, item.displayed_output(), font, 20., t.text);
                    }
                } else if item.output.is_empty() {
                    let message = if queued {
                        tr("Queued")
                    } else if item.status == Status::Pending {
                        tr("Waiting for a result")
                    } else {
                        tr("No output was supplied.")
                    };
                    plain(ui, message, ty::body_medium(), 20., t.muted);
                }
                if let Some(command) = item.command {
                    ui.add_space(4.);
                    if let Some([checks, launch, run]) = command.timings_ms {
                        let times = format!(
                            "{} {checks} ms · {} {launch} ms · {} {run} ms",
                            tr("Preparation"),
                            tr("Startup"),
                            tr("Execution and cleanup"),
                        );
                        plain(ui, &times, ty::body_medium(), 20., t.muted);
                    }
                    if matches!(item.status, Status::Timeout | Status::Interrupted) {
                        plain(
                            ui,
                            tr("Check for partial changes before running the command again."),
                            ty::body_medium(),
                            20.,
                            t.text,
                        );
                    }
                    plain(ui, command.detail(), ty::body_medium(), 20., t.muted);
                }
                // The exact name helps a diagnosis, next to the receipt.
                let tool = Some(&item.label).filter(|name| *name != action);
                for (caption, id) in [("Tool", tool), ("Receipt", item.receipt.as_ref())] {
                    if let Some(id) = id {
                        let text = format!("{} {id}", tr(caption));
                        plain(ui, &text, ty::body_medium(), 20., t.muted);
                    }
                }
                if !item.output.is_empty() {
                    if item.console.is_some() || item.reports.is_some() {
                        copy_button(ui, t, &item.output, tr("Copy receipt"), 228.);
                    } else {
                        copy(ui, t, &item.output);
                    }
                }
            });
    });
    if last {
        ui.add_space(8.);
    }
    response.clicked()
        || (col.mounted && (!col.active || col.spatial < 0.999 || col.effects < 0.999))
}

/// Single-line M3E input used by `ask_card`. Returns the trimmed text and
/// whether pressing `Enter` submitted a non-empty value.
fn ask_text_field(
    ui: &mut Ui,
    t: Theme,
    field_id: Id,
    hint: &str,
    min_height: f32,
) -> (String, bool) {
    let mut text = ui
        .data(|d| d.get_temp::<String>(field_id))
        .unwrap_or_default();
    let width = ui.available_width();
    let frame = Frame::NONE
        .fill(t.container)
        .corner_radius(shape::MEDIUM)
        .show(ui, |ui| {
            ui.add(
                TextEdit::singleline(&mut text)
                    .id(field_id)
                    .hint_text(RichText::new(hint).color(t.muted))
                    .frame(false)
                    .vertical_align(Align::Center)
                    .margin(Margin::symmetric(16, 0))
                    .font(ty::body_large())
                    .min_size(vec2(width, min_height))
                    .desired_width((width - 32.).max(1.)),
            )
        });
    let response = frame.inner;
    let stroke = if response.has_focus() {
        Stroke::new(2_f32, t.primary)
    } else if response.hovered() {
        Stroke::new(1_f32, t.text)
    } else {
        Stroke::new(1_f32, t.outline)
    };
    ui.painter().rect_stroke(
        frame.response.rect,
        shape::MEDIUM,
        stroke,
        StrokeKind::Inside,
    );
    let trimmed = text.trim().to_owned();
    let enter_submit = !trimmed.is_empty()
        && response.lost_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.data_mut(|d| d.insert_temp(field_id, text));
    (trimmed, enter_submit)
}

/// The ask gate: the daemon's question, selectable chips plus an optional
/// custom free-text fallback when options exist, or a free-form field when it
/// offered none. One answer string leaves the card; several selected labels
/// are joined in option order so none is dropped.
fn ask_card(ui: &mut Ui, t: Theme, gate: &PendingApproval) -> Option<super::MessageAction> {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.;
        ui.label(
            RichText::new(icon::QUESTION)
                .font(crate::design::symbol(20.))
                .color(t.primary),
        );
        ui.label(
            RichText::new(tr("Kepik needs your input"))
                .font(ty::emphasized(ty::title_medium()))
                .color(t.text),
        );
    });
    ui.add_space(6.);
    ui.add(
        egui::Label::new(
            RichText::new(&gate.description)
                .font(ty::body_medium())
                .color(t.text),
        )
        .wrap(),
    );
    ui.add_space(10.);

    let (answer, enter_submit) = if gate.options.is_empty() {
        let field_id = ui.id().with(("gate-answer", &gate.gate_id));
        let result = ask_text_field(ui, t, field_id, tr("Type your answer"), 48.);
        ui.add_space(10.);
        result
    } else {
        let selection_id = ui.id().with(("gate-selection", &gate.gate_id));
        let mut selected = ui
            .data(|d| d.get_temp::<BTreeSet<usize>>(selection_id))
            .unwrap_or_else(|| BTreeSet::from([0]));
        selected.retain(|index| *index < gate.options.len());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            let font = ty::label_large();
            let max_w = ui.available_width().max(1.);
            for (index, option) in gate.options.iter().enumerate() {
                let is_selected = selected.contains(&index);
                let label_w = ui
                    .painter()
                    .layout_no_wrap(option.clone(), font.clone(), t.text)
                    .size()
                    .x;
                let width = (label_w + if is_selected { 55. } else { 36. }).min(max_w);
                if answer_chip(ui, t, option, is_selected, width).clicked() {
                    if gate.multiple {
                        if !selected.remove(&index) {
                            selected.insert(index);
                        }
                    } else {
                        selected = BTreeSet::from([index]);
                    }
                }
            }
        });
        ui.add_space(8.);
        let custom_id = ui.id().with(("gate-custom-answer", &gate.gate_id));
        let (custom_answer, enter_submit) =
            ask_text_field(ui, t, custom_id, tr("Other answer..."), 40.);
        let chip_answer = selected
            .iter()
            .filter_map(|index| gate.options.get(*index))
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        ui.data_mut(|d| d.insert_temp(selection_id, selected));
        ui.add_space(10.);
        let answer = if custom_answer.is_empty() {
            chip_answer
        } else {
            custom_answer
        };
        (answer, enter_submit)
    };

    let font = ty::emphasized(ty::label_large());
    let max_w = ui.available_width().max(1.);
    let send_label = tr("Send");
    let send_w = (ui
        .painter()
        .layout_no_wrap(send_label.into(), font.clone(), t.text)
        .size()
        .x
        + 44.)
        .min(max_w);
    let dismiss_label = tr("Dismiss");
    let dismiss_w = (ui
        .painter()
        .layout_no_wrap(dismiss_label.into(), font, t.text)
        .size()
        .x
        + 44.)
        .min(max_w);
    let can_send = !answer.trim().is_empty();
    let (send, dismiss) = ui
        .horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            let send = ui
                .add_enabled_ui(can_send, |ui| {
                    control(
                        ui,
                        t,
                        icon::SEND,
                        send_label,
                        Kind::Primary,
                        vec2(send_w, 40.),
                    )
                })
                .inner;
            let dismiss = control(
                ui,
                t,
                icon::X,
                dismiss_label,
                Kind::Plain,
                vec2(dismiss_w, 40.),
            );
            (send, dismiss)
        })
        .inner;
    if can_send && (send.clicked() || enter_submit) {
        Some(super::MessageAction::AnswerGate {
            gate_id: gate.gate_id.clone(),
            answer,
        })
    } else if dismiss.clicked() {
        Some(super::MessageAction::DismissAskGate {
            gate_id: gate.gate_id.clone(),
        })
    } else {
        None
    }
}

/// One selectable answer chip in the ask card. Filled with the accent when
/// selected, outlined otherwise, matching the other Material 3 chips.
fn answer_chip(ui: &mut Ui, t: Theme, label: &str, selected: bool, width: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 40.), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            label,
        )
    });
    let state = Interaction::sample(&response, t);
    let p = ui.painter();
    let visual = Rect::from_center_size(rect.center(), vec2(width, 32.));
    let radius = CornerRadius::same(shape::SMALL);
    let ink = if selected { t.on_accent } else { t.text };
    if selected {
        p.rect_filled(visual, radius, t.accent);
    } else {
        p.rect_stroke(
            visual,
            radius,
            Stroke::new(1_f32, t.control_outline),
            StrokeKind::Inside,
        );
    }
    state.paint(p, visual, radius, ink, t.primary);
    let start = if selected { 31. } else { 12. };
    if selected {
        p.text(
            rect.left_center() + vec2(16., 0.),
            Align2::CENTER_CENTER,
            icon::CHECK,
            symbol(18.),
            ink,
        );
    }
    let font = ty::label_large();
    let visible = elide(p, label, font.clone(), (width - start - 12.).max(0.));
    p.text(
        rect.left_center() + vec2(start, 0.),
        Align2::LEFT_CENTER,
        visible,
        font,
        ink,
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn approval_card(
    ui: &mut Ui,
    t: Theme,
    gate: &PendingApproval,
    mode: Option<PermissionMode>,
) -> Option<super::MessageAction> {
    let risk = gate.command_risk();
    let heading = if risk.is_some() && mode == Some(PermissionMode::FullAccess) {
        tr("Approval required even with Full access")
    } else {
        tr("Approval required")
    };
    ui.spacing_mut().item_spacing.y = 8.;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.;
        let (glyph, ink) = if risk.is_some() {
            (icon::WARNING, t.error)
        } else {
            (icon::LOCK, t.primary)
        };
        ui.label(RichText::new(glyph).font(symbol(20.)).color(ink));
        ui.add(
            egui::Label::new(
                RichText::new(heading)
                    .font(ty::emphasized(ty::title_medium()))
                    .color(t.text),
            )
            .wrap(),
        );
    });
    let (explanation, preview) = match risk {
        Some((reason, command)) => (tr(reason), Some(command)),
        None => {
            let description = match gate.description.as_str() {
                "exec execution" => tr("Run this command?"),
                "py execution" => tr("Run this Python code?"),
                other => other,
            };
            (description, gate.preview.as_deref())
        }
    };
    plain(ui, explanation, ty::body_medium(), 20., t.text);
    if let Some(preview) = preview {
        // Keep the decision visible and give the entire preview its own
        // selectable, vertically scrollable region. Never elide command text.
        let height = (ui.clip_rect().height() * 0.32).clamp(60., 160.);
        Frame::NONE
            .fill(t.surface)
            .corner_radius(shape::MEDIUM)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical()
                    .id_salt("approval-preview")
                    .min_scrolled_height(height)
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| plain(ui, preview, ty::code_medium(), 20., t.text));
            });
    }

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8., 8.);
        let width = ui.available_width().max(1.);
        let measure = |ui: &Ui, label: &str, font: FontId| {
            let text = ui.painter().layout_no_wrap(label.into(), font, t.text);
            // Same 27 pt icon slot and 8 pt side insets as design::control.
            vec2((text.size().x + 44.).min(width), 40.)
        };
        let font = ty::emphasized(ty::label_large());
        let allow = tr("Allow once");
        let deny = tr("Deny");
        let allow_size = measure(ui, allow, font.clone());
        let deny_size = measure(ui, deny, ty::label_large());
        let mut action = None;
        if control(ui, t, icon::CHECK, allow, Kind::Primary, allow_size).clicked() {
            action = Some(super::MessageAction::ApproveGate {
                gate_id: gate.gate_id.clone(),
            });
        }
        if control(ui, t, icon::X, deny, Kind::Plain, deny_size).clicked() {
            action = Some(super::MessageAction::DenyGate {
                gate_id: gate.gate_id.clone(),
            });
        }

        let (Some(PermissionMode::Ask | PermissionMode::Auto), Some(scope)) =
            (mode, gate.session_scope())
        else {
            return action;
        };
        let prefix = tr("Allow for this chat");
        let scope_room = width - measure(ui, &format!("{prefix} ()"), font.clone()).x;
        let short = if scope_room > 16. {
            crate::workspace::middle_elide(ui.painter(), scope, font.clone(), scope_room)
        } else {
            scope.to_owned()
        };
        let similar = format!("{prefix} ({short})");
        let similar_size = measure(ui, &similar, font.clone());
        if control(
            ui,
            t,
            icon::CHECK_CIRCLE,
            &similar,
            Kind::Tonal,
            similar_size,
        )
        .on_hover_text(format!(
            "{} · {scope}",
            tr("Always allow similar (session)")
        ))
        .clicked()
        {
            action = Some(super::MessageAction::ApproveSimilarGate {
                gate_id: gate.gate_id.clone(),
            });
        }
        let full = tr("Switch to Full access");
        let full_size = measure(ui, full, font);
        if full_access_control(ui, t, icon::TERMINAL, full, full_size).clicked() {
            action = Some(super::MessageAction::SwitchFullAccessAndApprove {
                gate_id: gate.gate_id.clone(),
            });
        }
        action
    })
    .inner
}

fn full_access_control(
    ui: &mut Ui,
    t: Theme,
    glyph: &str,
    label: &str,
    size: egui::Vec2,
) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    if !label.is_empty() {
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), label));
    }
    let p = ui.painter();
    let state = Interaction::sample(&r, t);
    let radius = shape::button(Kind::Tonal, size.y, state.press);
    p.rect_filled(rect, radius, t.tertiary_container);
    state.paint(
        p,
        rect,
        radius,
        t.on_tertiary_container,
        t.on_tertiary_container,
    );
    let font = ty::emphasized(ty::label_large());
    let icon_w = if glyph.is_empty() { 0. } else { 27. };
    let text = elide(p, label, font.clone(), (size.x - 16. - icon_w).max(0.));
    let w = p
        .layout_no_wrap(text.clone(), font.clone(), t.on_tertiary_container)
        .size()
        .x;
    let x = rect.center().x - (w + icon_w) * 0.5;
    if icon_w > 0. {
        p.text(
            pos2(x + 9., rect.center().y),
            Align2::CENTER_CENTER,
            glyph,
            symbol(20.),
            t.on_tertiary_container,
        );
    }
    p.text(
        pos2(x + icon_w, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        t.on_tertiary_container,
    );
    r.on_hover_cursor(CursorIcon::PointingHand)
}

fn is_burst_eligible(item: &Activity) -> bool {
    item.agent.is_none()
        && matches!(
            item.status,
            Status::Succeeded | Status::Cached | Status::Exited | Status::NoMatch
        )
}

#[derive(Clone, Copy)]
enum ToolCategory {
    Read,
    Search,
    Edit,
    Command,
    Web,
    Tool,
}

fn tool_category(label: &str) -> ToolCategory {
    match label {
        "read" | "list" | "list_dir" => ToolCategory::Read,
        "glob" | "search" | "grep" => ToolCategory::Search,
        "write" | "edit" | "apply_patch" => ToolCategory::Edit,
        "exec" | "shell" | "bash" => ToolCategory::Command,
        _ if label.starts_with("web_") || matches!(label, "fetch" | "web_search" | "web_fetch") => {
            ToolCategory::Web
        }
        _ => ToolCategory::Tool,
    }
}

fn burst_summary(rows: &[Row], count: usize) -> String {
    let mut reads = 0usize;
    let mut searches = 0usize;
    let mut edits = 0usize;
    let mut commands = 0usize;
    let mut web = 0usize;
    let mut tools = 0usize;
    for row in rows {
        let Row::Activity(item) = row else {
            continue;
        };
        match tool_category(&item.label) {
            ToolCategory::Read => reads += 1,
            ToolCategory::Search => searches += 1,
            ToolCategory::Edit => edits += 1,
            ToolCategory::Command => commands += 1,
            ToolCategory::Web => web += 1,
            ToolCategory::Tool => tools += 1,
        }
    }
    let mut parts = Vec::new();
    let push_unit = |parts: &mut Vec<String>, count: usize, singular: &str, plural: &str| {
        if count == 1 {
            parts.push(format!("1 {singular}"));
        } else if count > 1 {
            parts.push(format!("{count} {plural}"));
        }
    };
    push_unit(&mut parts, reads, tr("read"), tr("reads"));
    push_unit(&mut parts, searches, tr("search"), tr("searches"));
    push_unit(&mut parts, edits, tr("edit"), tr("edits"));
    push_unit(&mut parts, commands, tr("command"), tr("commands"));
    if web > 0 {
        parts.push(format!("{web} {}", tr("web")));
    }
    push_unit(&mut parts, tools, tr("tool"), tr("tools"));
    format!("{count} {} · {}", tr("tool calls"), parts.join(", "))
}

fn tool_burst(
    ui: &mut Ui,
    t: Theme,
    summary: &str,
    open: &mut bool,
    add: impl FnOnce(&mut Ui),
) -> bool {
    ui.add_space(6.);
    let font = ty::emphasized(ty::label_large());
    let width = (ui
        .painter()
        .layout_no_wrap(summary.into(), font.clone(), t.text)
        .size()
        .x
        + 72.)
        .min(ui.available_width());
    let (rect, response) = ui.allocate_exact_size(vec2(width, 40.), Sense::click());
    if response.clicked() {
        *open = !*open;
    }
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Button, response.enabled(), *open, summary)
    });
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(*open));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let state = Interaction::sample(&response, t);
        let radius = shape::button(Kind::Soft, rect.height(), state.press);
        let emphasis =
            Spring::Effects.sample(ui.ctx(), response.id.with("surface"), *open, t.motion);
        p.rect_filled(rect, radius, t.container.lerp_to_gamma(t.raised, emphasis));
        state.paint(p, rect, radius, t.text, t.primary);
        let y = rect.center().y;
        p.text(
            pos2(rect.left() + 18., y),
            Align2::CENTER_CENTER,
            icon::CHECK_CIRCLE,
            symbol(18.),
            t.success,
        );
        let title = elide(p, summary, font.clone(), (width - 68.).max(1.));
        p.text(
            pos2(rect.left() + 34., y),
            Align2::LEFT_CENTER,
            title,
            font,
            t.muted.lerp_to_gamma(t.text, emphasis),
        );
        let angle =
            Spring::FastSpatial.sample(ui.ctx(), response.id.with("burst"), *open, t.motion);
        chevron(p, pos2(rect.right() - 18., y), angle, t.muted);
    }
    let col = collapsible(ui, response.id.with("body"), *open, t.motion, |ui| {
        let body = Frame::new()
            .inner_margin(Margin {
                left: 16,
                right: 0,
                top: 4,
                bottom: 4,
            })
            .show(ui, add);
        let rect = body.response.rect;
        rail(ui, rect, rect.left() + 6., t.outline);
    });
    ui.add_space(8.);
    response.clicked()
        || (col.mounted && (!col.active || col.spatial < 0.999 || col.effects < 0.999))
}

#[cfg(test)]
mod virtualization_tests {
    use super::*;
    use egui::{Context, Event, PointerButton, RawInput, Shape};
    use serde_json::json;

    #[test]
    fn copied_indication_rearms_after_intermediate_repaints() {
        use std::time::Duration;
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let theme = Theme::new(Color32::BLUE, false, true);
        let sample = |time, seed: bool| {
            let out = ctx.run(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if seed {
                            let id = ui.next_auto_id().with("copied");
                            ui.data_mut(|d| d.insert_temp(id, 1.6_f64));
                        }
                        copy_button(ui, theme, "fixture", "Copy", 112.);
                    });
                },
            );
            let copied = out
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == tr("Copied")));
            (
                copied,
                out.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            )
        };
        sample(0., true);
        sample(0.1, false);
        let (visible, delay) = sample(0.8, false);
        assert!(visible);
        assert!(
            delay > Duration::ZERO && delay <= Duration::from_millis(800),
            "delay={delay:?}"
        );
        let (visible, delay) = sample(1.59, false);
        assert!(visible && delay <= Duration::from_millis(11));
        assert!(!sample(1.61, false).0);
    }

    #[test]
    fn transcript_viewport_culls_offscreen_rows_and_clears_on_attach() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let theme = Theme::new(Color32::BLUE, false, false);

        let mut replay = Vec::new();
        for n in 0..80 {
            replay.push(json!({
                "event": "turn_start",
                "session": "long",
                "turn_id": format!("t{n}"),
                "journal_n": n * 4 + 1
            }));
            replay.push(json!({
                "event": "user",
                "session": "long",
                "turn_id": format!("t{n}"),
                "journal_n": n * 4 + 2,
                "text": format!("Prompt {n}: explain item {n}")
            }));
            replay.push(json!({
                "event": "assistant",
                "session": "long",
                "turn_id": format!("t{n}"),
                "journal_n": n * 4 + 3,
                "text": format!("Answer {n}: detailed explanation for row {n}.\n\nSecond line for row {n}.")
            }));
            replay.push(json!({
                "event": "turn_end",
                "session": "long",
                "turn_id": format!("t{n}"),
                "journal_n": n * 4 + 4,
                "reason": "done"
            }));
        }

        let mut conv = Conversation::default();
        conv.attach(&json!({
            "session": {"session_id": "long"},
            "running": false,
            "replay": replay
        }));

        // Frame 0 measures all rows; stick_to_bottom jumps to the end.
        for step in 0..2 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 420.))),
                time: Some(step as f64 * 0.05),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    conv.show(ui, &theme, true);
                });
            });
        }

        // Subsequent frame at bottom culls offscreen rows strictly above overscan.
        conv.layout_cache.culled_rows = 0;
        conv.layout_cache.rendered_rows = 0;
        conv.layout_cache.skipped_ranges = 0;
        let out = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 420.))),
                time: Some(0.15),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    conv.show(ui, &theme, true);
                });
            },
        );
        assert!(
            conv.layout_cache.culled_rows > 100,
            "expected offscreen rows culled, got {}",
            conv.layout_cache.culled_rows
        );
        assert!(
            conv.layout_cache.rendered_rows < 40,
            "expected only visible + overscan rows rendered, got {}",
            conv.layout_cache.rendered_rows
        );
        assert_eq!(
            conv.layout_cache.skipped_ranges, 1,
            "at the end, skip the entire measured prefix as a single range"
        );
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(t) if t.galley.job.text.contains("Answer 79")
        )));
        assert!(!out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(t) if t.galley.job.text.contains("Prompt 0")
        )));

        // Re-attaching clears per-row layout cache cleanly.
        conv.attach(&json!({"session": {"session_id": "fresh"}, "running": false}));
        assert!(conv.layout_cache.entries.is_empty());
    }

    fn transcript(ctx: &Context, conv: &mut Conversation, width: f32) -> egui::FullOutput {
        let theme = Theme::new(Color32::BLUE, false, false);
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 420.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    conv.show(ui, &theme, true);
                });
            },
        )
    }

    fn line(out: &egui::FullOutput, text: &str) -> Option<egui::Pos2> {
        out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == text => Some(t.pos),
            _ => None,
        })
    }

    #[test]
    fn previous_width_restores_wrapping_and_latest_until_a_stream_changes() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let mut conv = Conversation::default();
        conv.attach(&json!({"session":{"session_id":"widths"}}));
        conv.frame(&json!({"session":"widths","event":"turn_start","turn_id":"live"}));
        for i in 0..40 {
            conv.frame(&json!({"session":"widths","event":"user",
                "text":format!("Question {i} {}", "more text to wrap ".repeat(9))}));
        }
        conv.frame(&json!({"session":"widths","event":"text","text":"Latest reply"}));
        let settle = |conv: &mut Conversation, width| {
            transcript(&ctx, conv, width);
            let out = transcript(&ctx, conv, width);
            let last = line(&out, "Latest reply").expect("reply at the bottom");
            assert!(!conv.show_latest);
            (conv.layout_cache.height(), last)
        };
        let narrow = settle(&mut conv, 410.);
        let wide = settle(&mut conv, 720.);
        assert!(narrow.0 > wide.0 + 500.);
        conv.layout_cache.built_entries = 0;
        conv.layout_cache.rendered_rows = 0;
        for _ in 0..2 {
            assert_eq!(settle(&mut conv, 410.), narrow);
            assert_eq!(settle(&mut conv, 720.), wide);
        }
        assert_eq!(conv.layout_cache.built_entries, 0);
        assert!(conv.layout_cache.rendered_rows < 8 * 20);
        conv.frame(
            &json!({"session":"widths","event":"text","text":" additional prose".repeat(90)}),
        );
        transcript(&ctx, &mut conv, 410.);
        assert_eq!(conv.layout_cache.built_entries, 41);
        assert!(conv.layout_cache.height() > narrow.0 + 100.);
    }

    #[test]
    fn previous_width_expires_when_a_tool_opens_with_motion_disabled() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let mut conv = Conversation::default();
        conv.attach(&json!({"session":{"session_id":"controls"},"replay":[
            {"session":"controls","event":"turn_start","turn_id":"t"},
            {"session":"controls","event":"tool","call_id":"c","tool":"read","arguments":{"path":"a.rs"}},
            {"session":"controls","event":"result","call_id":"c","tool":"read","status":"succeeded","executed":true,"text":"Receipt contents"}
        ]}));
        transcript(&ctx, &mut conv, 610.);
        let closed = conv.layout_cache.height();
        let out = transcript(&ctx, &mut conv, 510.);
        let pos = line(&out, "a.rs").unwrap() + vec2(5., 5.);
        let theme = Theme::new(Color32::BLUE, false, false);
        for pressed in [true, false] {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(510., 420.))),
                    events: vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        conv.show(ui, &theme, true);
                    });
                },
            );
        }
        assert!(conv.pinned_rows.contains(&0));
        conv.layout_cache.built_entries = 0;
        let reopened = transcript(&ctx, &mut conv, 610.);
        assert_eq!(conv.layout_cache.built_entries, 1);
        assert!(line(&reopened, "Receipt contents").is_some());
        assert!(conv.layout_cache.height() > closed);
    }

    #[test]
    fn cached_history_keeps_search_anchor_while_the_stream_grows() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let mut conv = Conversation::default();
        conv.attach(&json!({"session":{"session_id":"search"}}));
        for n in 0..96 {
            for (event, text) in [
                ("turn_start", String::new()),
                ("user", format!("Question {n}")),
                ("assistant", format!("Exact answer {n}")),
                ("turn_end", String::new()),
            ] {
                conv.frame(
                    &json!({"session":"search","event":event,"turn_id":format!("t{n}"),
                    "text":text,"reason":"done"}),
                );
            }
        }
        conv.frame(&json!({"session":"search","event":"turn_start","turn_id":"live"}));
        conv.frame(&json!({"session":"search","event":"text","text":"First"}));
        for _ in 0..3 {
            transcript(&ctx, &mut conv, 580.);
        }
        assert!(conv.reveal_turn("t37", Some("assistant"), None));
        transcript(&ctx, &mut conv, 580.);
        let found = transcript(&ctx, &mut conv, 580.);
        let anchor = line(&found, "Exact answer 37").expect("search target in view");
        assert!((120.0..300.0).contains(&anchor.y));
        let before = conv.layout_cache.height();
        let live = conv.streaming.unwrap();
        for _ in 0..5 {
            let idle = transcript(&ctx, &mut conv, 580.);
            assert_eq!(line(&idle, "Exact answer 37"), Some(anchor));
            assert_eq!(conv.layout_cache.height(), before);
            assert_ne!(conv.layout_cache.last_rendered, Some(live));
        }
        conv.layout_cache.rendered_rows = 0;
        conv.layout_cache.skipped_ranges = 0;
        conv.layout_cache.built_entries = 0;
        for _ in 0..100 {
            conv.frame(&json!({"session":"search","event":"text","text":" more"}));
        }
        conv.frame(&json!({"session":"search","event":"provider_request","request_id":"next"}));
        let after = transcript(&ctx, &mut conv, 580.);
        assert_eq!(conv.layout_cache.last_rendered, Some(live));
        assert_eq!(line(&after, "Exact answer 37"), Some(anchor));
        assert!(
            conv.layout_cache.height() > before + 50.,
            "new wrapping must be measured even after a provider boundary"
        );
        assert!(conv.layout_cache.rendered_rows < 45);
        assert_eq!(conv.layout_cache.skipped_ranges, 2);
        assert_eq!(
            conv.layout_cache.built_entries, 0,
            "reuse the structure for text deltas"
        );
        assert!(conv.pinned_rows.is_empty(), "the dirty tail was consumed");

        // A reflow must discard old wrapping even far away from the viewport.
        conv.layout_cache.rendered_rows = 0;
        transcript(&ctx, &mut conv, 440.);
        assert!(conv.layout_cache.rendered_rows >= 193);
    }

    #[test]
    fn cached_tools_regroup_across_hidden_rows_when_a_receipt_arrives() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let mut conv = Conversation::default();
        conv.attach(&json!({"session":{"session_id":"tools"}}));
        conv.configure(false, false, false);
        let send = |conv: &mut Conversation, mut event: serde_json::Value| {
            event["session"] = json!("tools");
            conv.frame(&event);
        };
        send(&mut conv, json!({"event":"turn_start","turn_id":"t"}));
        send(
            &mut conv,
            json!({"event":"tool","call_id":"a","tool":"read","arguments":{"path":"a.rs"}}),
        );
        send(
            &mut conv,
            json!({"event":"result","call_id":"a","tool":"read","status":"succeeded","executed":true}),
        );
        send(
            &mut conv,
            json!({"event":"thinking","response_id":"m","summary":true,"text":"Hidden"}),
        );
        send(
            &mut conv,
            json!({"event":"tool","call_id":"b","tool":"read","arguments":{"path":"b.rs"}}),
        );
        let pending = transcript(&ctx, &mut conv, 660.);
        assert!(line(&pending, "a.rs").is_some());
        assert!(line(&pending, tr("Running")).is_some());
        send(
            &mut conv,
            json!({"event":"result","call_id":"b","tool":"read","status":"succeeded","executed":true}),
        );
        let done = transcript(&ctx, &mut conv, 660.);
        let label = format!("2 {} · 2 {}", tr("tool calls"), tr("reads"));
        assert!(line(&done, &label).is_some());
        assert_eq!(conv.layout_cache.entries.len(), 1);
        let group = conv.layout_cache.entries[0].burst.as_deref().unwrap();
        assert_eq!(group.count, 2);
        conv.layout_cache.built_entries = 0;
        transcript(&ctx, &mut conv, 660.);
        assert_eq!(
            conv.layout_cache.built_entries, 0,
            "reuse the cached group and label"
        );
        conv.configure(false, true, false);
        let shown = transcript(&ctx, &mut conv, 660.);
        assert!(line(&shown, &label).is_none());
        assert!(line(&shown, "a.rs").is_some());
        assert!(line(&shown, "b.rs").is_some());
        assert_eq!(conv.layout_cache.entries.len(), 3);
    }

    #[test]
    fn exiting_hover_action_bar_is_non_interactive() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        let theme = Theme::new(Color32::BLUE, false, true);
        let mut conv = Conversation::default();
        conv.attach(&json!({
            "session": {"session_id": "s"},
            "running": false,
            "replay": [
                {"event": "turn_start", "session": "s", "turn_id": "t1"},
                {"event": "user", "session": "s", "turn_id": "t1", "text": "Hello"},
                {"event": "assistant", "session": "s", "turn_id": "t1", "text": "World"},
                {"event": "turn_end", "session": "s", "turn_id": "t1", "reason": "done"}
            ]
        }));

        let run = |conv: &mut Conversation, time: f64, ptr: egui::Pos2, click: Option<bool>| {
            let mut events = vec![Event::PointerMoved(ptr)];
            if let Some(pressed) = click {
                events.push(Event::PointerButton {
                    pos: ptr,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            let mut action = None;
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(540., 400.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        action = conv.show(ui, &theme, true);
                    });
                },
            );
            (out, action)
        };

        let away = pos2(5., 350.);
        let (idle, _) = run(&mut conv, 0.0, away, None);
        let reply_pos = idle
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.job.text == "World" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap();

        // Settle hover over assistant reply.
        let mut hovered = idle;
        for step in 1..=20 {
            hovered = run(&mut conv, step as f64 * 0.016, reply_pos, None).0;
        }
        let branch_pos = hovered
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.job.text == icon::GIT_BRANCH => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("branch icon visible");

        // Move away: bar enters exit animation (still painted, but !interactive).
        let (exiting, _) = run(&mut conv, 0.40, away, None);
        assert!(exiting.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(t) if t.galley.job.text == icon::GIT_BRANCH
        )));
        // Clicking where the exiting branch icon sits must NOT fire Branch while exiting.
        run(&mut conv, 0.41, away, None);
        let _ = run(&mut conv, 0.415, branch_pos, Some(true));
        // Only if pointer stays away: verify when not re-hovered (press at away? No, click on exiting bar in 1 frame):
        // Wait: moving pointer to branch_pos is inside `bounds` (which re-activates hover on that frame),
        // so check that on the exit frame itself (`!interactive`), pressing on the exiting rect fires no action.
        let (_, press_action) = run(&mut conv, 0.416, away, Some(true));
        assert!(press_action.is_none());
    }
}
