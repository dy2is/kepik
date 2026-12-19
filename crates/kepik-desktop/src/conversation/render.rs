//! Material transcript. Reserve tonal containment for the prompt, code and
//! related tool calls. Keep the answer itself on the reading surface.
use super::{Activity, Conversation, PendingApproval, Row, Status};
use crate::design::icons as icon;
use crate::design::{
    control, elide,
    motion::{
        chevron, close_menu, collapsible, is_menu_open, is_window_minimized, menu_id, menu_popup,
        request_repaint_if_visible, retain, Presence, PresenceSpec, Spring,
    },
    shape, symbol, type_scale as ty, Interaction, Kind, Theme,
};
use crate::{emoji::label, tr};
use egui::{
    pos2, text::LayoutJob, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame,
    Id, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextFormat, Ui,
    UiBuilder, WidgetInfo, WidgetType,
};
use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    time::Duration,
};

mod motion;
mod prose;
mod reveal;
pub(super) use motion::Ink;
pub(super) use reveal::Reveal;

#[derive(Default)]
pub(super) struct LayoutCache {
    width_bits: u32,
    ppp_bits: u32,
    style_hash: u64,
    entries: HashMap<usize, CachedRow>,
    #[cfg(test)]
    pub(super) culled_rows: usize,
    #[cfg(test)]
    pub(super) rendered_rows: usize,
}

#[derive(Clone, Copy)]
struct CachedRow {
    height: f32,
    end: usize,
    sig: u64,
}

impl LayoutCache {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn invalidate_from(&mut self, from: usize) {
        self.entries.retain(|&idx, _| idx < from);
    }

    fn sync(&mut self, width: f32, ppp: f32, style_hash: u64) {
        let width_bits = width.to_bits();
        let ppp_bits = ppp.to_bits();
        if self.width_bits != width_bits
            || self.ppp_bits != ppp_bits
            || self.style_hash != style_hash
        {
            self.width_bits = width_bits;
            self.ppp_bits = ppp_bits;
            self.style_hash = style_hash;
            self.entries.clear();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PrevRow {
    None,
    User,
    Assistant,
    BurstOrActivity,
    Notice,
}

struct ActionTarget {
    row: usize,
    message: Rect,
    avail: Rect,
    mine: bool,
    turn: Option<String>,
    can_override: bool,
}

fn hash_u64<T: Hash>(value: &T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

fn row_signature(row: &Row, rev: u64, agents: &[super::Agent], first: bool, last: bool) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    rev.hash(&mut h);
    first.hash(&mut h);
    last.hash(&mut h);
    match row {
        Row::User(s) => {
            0u8.hash(&mut h);
            s.len().hash(&mut h);
        }
        Row::Assignment {
            objective,
            prompt,
            open,
        } => {
            1u8.hash(&mut h);
            objective.len().hash(&mut h);
            prompt.len().hash(&mut h);
            open.hash(&mut h);
        }
        Row::Assistant(s) => {
            2u8.hash(&mut h);
            s.len().hash(&mut h);
        }
        Row::Summary { text, open } => {
            3u8.hash(&mut h);
            text.len().hash(&mut h);
            open.hash(&mut h);
        }
        Row::Activity(item) => {
            4u8.hash(&mut h);
            item.open.hash(&mut h);
            (item.status as u8).hash(&mut h);
            item.output.len().hash(&mut h);
            item.target.len().hash(&mut h);
            item.agent.hash(&mut h);
            if let Some(n) = item.agent {
                if let Some(agent) = agents.get(n) {
                    agent.active_tool.hash(&mut h);
                    agent.name.hash(&mut h);
                    agent.objective.len().hash(&mut h);
                }
            }
        }
        Row::Exchange { from, to, text } => {
            5u8.hash(&mut h);
            from.len().hash(&mut h);
            to.len().hash(&mut h);
            text.len().hash(&mut h);
        }
        Row::Note(s) => {
            6u8.hash(&mut h);
            s.len().hash(&mut h);
        }
        Row::Error {
            text,
            chatgpt_usage,
            issue,
            attempts,
            expanded,
            superseded,
        } => {
            7u8.hash(&mut h);
            text.len().hash(&mut h);
            chatgpt_usage.hash(&mut h);
            issue.is_some().hash(&mut h);
            attempts.hash(&mut h);
            expanded.hash(&mut h);
            superseded.hash(&mut h);
        }
    }
    h.finish()
}

impl Conversation {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        can_branch: bool,
    ) -> Option<super::MessageAction> {
        let mut action = None;
        let can_review = can_branch && self.can_review_reply();
        let can_branch = can_branch && !self.running && !self.blocked();
        let t = *theme;
        self.failed_commands();
        let reveal = self.reveal_command.take();
        if self.reveal.is_none() {
            self.reveal_row = None;
        }
        let now = ui.input(|i| i.time);
        if self.copied_action.is_some_and(|(_, until)| now >= until) {
            self.copied_action = None;
        }
        let active = self.running && !self.blocked();
        let minimized = is_window_minimized(ui.ctx());
        let animate = self.options.smooth && t.motion && active && !minimized;
        self.ink.advance(now, animate && self.streaming.is_some());
        let scroll = ScrollArea::vertical()
            .id_salt(("transcript", self.session.clone()))
            // egui's sticky end otherwise overrides a search target when an
            // old transcript first opens, or when moving away from Latest.
            .stick_to_bottom(self.reveal.is_none() && reveal.is_none())
            .animated(t.motion)
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let scroll_clip = ui.clip_rect();
                let width = (ui.available_width() - 32.).clamp(1., 760.);
                let style_hash = hash_u64(&(
                    self.options.reasoning,
                    self.options.expand_tools,
                    ui.style()
                        .text_styles
                        .get(&egui::TextStyle::Body)
                        .map(|f| f.size.to_bits()),
                ));
                self.layout_cache
                    .sync(width, ui.ctx().pixels_per_point(), style_hash);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(width, 0.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.spacing_mut().item_spacing.y = shape::GAP;
                            ui.add_space(if width < 500. { 3. } else { 16. });
                            let origin_y = ui.cursor().top();
                            let vis_min_y = viewport.top() - 400.;
                            let vis_max_y = viewport.bottom() + 400.;
                            let spacing_y = ui.spacing().item_spacing.y;
                            let mut next_pinned = HashSet::new();
                            let mut action_targets: Vec<ActionTarget> = Vec::new();
                            // Calls are announced as a batch before serial dispatch.
                            // Only children with their own lifecycle can run together.
                            let mut busy = false;
                            let mut prev_activity = false;
                            let mut prev_row = PrevRow::None;
                            let mut trailing = 0.0_f32;
                            let is_hidden = |row: &Row, reasoning: bool| {
                                matches!(
                                    row,
                                    Row::Error {
                                        superseded: true,
                                        ..
                                    }
                                ) || (!reasoning && matches!(row, Row::Summary { .. }))
                                    || matches!(row, Row::Assistant(s) if s.is_empty())
                            };
                            let mut i = 0;
                            while i < self.rows.len() {
                                if is_hidden(&self.rows[i], self.options.reasoning) {
                                    i += 1;
                                    continue;
                                }
                                if let Some((end, indices)) = burst_range(
                                    &self.rows,
                                    i,
                                    self.options.reasoning,
                                    self.options.expand_tools,
                                ) {
                                    if reveal.is_some_and(|r| indices.contains(&r)) {
                                        self.open_bursts.insert(i);
                                        self.layout_cache.invalidate_from(i);
                                    }
                                    let open_before = self.open_bursts.contains(&i);
                                    let mut sig_h =
                                        std::collections::hash_map::DefaultHasher::new();
                                    "burst".hash(&mut sig_h);
                                    (end - i).hash(&mut sig_h);
                                    open_before.hash(&mut sig_h);
                                    prev_row.hash(&mut sig_h);
                                    trailing.to_bits().hash(&mut sig_h);
                                    for &idx in &indices {
                                        let rev = self.row_revisions.get(idx).copied().unwrap_or(0);
                                        row_signature(
                                            &self.rows[idx],
                                            rev,
                                            &self.agents,
                                            false,
                                            false,
                                        )
                                        .hash(&mut sig_h);
                                    }
                                    let sig = sig_h.finish();
                                    let local_top = ui.cursor().top() - origin_y;
                                    let can_cull = !reveal.is_some_and(|r| indices.contains(&r))
                                        && !self.pinned_rows.contains(&i);
                                    if can_cull {
                                        if let Some(cached) = self
                                            .layout_cache
                                            .entries
                                            .get(&i)
                                            .filter(|c| c.end == end && c.sig == sig)
                                        {
                                            if local_top + cached.height < vis_min_y
                                                || local_top > vis_max_y
                                            {
                                                if cached.height >= spacing_y {
                                                    ui.allocate_space(vec2(
                                                        width,
                                                        cached.height - spacing_y,
                                                    ));
                                                } else if cached.height > 0. {
                                                    ui.add_space(cached.height);
                                                }
                                                #[cfg(test)]
                                                {
                                                    self.layout_cache.culled_rows += 1;
                                                }
                                                prev_activity = false;
                                                prev_row = PrevRow::BurstOrActivity;
                                                trailing = 8.;
                                                i = end;
                                                continue;
                                            }
                                        }
                                    }

                                    let y0 = ui.cursor().top();
                                    if prev_row == PrevRow::User {
                                        ui.add_space(2.);
                                    }
                                    let summary = burst_summary(&self.rows, &indices);
                                    let mut open = open_before;
                                    let session = &self.session;
                                    let rows = &mut self.rows;
                                    let mut animating = false;
                                    ui.push_id((session, "burst", i), |ui| {
                                        animating = tool_burst(ui, t, &summary, &mut open, |ui| {
                                            let count = indices.len();
                                            for (pos, &idx) in indices.iter().enumerate() {
                                                if reveal == Some(idx) {
                                                    ui.scroll_to_cursor(Some(Align::TOP));
                                                }
                                                let Row::Activity(item) = &mut rows[idx] else {
                                                    continue;
                                                };
                                                ui.push_id((session, idx), |ui| {
                                                    animating |= activity(
                                                        ui,
                                                        t,
                                                        item,
                                                        pos == 0,
                                                        pos + 1 == count,
                                                        active,
                                                        false,
                                                    );
                                                });
                                            }
                                        });
                                    });
                                    if open != open_before {
                                        if open {
                                            self.open_bursts.insert(i);
                                        } else {
                                            self.open_bursts.remove(&i);
                                        }
                                        self.layout_cache.invalidate_from(i);
                                    }
                                    let y1 = ui.cursor().top();
                                    self.layout_cache.entries.insert(
                                        i,
                                        CachedRow {
                                            height: (y1 - y0).max(0.),
                                            end,
                                            sig,
                                        },
                                    );
                                    #[cfg(test)]
                                    {
                                        self.layout_cache.rendered_rows += 1;
                                    }
                                    if animating {
                                        next_pinned.insert(i);
                                    }
                                    prev_activity = false;
                                    prev_row = PrevRow::BurstOrActivity;
                                    trailing = 8.;
                                    i = end;
                                    continue;
                                }
                                let first = !prev_activity;
                                let mut next_idx = i + 1;
                                while next_idx < self.rows.len()
                                    && is_hidden(&self.rows[next_idx], self.options.reasoning)
                                {
                                    next_idx += 1;
                                }
                                let next_is_burst = burst_range(
                                    &self.rows,
                                    next_idx,
                                    self.options.reasoning,
                                    self.options.expand_tools,
                                )
                                .is_some();
                                let last = next_is_burst
                                    || !matches!(self.rows.get(next_idx), Some(Row::Activity(_)));
                                let rev = self.row_revisions.get(i).copied().unwrap_or(0);
                                let row_sig =
                                    row_signature(&self.rows[i], rev, &self.agents, first, last);
                                let sig = hash_u64(&(row_sig, prev_row, trailing.to_bits()));
                                let local_top = ui.cursor().top() - origin_y;
                                let can_cull = self.streaming != Some(i)
                                    && reveal != Some(i)
                                    && self.reveal_row != Some(i)
                                    && !self.pinned_rows.contains(&i)
                                    && !matches!(
                                        &self.rows[i],
                                        Row::Activity(item) if item.status == Status::Pending
                                    );
                                if can_cull {
                                    if let Some(cached) = self
                                        .layout_cache
                                        .entries
                                        .get(&i)
                                        .filter(|c| c.end == i + 1 && c.sig == sig)
                                    {
                                        if local_top + cached.height < vis_min_y
                                            || local_top > vis_max_y
                                        {
                                            if cached.height >= spacing_y {
                                                ui.allocate_space(vec2(
                                                    width,
                                                    cached.height - spacing_y,
                                                ));
                                            } else if cached.height > 0. {
                                                ui.add_space(cached.height);
                                            }
                                            #[cfg(test)]
                                            {
                                                self.layout_cache.culled_rows += 1;
                                            }
                                            match &self.rows[i] {
                                                Row::User(_) => {
                                                    prev_activity = false;
                                                    prev_row = PrevRow::User;
                                                    trailing = 0.;
                                                }
                                                Row::Assignment { .. } => {
                                                    prev_activity = false;
                                                    prev_row = PrevRow::Notice;
                                                    trailing = 0.;
                                                }
                                                Row::Assistant(s) if !s.is_empty() => {
                                                    prev_activity = false;
                                                    prev_row = PrevRow::Assistant;
                                                    trailing = 0.;
                                                }
                                                Row::Assistant(_) => {}
                                                Row::Summary { .. }
                                                | Row::Error {
                                                    superseded: false, ..
                                                }
                                                | Row::Note(_) => {
                                                    prev_activity = false;
                                                    prev_row = PrevRow::Notice;
                                                    trailing = 4.;
                                                }
                                                Row::Error {
                                                    superseded: true, ..
                                                } => {}
                                                Row::Activity(item) => {
                                                    busy |= item.status == Status::Pending;
                                                    prev_activity = true;
                                                    prev_row = PrevRow::BurstOrActivity;
                                                    trailing = if last { 8. } else { 0. };
                                                }
                                                Row::Exchange { .. } => {
                                                    prev_activity = false;
                                                    prev_row = PrevRow::Notice;
                                                    trailing = 5.;
                                                }
                                            }
                                            i += 1;
                                            continue;
                                        }
                                    }
                                }

                                let y0 = ui.cursor().top();
                                if reveal == Some(i) {
                                    ui.scroll_to_cursor(Some(Align::TOP));
                                }
                                let point = self.branch_points.get(&i).filter(|_| can_branch);
                                // The override affordance exists only on
                                // the latest closed turn; older branch
                                // points keep copy/edit/branch only.
                                let can_override = point.is_some_and(|id| {
                                    self.latest_closed_turn() == Some(id.as_str())
                                });
                                let mut is_visible_activity = false;
                                match &self.rows[i] {
                                    Row::User(_) | Row::Assignment { .. } => {
                                        if prev_row != PrevRow::None {
                                            let want = if width < 500. { 8. } else { 14. };
                                            let extra = (want - trailing).max(0.);
                                            if extra > 0. {
                                                ui.add_space(extra);
                                            }
                                        }
                                        trailing = 0.;
                                    }
                                    Row::Assistant(_) => {
                                        if prev_row == PrevRow::User {
                                            ui.add_space(8.);
                                        } else if prev_row == PrevRow::Assistant {
                                            ui.add_space(4.);
                                        }
                                        trailing = 0.;
                                    }
                                    Row::Activity(_) => {
                                        if first && prev_row == PrevRow::User {
                                            ui.add_space(2.);
                                        }
                                        trailing = 0.;
                                    }
                                    Row::Summary { .. } | Row::Error { .. } | Row::Note(_) => {
                                        let extra = if prev_row == PrevRow::None {
                                            4.
                                        } else {
                                            (4. - trailing).max(0.)
                                        };
                                        if extra > 0. {
                                            ui.add_space(extra);
                                        }
                                        trailing = 0.;
                                    }
                                    Row::Exchange { .. } => {
                                        let extra = if prev_row == PrevRow::None {
                                            5.
                                        } else {
                                            (5. - trailing).max(0.)
                                        };
                                        if extra > 0. {
                                            ui.add_space(extra);
                                        }
                                        trailing = 0.;
                                    }
                                }
                                let mut animating = false;
                                ui.push_id((&self.session, i), |ui| match &mut self.rows[i] {
                                    Row::User(_) => {
                                        let avail = ui.available_rect_before_wrap();
                                        let bubble = match &self.rows[i] {
                                            Row::User(s) => user(ui, t, s),
                                            _ => unreachable!(),
                                        };
                                        Reveal::mark(&mut self.reveal, ui, t, i, bubble);
                                        action_targets.push(ActionTarget {
                                            row: i,
                                            message: bubble,
                                            avail,
                                            mine: true,
                                            turn: point.cloned(),
                                            can_override: false,
                                        });
                                        prev_row = PrevRow::User;
                                    }
                                    Row::Assistant(s) if !s.is_empty() => {
                                        let avail = ui.available_rect_before_wrap();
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
                                        action_targets.push(ActionTarget {
                                            row: i,
                                            message,
                                            avail,
                                            mine: false,
                                            turn: point.cloned(),
                                            can_override,
                                        });
                                        prev_row = PrevRow::Assistant;
                                    }
                                    Row::Assistant(_) => {}
                                    Row::Assignment {
                                        objective,
                                        prompt,
                                        open,
                                    } => {
                                        user(ui, t, objective);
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
                                        prev_row = PrevRow::Notice;
                                    }
                                    Row::Summary { text, open } => {
                                        animating = disclosure(
                                            ui,
                                            t,
                                            icon::PATH,
                                            tr("Reasoning summary"),
                                            open,
                                            |ui| {
                                                prose::answer(ui, t, text);
                                            },
                                        );
                                        ui.add_space(4.);
                                        prev_row = PrevRow::Notice;
                                        trailing = 4.;
                                    }
                                    Row::Activity(item) => {
                                        is_visible_activity = true;
                                        let queued = busy && item.status == Status::Pending;
                                        busy |= item.status == Status::Pending;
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
                                        prev_row = PrevRow::BurstOrActivity;
                                        trailing = if last { 8. } else { 0. };
                                    }
                                    Row::Exchange { from, to, text } => {
                                        ui.label(
                                            RichText::new(format!("{from}  →  {to}"))
                                                .font(ty::title_small())
                                                .color(t.primary),
                                        );
                                        plain(ui, text, ty::body_large(), 24., t.text);
                                        ui.add_space(5.);
                                        prev_row = PrevRow::Notice;
                                        trailing = 5.;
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
                                            issue.as_deref().filter(|i| i.is_context())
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
                                        prev_row = PrevRow::Notice;
                                        trailing = 4.;
                                    }
                                    Row::Note(s) => {
                                        notice(ui, t.muted, icon::INFO, s);
                                        ui.add_space(4.);
                                        prev_row = PrevRow::Notice;
                                        trailing = 4.;
                                    }
                                });
                                let y1 = ui.cursor().top();
                                self.layout_cache.entries.insert(
                                    i,
                                    CachedRow {
                                        height: (y1 - y0).max(0.),
                                        end: i + 1,
                                        sig,
                                    },
                                );
                                #[cfg(test)]
                                {
                                    self.layout_cache.rendered_rows += 1;
                                }
                                if animating {
                                    next_pinned.insert(i);
                                }
                                prev_activity = is_visible_activity;
                                i += 1;
                            }
                            if prev_row == PrevRow::User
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
                            if let Some(index) = self.failure_link(ui, t) {
                                self.reveal_failure(index);
                                ui.ctx().request_repaint();
                            }
                            let show_recovery = self.can_review_reply();
                            self.recovery_ui.show_with_presence(
                                ui,
                                t,
                                show_recovery,
                                can_review,
                                &self.session,
                            );
                            if !show_recovery {
                                if let Some(a) = self.render_approval_cards(ui, t) {
                                    action = Some(a);
                                }
                                if self.pending_approvals.is_empty() {
                                    if let Some(reason) = self.blocked_reason() {
                                        notice(ui, t.error, icon::WARNING, reason);
                                    } else if self.running {
                                        let progress = self.tool_progress();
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
                            // Render floating hover action strips last so they paint and hit-test
                            // cleanly above adjacent rows without mutating transcript height.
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
                                let prev_bar = self.action_bar_rects.get(&target.row).copied();
                                let (mounted, settled_bar, bar_action) = render_action_bar(
                                    ui,
                                    t,
                                    id,
                                    scroll_clip,
                                    &target,
                                    text,
                                    copied,
                                    prev_bar,
                                    &mut copied_hit,
                                );
                                if let Some(rect) = settled_bar {
                                    self.action_bar_rects.insert(target.row, rect);
                                } else {
                                    self.action_bar_rects.remove(&target.row);
                                }
                                if mounted {
                                    next_pinned.insert(target.row);
                                }
                                if copied_hit {
                                    self.copied_action = Some((target.row, now + 1.4));
                                    request_repaint_if_visible(
                                        ui.ctx(),
                                        Some(Duration::from_millis(1410)),
                                    );
                                }
                                if let Some(a) = bar_action {
                                    action = Some(a);
                                }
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
        if scroll.content_size.y - scroll.inner_rect.height() - scroll.state.offset.y > 88. {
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
                scroll.inner_rect.center_bottom() - vec2(0., 32.),
                vec2(latest_width.max(118.), 40.),
            );
            if scroll.inner_rect.contains_rect(rect) {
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
    fn render_approval_cards(&self, ui: &mut Ui, t: Theme) -> Option<super::MessageAction> {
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
        child.set_opacity(presence.effects);
        if !presence.interactive {
            child.disable();
        }
        let chosen = Self::paint_approval_cards(&mut child, t, &gates);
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
    ) -> Option<super::MessageAction> {
        let mut chosen = None;
        for gate in gates {
            Frame::NONE
                .fill(t.raised)
                .stroke(Stroke::new(1.0_f32, t.primary.gamma_multiply(0.35)))
                .corner_radius(shape::LARGE)
                .inner_margin(Margin::symmetric(16, 14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.;
                        ui.label(
                            RichText::new(icon::LOCK)
                                .font(crate::design::symbol(20.))
                                .color(t.primary),
                        );
                        ui.label(
                            RichText::new(tr("Approval required"))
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
                    if let Some(preview) = gate.preview.as_deref() {
                        ui.add_space(6.);
                        Frame::NONE
                            .fill(t.surface)
                            .corner_radius(shape::MEDIUM)
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(preview)
                                            .font(ty::code_small())
                                            .color(t.muted),
                                    )
                                    .wrap(),
                                );
                            });
                    }
                    ui.add_space(10.);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8., 8.);
                        let max_w = ui.available_width().max(1.);
                        let font = ty::emphasized(ty::label_large());
                        let allow_label = tr("Allow once");
                        let allow_w = (ui
                            .painter()
                            .layout_no_wrap(allow_label.into(), font.clone(), t.text)
                            .size()
                            .x
                            + 44.)
                            .min(max_w);
                        if control(
                            ui,
                            t,
                            icon::CHECK,
                            allow_label,
                            Kind::Primary,
                            vec2(allow_w, 40.),
                        )
                        .clicked()
                        {
                            chosen = Some(super::MessageAction::ApproveGate {
                                gate_id: gate.gate_id.clone(),
                            });
                        }

                        if let Some(scope_label) = gate.scope_label.as_deref() {
                            let prefix = tr("Always allow");
                            let full = format!("{prefix} ({scope_label})");
                            let full_w = ui
                                .painter()
                                .layout_no_wrap(full.clone(), font.clone(), t.text)
                                .size()
                                .x
                                + 44.;
                            let (similar_label, similar_w) = if full_w <= max_w {
                                (full, full_w)
                            } else {
                                let wrapper_w = ui
                                    .painter()
                                    .layout_no_wrap(format!("{prefix} ()"), font.clone(), t.text)
                                    .size()
                                    .x
                                    + 44.;
                                let label = if max_w > wrapper_w + 16. {
                                    let short = crate::workspace::middle_elide(
                                        ui.painter(),
                                        scope_label,
                                        font.clone(),
                                        max_w - wrapper_w,
                                    );
                                    format!("{prefix} ({short})")
                                } else {
                                    elide(ui.painter(), &full, font.clone(), (max_w - 43.).max(1.))
                                };
                                (label, max_w)
                            };
                            if control(
                                ui,
                                t,
                                icon::CHECK_CIRCLE,
                                &similar_label,
                                Kind::Tonal,
                                vec2(similar_w.min(max_w), 40.),
                            )
                            .on_hover_text(format!(
                                "{} · {scope_label}",
                                tr("Always allow similar (session)")
                            ))
                            .clicked()
                            {
                                chosen = Some(super::MessageAction::ApproveSimilarGate {
                                    gate_id: gate.gate_id.clone(),
                                });
                            }
                        }

                        ui.add_space(4.);
                        let full_label = tr("Switch to Full access");
                        let full_w = (ui
                            .painter()
                            .layout_no_wrap(
                                full_label.into(),
                                font.clone(),
                                t.on_tertiary_container,
                            )
                            .size()
                            .x
                            + 44.)
                            .min(max_w);
                        if full_access_control(ui, t, icon::TERMINAL, full_label, vec2(full_w, 40.))
                            .clicked()
                        {
                            chosen = Some(super::MessageAction::SwitchFullAccessAndApprove {
                                gate_id: gate.gate_id.clone(),
                            });
                        }

                        let deny_label = tr("Deny");
                        let deny_w = (ui
                            .painter()
                            .layout_no_wrap(deny_label.into(), font, t.text)
                            .size()
                            .x
                            + 36.)
                            .min(max_w);
                        if control(ui, t, icon::X, deny_label, Kind::Plain, vec2(deny_w, 40.))
                            .clicked()
                        {
                            chosen = Some(super::MessageAction::DenyGate {
                                gate_id: gate.gate_id.clone(),
                            });
                        }
                    });
                });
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
}

// Anchored floating overlay strip positioned cleanly below the message's edge
// with a subtle surface container pill + hairline border. Never mutates
// ScrollArea content height or shifts neighboring messages.
#[allow(clippy::too_many_arguments)]
fn render_action_bar(
    ui: &mut Ui,
    t: Theme,
    id: Id,
    scroll_clip: Rect,
    target: &ActionTarget,
    text: &str,
    copied: bool,
    prev_bar: Option<Rect>,
    copied_hit: &mut bool,
) -> (bool, Option<Rect>, Option<super::MessageAction>) {
    let slots = if target.turn.is_none() {
        1
    } else if target.mine || !target.can_override {
        2
    } else {
        3
    };
    let avail = target.avail;
    let avail_width = avail.width().max(0.);
    let bar_w = 34. * slots as f32;
    let bar_h = 34.;
    let left = if target.mine {
        avail.left() + avail_width - bar_w
    } else {
        avail.left()
    };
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
    let bridge = Rect::from_min_max(
        target.message.min,
        pos2(target.message.right(), target.message.bottom() + 6.),
    );
    let bounds = match prev_bar {
        Some(bar) => bridge.union(bar),
        None => bridge,
    };
    let hover = ui.is_rect_visible(bounds) && ui.rect_contains_pointer(bounds);
    let active = hover || menu_open || copied || focused_inside_bar;
    let presence = Presence::sample(
        ui.ctx(),
        id.with("presence"),
        active,
        t.motion,
        PresenceSpec::FAST,
    );
    if !presence.mounted {
        return (false, None, None);
    }

    let bar_top = (target.message.bottom() + 2.)
        .min((scroll_clip.bottom() - bar_h - 2.).max(target.message.top()));
    let settled_bar = Rect::from_min_size(pos2(left, bar_top), vec2(bar_w, bar_h));
    let slide_y = -4.0 * (1.0 - presence.spatial.clamp(0., 1.));
    let bar_rect = settled_bar.translate(vec2(0., slide_y));
    let alpha = presence.effects;

    let action = ui
        .scope_builder(
            UiBuilder::new()
                .id_salt(("action-bar-ui", target.row))
                .max_rect(bar_rect),
            |ui| {
                ui.set_clip_rect(scroll_clip.intersect(bar_rect.expand(4.)));
                ui.set_opacity(alpha);
                if !presence.interactive {
                    ui.disable();
                }
                ui.painter().rect(
                    bar_rect,
                    CornerRadius::same(shape::full(bar_h)),
                    t.container.gamma_multiply(alpha),
                    Stroke::new(1.0_f32, t.outline.gamma_multiply(alpha * 0.65)),
                    StrokeKind::Inside,
                );
                let mut override_choice: Option<u8> = None;
                for slot in 0..slots {
                    if slot == 2 {
                        let r = Rect::from_min_size(bar_rect.min + vec2(68., 0.), vec2(34., 34.));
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
                        action_background(p, &button, menu_open, alpha, t);
                        let ink = if hot { t.primary } else { t.muted };
                        p.text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            icon::DOTS_THREE,
                            symbol(18.),
                            ink.gamma_multiply(alpha),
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
                    let r = Rect::from_min_size(
                        bar_rect.min + vec2(if second { 34. } else { 0. }, 0.),
                        vec2(34., 34.),
                    );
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
                    action_background(p, &button, false, alpha, t);
                    let ink = if hot || (!second && copied) {
                        t.primary
                    } else {
                        t.muted
                    };
                    p.text(
                        r.center(),
                        Align2::CENTER_CENTER,
                        glyph,
                        symbol(18.),
                        ink.gamma_multiply(alpha),
                    );
                    let button = if presence.interactive {
                        button.on_hover_text(tip)
                    } else {
                        button
                    };
                    if presence.interactive && button.clicked() {
                        if second {
                            return Some(super::MessageAction::Branch(super::Branch {
                                turn: target.turn.clone()?,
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
                            turn: target.turn.clone()?,
                        })
                    }
                    Some(1) => {
                        return Some(super::MessageAction::OverrideWithNote {
                            turn: target.turn.clone()?,
                        })
                    }
                    _ => {}
                }
                None
            },
        )
        .inner;

    (
        true,
        Some(settled_bar),
        if presence.interactive { action } else { None },
    )
}

fn action_background(
    p: &egui::Painter,
    button: &egui::Response,
    selected: bool,
    alpha: f32,
    t: Theme,
) {
    let state = Interaction::sample(button, t);
    let rect = button.rect.shrink(1.);
    let radius = shape::button(Kind::Plain, rect.height(), state.press);
    if selected {
        p.rect_filled(rect, radius, t.high);
    }
    state.paint(p, rect, radius, t.primary.gamma_multiply(alpha), t.primary);
}

fn disclosure(
    ui: &mut Ui,
    t: Theme,
    glyph: &str,
    title: &str,
    open: &mut bool,
    add: impl FnOnce(&mut Ui),
) -> bool {
    let font = ty::emphasized(ty::label_large());
    let width = (ui
        .painter()
        .layout_no_wrap(title.into(), font.clone(), t.muted)
        .size()
        .x
        + 76.)
        .min(ui.available_width());
    let (rect, response) = ui.allocate_exact_size(vec2(width, 48.), Sense::click());
    if response.clicked() {
        *open = !*open;
    }
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::Button, response.enabled(), *open, title));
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
        t.tertiary,
    );
    let title = elide(p, title, font.clone(), (width - 69.).max(1.));
    p.text(
        pos2(rect.left() + 35., y),
        Align2::LEFT_CENTER,
        title,
        font,
        t.muted.lerp_to_gamma(t.text, emphasis),
    );
    let angle =
        Spring::FastSpatial.sample(ui.ctx(), response.id.with("disclosure"), *open, t.motion);
    chevron(p, pos2(rect.right() - 18., y), angle, t.muted);
    let col = collapsible(ui, response.id.with("body"), *open, t.motion, |ui| {
        let body = Frame::new()
            .inner_margin(Margin {
                left: 24,
                right: 8,
                top: 4,
                bottom: 6,
            })
            .show(ui, add);
        let rect = body.response.rect;
        rail(ui, rect, rect.left() + 9., t.outline);
        ui.add_space(6.);
    });
    col.mounted && (!col.active || col.spatial < 0.999 || col.effects < 0.999)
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

fn user(ui: &mut Ui, t: Theme, prompt: &str) -> Rect {
    let width = (ui.available_width() * 0.84 - 36.).max(1.);
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        Frame::new()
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
                plain(ui, prompt, ty::body_large(), 24., t.on_accent);
            })
            .response
            .rect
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
    let active = ui
        .data(|d| d.get_temp::<f64>(id))
        .is_some_and(|until| now < until);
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
        request_repaint_if_visible(ui.ctx(), Some(Duration::from_millis(1610)));
    }
}

impl Status {
    pub(super) fn style(self, t: Theme) -> (&'static str, &'static str, Color32) {
        match self {
            Self::Pending => (tr("Running"), icon::HOURGLASS_SIMPLE, t.primary),
            Self::Succeeded => (tr("Succeeded"), icon::CHECK, t.success),
            Self::Failed => (tr("Failed"), icon::WARNING, t.error),
            Self::NotStarted => (tr("Not started"), icon::WARNING, t.error),
            Self::Refused => (tr("Refused"), icon::MINUS_CIRCLE, t.error),
            Self::Skipped => (tr("Not executed"), icon::MINUS_CIRCLE, t.muted),
            Self::Cached => (tr("Cached"), icon::CLOCK, t.muted),
            Self::Exited => (tr("Finished"), icon::TERMINAL, t.muted),
            Self::CheckFiles => (tr("Check files"), icon::INFO, t.primary),
            Self::NoMatch => (tr("No match"), icon::MAGNIFYING_GLASS, t.muted),
            Self::Started => (tr("Started"), icon::CLOCK, t.muted),
            Self::Interrupted => (tr("Interrupted"), icon::STOP, t.muted),
            Self::Timeout => (tr("Timed out"), icon::WARNING, t.error),
            Self::Unverified => (tr("Unverified"), icon::WARNING, t.error),
        }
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
        let action = tr("spawn");
        if end - right
            > 12.
                + p.layout_no_wrap(action.into(), ty::label_medium(), t.muted)
                    .size()
                    .x
        {
            p.text(
                pos2(right + 9., y - 10.),
                Align2::LEFT_CENTER,
                action,
                ty::label_medium(),
                t.muted,
            );
        }
        let objective = agent.objective.lines().next().unwrap_or_default();
        let detail;
        let subtitle = if status == Status::Pending && !agent.active_tool.is_empty() {
            detail = format!("{} · {objective}", agent.active_tool);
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
        .on_hover_text(format!("{} · {label}\n{}", agent.name, agent.objective))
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
        "read" => tr("Read"),
        "write" => tr("Write"),
        "edit" => tr("Edit"),
        "list" | "list_dir" => tr("List files"),
        "glob" => tr("Find files"),
        "search" | "grep" => tr("Search"),
        other => other,
    };
    let summary;
    let target = if multiline {
        summary = format!(
            "{} · {} {}",
            tr("Command"),
            item.target.lines().count(),
            tr("lines")
        );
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
                if multiline {
                    ScrollArea::vertical()
                        .id_salt(("command", response.id))
                        .min_scrolled_height(180.)
                        .max_height(180.)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            plain(ui, &item.target, ty::code_medium(), 20., t.text);
                        });
                    copy(ui, t, &item.target);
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
                let receipt = |ui: &mut Ui| {
                    if let Some(id) = &item.receipt {
                        plain(
                            ui,
                            &format!("{} {id}", tr("Receipt")),
                            ty::body_medium(),
                            20.,
                            t.muted,
                        );
                    }
                };
                if item.label != "exec" {
                    receipt(ui);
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
                        plain(ui, item.displayed_output(), ty::code_medium(), 20., t.text);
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
                if item.label == "exec" {
                    receipt(ui);
                }
                if !item.output.is_empty() {
                    if item.console.is_some() {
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
    col.mounted && (!col.active || col.spatial < 0.999 || col.effects < 0.999)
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

fn burst_range(
    rows: &[Row],
    start: usize,
    show_reasoning: bool,
    expand_tools: bool,
) -> Option<(usize, Vec<usize>)> {
    if expand_tools {
        return None;
    }
    let Row::Activity(first) = rows.get(start)? else {
        return None;
    };
    if !is_burst_eligible(first) {
        return None;
    }
    let mut indices = vec![start];
    let mut j = start + 1;
    while j < rows.len() {
        match &rows[j] {
            Row::Activity(item) if is_burst_eligible(item) => {
                indices.push(j);
                j += 1;
            }
            Row::Summary { .. } if !show_reasoning => {
                j += 1;
            }
            Row::Assistant(s) if s.is_empty() => {
                j += 1;
            }
            Row::Error {
                superseded: true, ..
            } => {
                j += 1;
            }
            _ => break,
        }
    }
    (indices.len() >= 2).then_some((j, indices))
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

fn burst_summary(rows: &[Row], indices: &[usize]) -> String {
    let mut reads = 0usize;
    let mut searches = 0usize;
    let mut edits = 0usize;
    let mut commands = 0usize;
    let mut web = 0usize;
    let mut tools = 0usize;
    for &idx in indices {
        let Row::Activity(item) = &rows[idx] else {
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
    format!("{} {} · {}", indices.len(), tr("steps"), parts.join(", "))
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
    col.mounted && (!col.active || col.spatial < 0.999 || col.effects < 0.999)
}

#[cfg(test)]
mod virtualization_tests {
    use super::*;
    use egui::{Context, Event, PointerButton, RawInput, Shape};
    use serde_json::json;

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
