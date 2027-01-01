use super::*;
use crate::design::icons as ic;
use design::{
    control, icon_button,
    motion::{retain, Presence, PresenceSpec, Spring},
    shape, type_scale, Interaction, Kind,
};
use std::sync::Arc;

mod plan_card;

/// Paths and project names are often distinguished by their suffix.
pub(super) fn middle_elide(painter: &Painter, value: &str, face: FontId, width: f32) -> String {
    shorten_middle(value, |s| {
        painter
            .layout_no_wrap(s.to_owned(), face.clone(), Color32::WHITE)
            .size()
            .x
            <= width
    })
}

fn shorten_middle(value: &str, fits: impl Fn(&str) -> bool) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    let clean = value.replace(char::is_control, " ");
    if clean.len() <= 512 && fits(&clean) {
        return clean;
    }
    let pieces = clean.graphemes(true).collect::<Vec<_>>();
    let candidate = |len: usize| {
        let head = len * 2 / 5;
        let tail = pieces.len() - (len - head);
        format!(
            "{}…{}",
            pieces[..head].concat().trim_end(),
            pieces[tail..].concat().trim_start()
        )
    };
    let mut low = 0;
    let mut high = pieces.len().saturating_sub(1).min(256);
    while low < high {
        let n = (low + high).div_ceil(2);
        if fits(&candidate(n)) {
            low = n;
        } else {
            high = n - 1;
        }
    }
    candidate(low)
}

/// Keep the folder name recognizable at large text sizes. A decorative
/// illustration gives way before we abbreviate the actual working folder.
fn project_heading(
    p: &Painter,
    name: &str,
    beside: f32,
    entire: f32,
    color: Color32,
) -> (std::sync::Arc<Galley>, bool) {
    let name = name.replace(char::is_control, " ");
    let wrap = |text: &str, width, face, lines| {
        let mut job =
            egui::text::LayoutJob::simple(text.into(), type_scale::emphasized(face), color, width);
        job.wrap.max_rows = lines;
        p.layout_job(job)
    };
    let first = wrap(&name, beside, type_scale::headline_small(), 2);
    if !first.elided {
        return (first, true);
    }
    let wide = wrap(&name, entire, type_scale::headline_small(), 2);
    if !wide.elided {
        return (wide, false);
    }
    let fit = |s: &str| wrap(s, entire, type_scale::title_large(), 3);
    let short = shorten_middle(&name, |s| !fit(s).elided);
    (fit(&short), false)
}

#[test]
fn narrow_heading_gives_long_projects_the_full_width_before_shortening() {
    let ctx = Context::default();
    fonts(&ctx);
    let _ = ctx.run(RawInput::default(), |ctx| {
        let p = ctx.debug_painter();
        let folder = |s| project_heading(&p, s, 144., 273., Color32::WHITE);
        assert!(folder("Almanach").1);
        let name = "Planification de la maintenance et de la disponibilité des équipes";
        let (long, mascot) = folder(name);
        assert!(!mascot && !long.elided && long.size().x <= 273.);
        assert!(long.job.text.ends_with("des équipes"));
        let (very_long, mascot) = folder(&format!("{} Équipe Sud", name.repeat(3)));
        assert!(!mascot && !very_long.elided && very_long.size().y <= 90.);
        assert!(
            very_long.job.text.starts_with("Planification")
                && very_long.job.text.ends_with("Équipe Sud")
        );
    });
}

#[test]
fn narrow_paths_keep_the_distinguishing_suffix_and_combining_marks() {
    let ctx = Context::default();
    fonts(&ctx);
    let _ = ctx.run(RawInput::default(), |ctx| {
        let p = ctx.debug_painter();
        let s = middle_elide(
            &p,
            "C:/Projects/Long folder/Calendar e\u{301} 2026",
            type_scale::body_medium(),
            124.,
        );
        assert!(
            s.starts_with("C:/") && s.ends_with("e\u{301} 2026") && s.contains('…'),
            "{s}"
        );
        assert!(
            p.layout_no_wrap(s, type_scale::body_medium(), Color32::WHITE)
                .size()
                .x
                <= 124.
        );
        assert_eq!(
            middle_elide(&p, "Almanach", type_scale::body_medium(), 124.),
            "Almanach"
        );
    });
}

pub(super) fn area(ui: &mut Ui, name: &str, r: Rect, add: impl FnOnce(&mut Ui)) {
    ui.scope_builder(
        UiBuilder::new()
            .id_salt(name)
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
        |child| {
            child.set_clip_rect(r.intersect(child.clip_rect()));
            add(child);
        },
    );
}

pub(super) fn paint_history_selection(
    response: &Response,
    rect: Rect,
    painter: &Painter,
    t: Theme,
    selected: bool,
) {
    let state = Interaction::sample(response, t);
    let fill = Spring::FastEffects.sample(
        &response.ctx,
        response.id.with("selection"),
        selected,
        t.motion,
    );
    let shape = Spring::FastSpatial.sample(
        &response.ctx,
        response.id.with("marker"),
        selected,
        t.motion,
    );
    let radius = CornerRadius::same((20. - 4. * shape - 5. * state.press).round() as u8);
    if fill > 0. {
        painter.rect_filled(rect, radius, t.accent.gamma_multiply(fill));
    }
    let ink = if selected { t.on_accent } else { t.primary };
    state.paint(painter, rect, radius, ink, ink);
    if shape > 0.01 {
        let marker = Rect::from_center_size(
            rect.left_center() + vec2(9., 0.),
            vec2(4., lerp(6.0..=rect.height() * 0.52, shape.clamp(0., 1.))),
        );
        painter.rect_filled(marker, 2, t.on_accent.gamma_multiply(fill));
    }
}

// Keep the full instruction, cancel action and editor expansion on one row.
// Measure the translated text before allocating space to the transcript.
struct NoteHeader {
    label: Arc<Galley>,
    cancel_width: f32,
    cancel_label: &'static str,
}

impl NoteHeader {
    fn new(p: &Painter, t: Theme, width: f32) -> Self {
        let cancel_label = if width >= 600. {
            tr("Cancel override")
        } else {
            tr("Cancel")
        };
        let cancel_width = p
            .layout_no_wrap(
                cancel_label.into(),
                type_scale::emphasized(type_scale::label_large()),
                t.text,
            )
            .size()
            .x
            .ceil()
            + 34.;
        let label = p.layout(
            if width >= 600. {
                tr("Your next message is an operator note.")
            } else {
                tr("Operator note")
            }
            .into(),
            type_scale::emphasized(type_scale::label_large()),
            t.primary,
            (width - 21. - 12. - cancel_width - 56.).max(1.),
        );
        Self {
            label,
            cancel_width,
            cancel_label,
        }
    }

    fn height(&self) -> f32 {
        self.label.size().y.max(48.) + 12.
    }

    fn show(self, ui: &mut Ui, t: Theme, r: Rect) -> bool {
        let y = r.top() + 5. + self.label.size().y.max(48.) * 0.5;
        let at = pos2(r.left() + 21., y - self.label.size().y * 0.5);
        let label = ui.interact(
            Rect::from_min_size(at, self.label.size()),
            ui.id().with("override-notice"),
            Sense::hover(),
        );
        label.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, self.label.text()));
        ui.painter().galley(at, self.label, t.primary);
        let size = vec2(self.cancel_width, 48.);
        let cancel = Rect::from_min_size(pos2(r.right() - 56. - size.x, y - size.y * 0.5), size);
        let mut clicked = false;
        area(ui, "override_armed_cancel", cancel, |ui| {
            clicked = control(ui, t, "", self.cancel_label, Kind::Tonal, size)
                .on_hover_text(tr("Cancel override"))
                .clicked();
        });
        clicked
    }
}

/// Move the same editor between the welcome illustration and the reading
/// column. Resizing, large pastes and notices must still take effect at once.
const IMAGE_NOTICE_H: f32 = 22.;

fn image_notice(ui: &mut Ui, t: Theme, text: &str, refused: bool) {
    let ink = if refused { t.error } else { t.muted };
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    let p = ui.painter();
    p.text(
        rect.left_center() + vec2(8., 0.),
        Align2::CENTER_CENTER,
        if refused { ic::WARNING } else { ic::INFO },
        design::symbol(16.),
        ink,
    );
    let font = design::type_scale::body_small();
    let shown = design::elide(p, text, font.clone(), (rect.width() - 22.).max(0.));
    p.text(
        rect.left_center() + vec2(22., 0.),
        Align2::LEFT_CENTER,
        shown,
        font,
        ink,
    );
    response.on_hover_text(text);
}

fn dock_position(ctx: &Context, welcome: bool, enabled: bool, start: Vec2, end: Vec2) -> Vec2 {
    let k = Spring::Spatial.sample(ctx, Id::new("composer-dock"), !welcome, enabled);
    lerp(start..=end, k.clamp(0., 1.))
}

/// Let the welcome illustration leave before drawing a message in its place.
/// On the way back never retain or re-paint a previous conversation.
fn reading_opacity(ctx: &Context, id: Id, empty: bool, motion: bool) -> (f32, f32) {
    let k = Spring::Effects.sample(ctx, id, !empty, motion);
    if empty {
        return (1. - k, 0.);
    }
    // At 60 Hz the effects spring crosses this point after about three frames.
    const THROUGH: f32 = 0.6;
    (
        (1. - k / THROUGH).max(0.),
        ((k - THROUGH) / (1. - THROUGH)).max(0.),
    )
}

impl Desktop {
    pub fn workspace(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let full_rect = ui.max_rect();
        let mut rect = full_rect;
        let wide_sheet = rect.width() >= 840.;
        let inspecting = self.threads.inspecting();
        self.threads.side_sheet = inspecting && wide_sheet;

        let compact_open = inspecting && !wide_sheet;
        let compact_p = Presence::sample(
            ui.ctx(),
            Id::new("agent-compact-view"),
            compact_open,
            t.motion,
            PresenceSpec::STANDARD,
        );
        // On compact screens the two transcripts share a reading surface.
        // Fade through the midpoint instead of painting one over the other.
        if !wide_sheet && compact_p.effects > 0.5 {
            let page = Presence {
                effects: 2. * compact_p.effects - 1.,
                ..compact_p
            };
            let slide_x = full_rect.width() * 0.14 * (1. - page.spatial.clamp(0., 1.));
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt("agent_compact_view")
                    .max_rect(full_rect.translate(vec2(slide_x, 0.))),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(full_rect));
                    page.apply(ui);
                    self.thread_view(ui, false, page.interactive);
                },
            );
            return;
        }

        let sheet_open = inspecting && wide_sheet;
        let sheet_p = Presence::sample(
            ui.ctx(),
            Id::new("agent-side-sheet"),
            sheet_open,
            t.motion,
            PresenceSpec::STANDARD,
        );
        if !sheet_p.mounted && !compact_p.mounted && !inspecting {
            self.threads.clear_exiting();
        }

        let mut side_sheet = None;
        if wide_sheet && sheet_p.mounted {
            let full_sheet_w = (rect.width() * 0.42).clamp(320., 460.);
            let k = sheet_p.spatial.clamp(0., 1.);
            let slide_x = full_sheet_w * (1. - k);
            let sheet = Rect::from_min_max(
                pos2(rect.right() - full_sheet_w + slide_x, rect.top()),
                pos2(rect.right() + slide_x, rect.bottom()),
            );
            side_sheet = Some((sheet, sheet_p));
            // Only the sheet travels. Reserve its final width until unmounted
            // so the parent transcript never rewraps on intermediate frames.
            rect.max.x -= full_sheet_w + 12.;
        }

        ui.scope(|ui| {
            if compact_open {
                ui.disable();
            }
            if !wide_sheet && compact_p.mounted {
                ui.set_opacity(ui.opacity() * (1. - 2. * compact_p.effects));
            }

            let active_ordinals: Vec<usize> = if !self.editor.expanded && self.conversation.busy() {
                (0..self.conversation.agents().len())
                    .filter(|&n| self.conversation.active(n))
                    .collect()
            } else {
                Vec::new()
            };
            if let Some(ret) = retain(
                ui.ctx(),
                Id::new(("active-agents-bar", &self.session)),
                (!active_ordinals.is_empty()).then_some(&active_ordinals),
                t.motion,
                PresenceSpec::FAST,
            ) {
                let k = ret.presence.spatial.clamp(0., 1.);
                let h = (54. * k).round();
                if h > 0. {
                    let header = Rect::from_min_size(rect.min, vec2(rect.width(), h));
                    let full_header = Rect::from_min_size(rect.min, vec2(rect.width(), 54.));
                    area(ui, "active_agents", header, |ui| {
                        ret.presence.apply(ui);
                        area(ui, "active_agents_inner", full_header, |ui| {
                            self.active_agents_list(ui, &ret.value, ret.presence.interactive);
                        });
                    });
                    rect.min.y = header.bottom();
                }
            }

            let w = rect.width();
            let narrow = w < 605.;
            let expand_p = Presence::sample(
                ui.ctx(),
                Id::new("composer-expand"),
                self.editor.expanded,
                t.motion,
                PresenceSpec::STANDARD,
            );
            let expand_k = expand_p.spatial.clamp(0., 1.);
            let expand_settled =
                self.editor.expanded && expand_k >= 0.999 && expand_p.effects >= 0.999;
            let inline_cw = (w - 10.).min(792.);
            let expanded_cw = w - 10.;
            let cw = lerp(inline_cw..=expanded_cw, expand_k);
            let queue_natural = self.follow_up_height(ui.ctx());
            // A recovered follow-up can be the only content on a fresh replay.
            // Dock under it instead of drawing the welcome artwork behind it.
            let empty = self.conversation.is_empty() && queue_natural == 0.;
            let welcome = !expand_settled && empty;
            let top = rect.top();
            let cx = rect.center().x;

            let reload = self.override_indeterminate_block
                || (self.online && self.conversation.needs_reload());
            let current_error = if !self.error.is_empty() {
                Some(tr(&self.error).to_owned())
            } else if reload && self.opening.is_none() {
                Some(tr("Reload this conversation before continuing.").to_owned())
            } else {
                None
            };
            let retained_error = retain(
                ui.ctx(),
                Id::new("workspace-error-banner"),
                current_error.as_ref(),
                t.motion,
                PresenceSpec::FAST,
            );
            let needs_review = self.online
                && self.review.is_some()
                && self.conversation.blocked()
                && self.error.is_empty();
            let review_p = Presence::sample(
                ui.ctx(),
                Id::new("workspace-review-banner"),
                needs_review,
                t.motion,
                PresenceSpec::FAST,
            );
            let err_h = retained_error.as_ref().map_or(0., |r| {
                if r.presence.active {
                    60.
                } else {
                    (60. * r.presence.spatial.clamp(0., 1.)).round()
                }
            });
            let rev_h = if !review_p.mounted {
                0.
            } else if review_p.active {
                56.
            } else {
                (56. * review_p.spatial.clamp(0., 1.)).round()
            };
            let error_h = err_h.max(rev_h);
            let notice_top = rect.bottom() - error_h;
            const FOOTER_H: f32 = 32.;
            let strip_h = self.attachment_strip_height();
            let tight = queue_natural > 0. && strip_h > 0. && notice_top - top < 440.;
            let gap = if tight { 4. } else { 8. };
            let dock_gap = if tight { 4. } else { 6. };
            let bottom = notice_top - gap - FOOTER_H;

            let note_p = Presence::sample(
                ui.ctx(),
                Id::new(("note-header-presence", &self.session)),
                self.pending_override.is_some(),
                t.motion,
                PresenceSpec::FAST,
            );
            let note = note_p.mounted.then(|| NoteHeader::new(ui.painter(), t, cw));
            let note_natural_h = note.as_ref().map_or(0., NoteHeader::height);
            let note_k = if note_p.active {
                1.
            } else {
                note_p.spatial.clamp(0., 1.)
            };
            // Expansion changes the editor geometry, never the meaning of Send.
            let note_reserve = (note_natural_h * note_k).round();

            // Keep a readable slice of history, one line of input and the
            // action row even when agents, a notice and attachments coexist.
            // The queue and the editor scroll independently above these minima.
            const HISTORY_MIN: f32 = 40.;
            const QUEUE_MIN: f32 = 44.; // 32-point row with vertical padding
            let editor_min = 100. + strip_h; // 15 top + 27 text + 58 bottom
            let dock_room = bottom - top - dock_gap - note_reserve - HISTORY_MIN - gap;
            // In a compact dock the queue can shed its heading before the
            // attachment strip squeezes a two-line draft down to one line.
            let editor_target = if tight { 112. + strip_h } else { editor_min };
            let queue_h = queue_natural.min((dock_room - editor_target - gap).max(QUEUE_MIN));
            let queue_reserve = if queue_h > 0. { queue_h + gap } else { 0. };
            let reserve = note_reserve + queue_reserve;

            // Measure draft height synchronously before laying out dock_position
            // and the transcript rect so draft switches, pastes, wraps, and
            // resizes never suffer a 1-frame jump.
            self.editor
                .sync_height(ui, &self.draft, (inline_cw - 76.).max(1.));

            let docked_h = self
                .editor
                .inline_height_with_strip(
                    bottom - top - reserve,
                    false,
                    narrow,
                    self.draft.is_empty(),
                    strip_h,
                )
                .min((dock_room - queue_reserve).max(editor_min));
            let welcome_h = self.editor.inline_height_with_strip(
                bottom - top,
                true,
                narrow,
                self.draft.is_empty(),
                strip_h,
            );
            let expanded_h = (bottom - top - queue_reserve - 12.).max(112. + strip_h);
            // An offline notice and an undo action can coexist, even at the
            // minimum window size. The editor always owns its full action row.
            let banner_h =
                (bottom - top - welcome_h - 8.).clamp(0., if narrow { 116. } else { 164. });
            let start =
                top + banner_h + ((bottom - top - banner_h - welcome_h - 35.) * 0.42).max(0.);
            // Move top and height together so the action row never jumps up on
            // the first frame after sending. Keep the editor at its full width.
            let dock_animate = t.motion && !self.editor.expanded;
            let dock = dock_position(
                ui.ctx(),
                empty,
                dock_animate,
                vec2(start, welcome_h),
                vec2(bottom - docked_h - dock_gap, docked_h),
            );
            let (intro, reading) = reading_opacity(
                ui.ctx(),
                ui.id().with(("reading", self.project.as_deref())),
                empty,
                t.motion,
            );
            let fade_under = 1. - expand_k;
            let base_edit_y = if empty { dock.x } else { dock.x - note_reserve };
            let expanded_y = top + 6. + queue_reserve;
            let edit_y = lerp(base_edit_y..=expanded_y, expand_k);
            // Dock against the actual queue edge. Only the transcript viewport
            // changes, never the width or row identities in its layout cache.
            let plan_slot = Rect::from_min_max(
                pos2(cx - cw / 2., top + HISTORY_MIN + gap),
                pos2(cx + cw / 2., edit_y - queue_reserve),
            );
            let plan_reserve = plan_card::show(
                ui,
                t,
                Id::new(("plan-card", &self.session)),
                self.conversation.plan().filter(|_| !self.editor.expanded),
                plan_slot,
            );
            if !expand_settled && intro > 0. && fade_under > 0.01 {
                let y = if welcome { dock.x } else { start };
                let banner =
                    Rect::from_min_size(pos2(cx - cw * 0.5, y - banner_h), vec2(cw, banner_h));
                self.welcome(ui, banner, narrow, welcome && expand_k < 0.5);
                // Fade the completed illustration as a unit. Reducing the opacity
                // of each primitive would expose the quills through the face.
                let cover = 1. - intro * fade_under;
                if cover > 0. {
                    ui.painter()
                        .rect_filled(banner.expand(2.), 0, t.surface.gamma_multiply(cover));
                }
            }
            let base_edit_h = if empty {
                dock.y
            } else {
                let edge = if plan_reserve > 0. {
                    plan_slot.bottom() - plan_reserve
                } else {
                    dock.x - reserve
                };
                let history = Rect::from_min_max(
                    pos2(rect.left(), top),
                    pos2(rect.right(), (edge - gap).max(top + 1.)),
                );
                if !expand_settled && fade_under > 0.01 {
                    area(ui, "transcript", history, |ui| {
                        let vis_opacity = reading * fade_under;
                        let opacity = ui.opacity() * vis_opacity;
                        if reading < 0.5 || expand_k > 0.5 {
                            ui.disable();
                        }
                        ui.set_opacity(opacity);
                        let available = self.online
                            && !self.locked()
                            && self.panel.is_none()
                            && self.preview_attachment.is_none()
                            && !self.override_indeterminate_block;
                        let mode = self.approval_mode();
                        if let Some(action) = self
                            .conversation
                            .show_with_approval_mode(ui, &t, available, mode)
                        {
                            match action {
                                crate::conversation::MessageAction::OpenAgent(n) => {
                                    self.open_agent(n, true)
                                }
                                crate::conversation::MessageAction::Branch(branch) => {
                                    self.branch(branch)
                                }
                                crate::conversation::MessageAction::ReportProblem => {
                                    self.request_report()
                                }
                                crate::conversation::MessageAction::OverrideRefusal { turn } => {
                                    self.override_refusal(turn)
                                }
                                crate::conversation::MessageAction::OverrideWithNote { turn } => {
                                    // Defer applying NoteHeader layout until the next frame so
                                    // history and composer rects never jump mid-frame.
                                    self.arm_override_note(turn);
                                    ui.ctx().request_repaint();
                                }
                                crate::conversation::MessageAction::ApproveGate { gate_id } => {
                                    self.respond_approval(&gate_id, "allow");
                                }
                                crate::conversation::MessageAction::ApproveSimilarGate {
                                    gate_id,
                                } => {
                                    self.respond_approval(&gate_id, "allow_similar");
                                }
                                crate::conversation::MessageAction::SwitchFullAccessAndApprove {
                                    gate_id,
                                } => {
                                    self.switch_full_access_and_approve(&gate_id);
                                }
                                crate::conversation::MessageAction::DenyGate { gate_id } => {
                                    self.respond_approval(&gate_id, "deny");
                                }
                                crate::conversation::MessageAction::AnswerGate {
                                    gate_id,
                                    answer,
                                } => {
                                    self.respond_answer(&gate_id, &answer);
                                }
                                crate::conversation::MessageAction::DismissAskGate {
                                    gate_id,
                                } => {
                                    self.dismiss_ask(&gate_id);
                                }
                                crate::conversation::MessageAction::PreviewAttachment(att) => {
                                    self.open_preview(ui.ctx(), att);
                                }
                            }
                        }
                    });
                }
                dock.y + note_reserve
            };
            let edit_h = lerp(base_edit_h..=expanded_h, expand_k);
            let edit = Rect::from_min_size(pos2(cx - cw / 2., edit_y), vec2(cw, edit_h));
            if queue_h > 0. {
                let mut queue_rect = Rect::from_min_size(
                    pos2(edit.left(), edit.top() - queue_reserve),
                    vec2(cw, queue_h),
                );
                self.follow_up_bar(ui, &mut queue_rect);
            }
            self.composer(ui, edit, note, note_p, note_reserve);
            let footer =
                Rect::from_min_size(pos2(edit.left(), edit.bottom() + gap), vec2(cw, FOOTER_H));
            if footer.bottom() <= notice_top + 1. {
                self.composer_footer(ui, footer, welcome, narrow);
            }
            if review_p.mounted && retained_error.is_none() {
                let k = review_p.spatial.clamp(0., 1.);
                let slide_y = if review_p.active { 4. * (1. - k) } else { 0. };
                let bounds = Rect::from_min_max(
                    pos2(edit.left(), notice_top + 3. + slide_y),
                    pos2(edit.right(), rect.bottom() + slide_y),
                );
                area(ui, "review_notice", bounds, |ui| {
                    if !review_p.active {
                        ui.set_clip_rect(ui.clip_rect().intersect(Rect::from_min_max(
                            pos2(edit.left(), notice_top),
                            pos2(edit.right(), rect.bottom()),
                        )));
                    }
                    review_p.apply(ui);
                    ui.horizontal_centered(|ui| {
                        ui.label(
                            RichText::new(tr("Turn interrupted"))
                                .font(type_scale::body_medium())
                                .color(t.muted),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_enabled_ui(!self.locked(), |ui| {
                                if control(ui, t, "", tr("Review"), Kind::Tonal, vec2(128., 48.))
                                    .clicked()
                                {
                                    self.panel = Some(Panel::Review);
                                }
                            });
                        });
                    });
                });
            }
            if let Some(retained) = retained_error {
                let error_text = retained.value;
                let p = retained.presence;
                let k = p.spatial.clamp(0., 1.);
                let slide_y = if p.active { 4. * (1. - k) } else { 0. };
                let bounds = Rect::from_min_max(
                    pos2(edit.left(), notice_top + 4. + slide_y),
                    pos2(edit.right(), rect.bottom() + slide_y),
                );
                let clip_bounds = Rect::from_min_max(
                    pos2(edit.left(), notice_top),
                    pos2(edit.right(), rect.bottom()),
                );
                area(ui, "notice", bounds, |ui| {
                    if !p.active {
                        ui.set_clip_rect(ui.clip_rect().intersect(clip_bounds));
                    }
                    p.apply(ui);
                    ui.painter().rect(
                        bounds,
                        shape::LARGE,
                        t.error_container.gamma_multiply(p.effects),
                        Stroke::new(1.0_f32, t.error.gamma_multiply(0.3 * p.effects)),
                        StrokeKind::Inside,
                    );
                    let inner = bounds.shrink2(vec2(14., 8.));
                    area(ui, "notice_inner", inner, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.;
                            ui.label(
                                RichText::new(ic::WARNING_CIRCLE)
                                    .font(design::symbol(20.))
                                    .color(t.on_error_container),
                            );
                            let action = if self.offline {
                                tr("Reconnect")
                            } else if reload {
                                tr("Reload")
                            } else {
                                tr("Dismiss")
                            };
                            let compact = cw < 376. && !reload;
                            let button_w = if compact {
                                40.
                            } else {
                                ui.painter()
                                    .layout_no_wrap(
                                        action.into(),
                                        type_scale::emphasized(type_scale::label_large()),
                                        t.text,
                                    )
                                    .size()
                                    .x
                                    .ceil()
                                    + 36.
                            };
                            let width = (ui.available_width() - button_w - 10.).max(1.);
                            let mut job = egui::text::LayoutJob::simple(
                                error_text.chars().take(360).collect(),
                                type_scale::body_medium(),
                                t.on_error_container,
                                width,
                            );
                            job.wrap.max_rows = 2;
                            let text = ui.painter().layout_job(job);
                            let (text_rect, message) =
                                ui.allocate_exact_size(vec2(width, text.size().y), Sense::hover());
                            message.widget_info(|| {
                                WidgetInfo::labeled(WidgetType::Label, true, &error_text)
                            });
                            message.on_hover_text(&error_text);
                            ui.painter()
                                .galley(text_rect.min, text, t.on_error_container);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let button = if compact {
                                    let glyph = if self.offline {
                                        ic::ARROW_CLOCKWISE
                                    } else {
                                        ic::X
                                    };
                                    icon_button(ui, t, glyph, action, Kind::Soft, Vec2::splat(40.))
                                } else {
                                    control(ui, t, "", action, Kind::Soft, vec2(button_w, 38.))
                                };
                                if button.clicked() && p.interactive {
                                    if self.offline {
                                        let next = Bridge::open(
                                            self.project.clone(),
                                            ui.ctx().clone(),
                                            self.launch_prefs(),
                                        );
                                        std::mem::replace(&mut self.bridge, next).retire();
                                        self.offline = false;
                                        self.error.clear();
                                    } else if reload {
                                        if self.request_attachment(&self.session.clone()) {
                                            self.error.clear();
                                        }
                                    } else {
                                        self.error.clear();
                                    }
                                }
                            });
                        });
                    });
                });
            }
        });

        if let Some((sheet, sheet_p)) = side_sheet {
            let clip = full_rect;
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt("agent_side_sheet_outer")
                    .max_rect(sheet),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(clip));
                    sheet_p.apply(ui);
                    ui.painter().rect_filled(
                        sheet,
                        CornerRadius {
                            nw: 0,
                            sw: 0,
                            ne: shape::LARGE,
                            se: shape::LARGE,
                        },
                        t.container.gamma_multiply(sheet_p.effects),
                    );
                    ui.painter().line_segment(
                        [sheet.left_top(), sheet.left_bottom()],
                        Stroke::new(1.0_f32, t.outline.gamma_multiply(sheet_p.effects)),
                    );
                    let inner =
                        Rect::from_min_max(sheet.min + vec2(12., 4.), sheet.max - vec2(8., 4.));
                    area(ui, "agent_side_sheet", inner, |ui| {
                        self.thread_view(ui, true, sheet_p.interactive)
                    });
                },
            );
        }
    }

    fn welcome(&self, ui: &mut Ui, r: Rect, narrow: bool, live: bool) {
        let t = self.theme;
        if r.height() < 108. {
            if r.height() < 32. {
                return;
            }
            let title = if self.explicit_project().is_some() {
                self.project_name()
            } else {
                tr("What’s on your mind?")
            };
            let p = ui.painter();
            let wrap = |text: &str| {
                let mut job = egui::text::LayoutJob::simple(
                    text.into(),
                    type_scale::emphasized(type_scale::title_large()),
                    t.primary,
                    r.width() - 16.,
                );
                job.wrap.max_rows = if r.height() >= 60. { 2 } else { 1 };
                p.layout_job(job)
            };
            let short = shorten_middle(title, |s| !wrap(s).elided);
            let galley = wrap(&short);
            let bounds = Rect::from_min_size(
                r.left_center() + vec2(8., -galley.size().y * 0.5),
                galley.size(),
            );
            p.galley(bounds.min, galley, t.primary);
            if !live {
                return;
            }
            let header = ui.interact(bounds, ui.id().with("welcome-title"), Sense::hover());
            header.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, title));
            if let Some(project) = self.explicit_project() {
                header.on_hover_text(scope::display_path(project));
            }
            return;
        }
        let size = if narrow {
            (r.width() / 600.).clamp(0.52, 0.68)
        } else {
            0.96
        };
        let spare = if narrow { 8. } else { 16. };
        let center = pos2(r.right() - size * 105., r.center().y);
        let x = r.left() + spare;
        let width = (center.x - size * 112. - x).max(64.);
        let y = r.center().y;
        let (heading, subtitle) = if self.explicit_project().is_some() {
            (self.project_name(), tr("Working in"))
        } else {
            (tr("What’s on your mind?"), "")
        };
        let fits = [
            type_scale::display_large(),
            type_scale::display_medium(),
            type_scale::display_small(),
            type_scale::headline_large(),
            type_scale::headline_medium(),
            type_scale::headline_small(),
        ]
        .into_iter()
        .map(type_scale::emphasized)
        .find(|f| {
            (narrow && f.size <= 36. || !narrow)
                && ui
                    .painter()
                    .layout_no_wrap(heading.into(), f.clone(), t.text)
                    .size()
                    .x
                    <= width
        });
        let mut font = fits
            .clone()
            .unwrap_or_else(|| type_scale::emphasized(type_scale::headline_small()));
        let displayed = if self.explicit_project().is_none() && fits.is_none() {
            let short = tr("What’s on\nyour mind?");
            font = [
                type_scale::display_small(),
                type_scale::headline_large(),
                type_scale::headline_medium(),
                type_scale::headline_small(),
            ]
            .into_iter()
            .map(type_scale::emphasized)
            .find(|f| {
                ui.painter()
                    .layout_no_wrap(short.into(), f.clone(), t.text)
                    .size()
                    .x
                    <= width
            })
            .unwrap_or_else(|| type_scale::emphasized(type_scale::title_large()));
            short.to_owned()
        } else {
            heading.to_owned()
        };
        let p = ui.painter();
        let (title, mascot) = if self.explicit_project().is_some() && fits.is_none() {
            project_heading(p, &displayed, width, r.width() - 2. * spare, t.primary)
        } else {
            (p.layout_no_wrap(displayed, font, t.primary), true)
        };
        if mascot {
            illustration::welcome(ui, center, size, t);
        }
        let mut offset = 0.;
        if !subtitle.is_empty() {
            offset = if narrow { 12. } else { 14. };
            p.text(
                pos2(x + 2., y - title.size().y * 0.5),
                Align2::LEFT_CENTER,
                subtitle,
                type_scale::title_medium(),
                t.muted,
            );
        }
        let bounds = Rect::from_min_size(pos2(x, y + offset - title.size().y * 0.5), title.size());
        p.galley(bounds.min, title, t.primary);
        if !live {
            return;
        }
        let header = ui.interact(bounds, ui.id().with("welcome-title"), Sense::hover());
        header.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Label, true, format!("{subtitle} {heading}"))
        });
        if let Some(project) = self.explicit_project() {
            header.on_hover_text(scope::display_path(project));
        }
    }

    fn composer_footer(&mut self, ui: &mut Ui, r: Rect, welcome: bool, narrow: bool) {
        let t = self.theme;
        let inner = Rect::from_min_max(
            pos2(r.left() + 14., r.top()),
            pos2(r.right() - 10., r.bottom()),
        );
        area(ui, "composer_footer", inner, |ui| {
            let can_change =
                self.online && !self.controls_locked() && self.accounts.request.is_none();
            let slider_rect = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(can_change, |ui| self.permission_selector(ui, narrow))
                        .inner
                })
                .inner;
            let left_w = (slider_rect.left() - inner.left() - 16.).max(0.);
            let font = type_scale::body_small();
            let checking_access =
                self.permissions.pending.is_some() || self.global_permissions_pending.is_some();
            let unconfirmed = self.access_unconfirmed();
            if !checking_access
                && !unconfirmed
                && self.prefs.show_path
                && self.explicit_project().is_some()
                && welcome
            {
                if left_w >= 48. {
                    let full = self
                        .project
                        .as_deref()
                        .map(scope::display_path)
                        .unwrap_or_default();
                    let short = middle_elide(ui.painter(), &full, font.clone(), left_w);
                    let galley = ui.painter().layout_no_wrap(short.clone(), font, t.muted);
                    let bounds = Rect::from_min_size(
                        pos2(inner.left(), inner.center().y - galley.size().y * 0.5),
                        galley.size(),
                    );
                    ui.painter().galley(bounds.min, galley, t.muted);
                    let resp = ui.interact(bounds, ui.id().with("footer-path"), Sense::hover());
                    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &full));
                    if short != full {
                        resp.on_hover_text(full);
                    }
                }
                return;
            }
            let keys = self.editor.bindings(self.prefs);
            let busy = self.conversation.busy();
            let configured = !self.model.is_empty() || self.default_model().is_some();
            let hint = if self.stopping() {
                Some(tr("Stopping…"))
            } else if checking_access {
                Some(tr("Checking access with Kepik…"))
            } else if unconfirmed {
                Some(tr("Choose an access mode again before sending."))
            } else if busy
                || !self.online
                || self.conversation.blocked()
                || self.override_indeterminate_block
            {
                None
            } else if self.locked() {
                Some(tr("Waiting for Kepik…"))
            } else if !configured {
                None
            } else if self.play_target().is_some() {
                Some(tr("Resume this turn"))
            } else if !self.prefs.hints {
                None
            } else if cfg!(windows)
                && self.project.is_some()
                && !self.text_only_connection()
                && self.permissions.mode == permissions::PermissionMode::FullAccess
                && !self.admin_active()
                && !self.admin_selected()
            {
                Some(tr("Windows permissions unchanged"))
            } else if keys.ctrl_enter {
                Some(tr("Ctrl + Enter to send"))
            } else {
                Some(tr("Shift + Enter for a new line"))
            };
            if let Some(hint) = hint {
                let width = ui
                    .painter()
                    .layout_no_wrap(hint.into(), font.clone(), t.muted)
                    .size()
                    .x;
                if left_w >= width {
                    ui.painter().text(
                        pos2(inner.left(), inner.center().y),
                        Align2::LEFT_CENTER,
                        hint,
                        font,
                        t.muted,
                    );
                }
            }
        });
    }

    /// Room above the text for the attachments and what the model does with them.
    fn attachment_strip_height(&self) -> f32 {
        if self.attachments.is_empty() {
            0.
        } else if attachments::image_notice(&self.inputs, &self.attachments).is_some() {
            78. + IMAGE_NOTICE_H
        } else {
            78.
        }
    }

    fn folder_button(&mut self, ui: &mut Ui, configured: bool, extra_actions: f32) {
        let t = self.theme;
        let label = tr("Attach files or folders");
        let height = 36.;
        let reserve =
            if configured { 176. } else { 216. } + if self.has_effort() { 44. } else { 0. };
        let max_w = (ui.available_width() - reserve - extra_actions).clamp(height, 168.);
        let can_attach = self.can_add_to_conversation();
        let action = ui
            .add_enabled_ui(can_attach, |ui| {
                if self.explicit_project().is_some() && max_w >= 96. {
                    let font = type_scale::emphasized(type_scale::label_large());
                    let natural = ui
                        .painter()
                        .layout_no_wrap(self.project_name().into(), font.clone(), t.text)
                        .size()
                        .x;
                    let width = (natural + 48.).clamp(84., max_w);
                    let name = middle_elide(
                        ui.painter(),
                        self.project_name(),
                        font,
                        (width - 46.).max(0.),
                    );
                    let r = control(ui, t, ic::PLUS, &name, Kind::Tonal, vec2(width, height));
                    ui.ctx()
                        .accesskit_node_builder(r.id, |node| node.set_label(label));
                    r.on_hover_text(label)
                } else {
                    icon_button(ui, t, ic::PLUS, label, Kind::Tonal, Vec2::splat(height))
                }
            })
            .inner;
        let open = self.panel == Some(Panel::Folder);
        ui.ctx()
            .accesskit_node_builder(action.id, |node| node.set_expanded(open));
        self.folder_anchor = Some(action.rect);
        if action.clicked() {
            if open {
                self.close_popover();
            } else {
                self.cancel_picker_requests();
                self.panel = Some(Panel::Folder);
            }
            self.popover_toggled = true;
        }
    }

    fn composer(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        note: Option<NoteHeader>,
        note_p: Presence,
        note_reserve: f32,
    ) {
        let t = self.theme;
        let busy = self.conversation.busy();
        let draft_id = if self.session.is_empty() {
            &self.scratch
        } else {
            &self.session
        };
        let id = Id::new(("prompt", draft_id));
        let focused = ui.memory(|m| m.has_focus(id));
        let active =
            (focused || self.focus) && self.panel.is_none() && self.preview_attachment.is_none();
        let color = Spring::FastEffects.sample(ui.ctx(), id.with("focus-color"), active, t.motion);
        let lift = Spring::FastSpatial.sample(ui.ctx(), id.with("focus-shape"), active, t.motion);
        let outer = lerp(
            f32::from(shape::XL_PLUS)..=f32::from(shape::LARGE_PLUS),
            lift,
        )
        .round() as u8;
        let radius = CornerRadius {
            nw: outer,
            ne: outer,
            sw: shape::XL,
            se: shape::XL_PLUS,
        };
        let dragging_files = self.project.is_some()
            && self.preview_attachment.is_none()
            && self.panel.is_none()
            && ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let stroke = if dragging_files {
            Stroke::new(2_f32, t.primary)
        } else {
            Stroke::new(
                1. + color,
                t.control_outline.lerp_to_gamma(t.primary, color),
            )
        };
        ui.painter()
            .rect_filled(r.translate(vec2(0., 2. + lift * 2.)), radius, t.high);
        ui.painter()
            .rect(r, radius, t.paper, stroke, StrokeKind::Inside);

        let header = note_reserve;
        let mut cancel_override = false;
        if let Some(notice) = note {
            if note_reserve > 0.5 {
                let clip_r = Rect::from_min_size(r.min, vec2(r.width(), note_reserve + 4.));
                let slide_y = if note_p.active {
                    4. * (1. - note_p.spatial.clamp(0., 1.))
                } else {
                    0.
                };
                let clicked = ui
                    .scope_builder(
                        UiBuilder::new()
                            .id_salt("note-header-wrap")
                            .max_rect(r.translate(vec2(0., slide_y))),
                        |ui| {
                            if !note_p.active {
                                ui.set_clip_rect(ui.clip_rect().intersect(clip_r));
                            }
                            note_p.apply(ui);
                            notice.show(ui, t, r.translate(vec2(0., slide_y)))
                        },
                    )
                    .inner;
                cancel_override = clicked && note_p.interactive;
            }
        }
        let keys = self.editor.bindings(self.prefs);
        let toggle = Rect::from_min_size(r.right_top() + vec2(-53., 5.), Vec2::splat(48.));
        let mut toggle_clicked = false;
        area(ui, "expand", toggle, |ui| {
            let (glyph, tip) = if self.editor.expanded {
                (
                    ic::ARROWS_IN_SIMPLE,
                    format!("{}   {}", tr("Collapse editor"), tr("Esc")),
                )
            } else {
                (
                    ic::ARROWS_OUT_SIMPLE,
                    format!(
                        "{}   {}",
                        tr("Expand editor"),
                        self.prefs.keys.label(keys::Action::Expand)
                    ),
                )
            };
            toggle_clicked =
                icon_button(ui, t, glyph, &tip, Kind::Plain, Vec2::splat(48.)).clicked();
        });
        let can_edit = self.scope.pending.is_none()
            && self.edit_draft.is_none()
            && self.submitting.is_none()
            && !self.send_on_attach
            && !self.permissions.submitting_draft();
        let strip_h = self.attachment_strip_height();
        if !self.attachments.is_empty() {
            let strip_rect = Rect::from_min_max(
                pos2(r.left() + 14., r.top() + 8. + header),
                pos2(r.right() - 55., r.top() + 8. + header + 76.),
            );
            let mut strip_action = attachments::ComposerStripAction::default();
            area(ui, "composer_attachments", strip_rect, |ui| {
                strip_action = attachments::render_composer_strip(
                    ui,
                    t,
                    &self.attachments,
                    &self.thumbnails,
                    can_edit,
                    self.text_only_connection(),
                    &self.inputs,
                );
            });
            if let Some((text, refused)) =
                attachments::image_notice(&self.inputs, &self.attachments)
            {
                let line = Rect::from_min_size(
                    pos2(r.left() + 20., strip_rect.bottom() + 2.),
                    vec2(r.width() - 40., IMAGE_NOTICE_H),
                );
                area(ui, "composer_image_notice", line, |ui| {
                    image_notice(ui, t, text, refused)
                });
            }
            if let Some(idx) = strip_action.remove_index {
                if idx < self.attachments.len() {
                    let removed = self.attachments.remove(idx);
                    if self.preview_attachment.as_ref() == Some(&removed) {
                        self.close_preview();
                    }
                    ui.ctx().request_repaint();
                }
            } else if let Some(idx) = strip_action.preview_index {
                if let Some(att) = self.attachments.get(idx).cloned() {
                    self.open_preview(ui.ctx(), att);
                }
            }
        }
        // Use the space below the attachment strip for a 47-point text
        // viewport (two lines plus margins) before reducing the line count.
        let text_gap = if strip_h > 0. {
            (r.height() - header - strip_h - 58. - 47.).clamp(7., 15.)
        } else {
            15.
        };
        let mut text = Rect::from_min_max(
            r.min + vec2(21., text_gap + header + strip_h),
            r.max - vec2(55., 58.),
        );
        if self.editor.expanded && text.width() > 900. {
            text.set_width(900.);
            text.set_center(pos2(r.center().x, text.center().y));
        }
        let mut send = false;
        area(ui, "input", text, |ui| {
            if focused && active && keys.consume_send(ui.ctx()) {
                send = true;
            }
            ui.add_enabled_ui(can_edit, |ui| {
                ScrollArea::vertical()
                    .min_scrolled_height(0.)
                    .max_height(text.height())
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let hint = if busy && text.width() < 450. {
                            tr("Add without stopping…")
                        } else if text.width() < 450. {
                            tr("Message…")
                        } else if busy {
                            tr("Add instructions without stopping…")
                        } else {
                            tr("Message Kepik…")
                        };
                        let response =
                            self.editor
                                .edit(ui, id, &mut self.draft, keys.ctrl_enter, hint);
                        ui.ctx()
                            .accesskit_node_builder(id, |node| node.set_label(tr("Message Kepik")));
                        if self.focus && active && ui.is_enabled() {
                            // egui remembers the modal layer from the preceding pass.
                            // Queue focus now so the first keystroke reaches the editor.
                            response.request_focus();
                            self.focus = false;
                        }
                    });
            });
        });
        let bottom = Rect::from_min_max(
            pos2(r.left() + 14., r.bottom() - 54.),
            r.max - vec2(10., 10.),
        );
        area(ui, "actions", bottom, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 8.;
                let configured = !self.model.is_empty() || self.default_model().is_some();
                let draft_empty = self.draft.trim().is_empty() && self.attachments.is_empty();
                let follow_up = busy && !draft_empty;
                let size = Vec2::splat(44.);
                // Keep Send at the same edge throughout editing. Reserve the adjacent
                // Stop target before either long project or model labels claim it.
                let extra = if follow_up {
                    size.x + ui.spacing().item_spacing.x
                } else {
                    0.
                };
                self.folder_button(ui, configured, extra);
                let room = ui.available_width();
                let can_choose = self.online && !self.locked() && self.accounts.request.is_none();
                if !configured && !busy {
                    // The picker is the only next action. Keep the draft intact.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(can_choose, |ui| {
                            let title = tr("Choose a model");
                            let width = ui
                                .painter()
                                .layout_no_wrap(
                                    title.into(),
                                    type_scale::emphasized(type_scale::label_large()),
                                    t.text,
                                )
                                .size()
                                .x
                                + 60.;
                            let size = vec2(width.min(ui.available_width()), 40.);
                            let glyph = if size.x < width - 18. {
                                ""
                            } else {
                                ic::PLUGS_CONNECTED
                            };
                            let choose = control(ui, t, glyph, title, Kind::Primary, size)
                                .on_hover_text(self.prefs.keys.label(keys::Action::Models));
                            let open = self.panel == Some(Panel::Models);
                            ui.ctx()
                                .accesskit_node_builder(choose.id, |node| node.set_expanded(open));
                            self.model_anchor = Some(choose.rect);
                            if choose.clicked() {
                                if open {
                                    self.close_popover();
                                } else {
                                    self.start_picker();
                                }
                                self.popover_toggled = true;
                            }
                        });
                    });
                    return;
                }
                ui.add_enabled_ui(can_choose, |ui| {
                    let compact_effort = room < 380.;
                    let effort_reserve = if self.has_effort() {
                        if compact_effort {
                            44.
                        } else {
                            effort::BUTTON_MAX + 8.
                        }
                    } else {
                        0.
                    };
                    let right_reserve = 54. + extra;
                    let model_max = (room - right_reserve - effort_reserve).clamp(36., 340.);
                    self.model_button(ui, model_max);
                    if self.has_effort() {
                        self.effort_button(ui, compact_effort);
                    } else {
                        self.effort_anchor = None;
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    #[derive(Clone, Copy, PartialEq, Eq)]
                    enum ComposerAction {
                        Play,
                        Stop,
                        Send,
                    }
                    let mode = if self.play_target().is_some() && draft_empty && !busy {
                        ComposerAction::Play
                    } else if busy && draft_empty {
                        ComposerAction::Stop
                    } else {
                        ComposerAction::Send
                    };
                    let can_stop = self.online && !self.stopping();
                    let stop_tip = if self.stopping() {
                        tr("Stopping…")
                    } else if self.threads.inspecting() {
                        tr("Stop entire reply")
                    } else {
                        tr("Stop this turn")
                    };
                    let enabled = match mode {
                        ComposerAction::Stop => can_stop,
                        ComposerAction::Play | ComposerAction::Send => self.ready_to_send(),
                    };
                    let tip = match mode {
                        ComposerAction::Stop => stop_tip,
                        ComposerAction::Play => tr("Resume this turn"),
                        ComposerAction::Send if busy => tr("Send without stopping"),
                        ComposerAction::Send if keys.ctrl_enter => tr("Ctrl + Enter to send"),
                        ComposerAction::Send => tr("Send message   Enter"),
                    };
                    ui.add_enabled_ui(enabled, |ui| {
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        let action_id = Id::new("composer-primary-action");
                        // A turn may finish between press and release. Never carry a
                        // Stop gesture over to the newly available Send or Resume.
                        let hit_id = if mode == ComposerAction::Stop {
                            action_id.with("stop")
                        } else {
                            action_id
                        };
                        let r = ui.interact(rect, hit_id, Sense::click());
                        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), tip));
                        ui.ctx()
                            .accesskit_node_builder(r.id, |node| node.set_label(tip));
                        let state = Interaction::sample(&r, t);
                        let stop_k = Spring::FastSpatial.sample(
                            ui.ctx(),
                            action_id.with("stop-shape"),
                            mode == ComposerAction::Stop,
                            t.motion,
                        );
                        let stop_color_k = Spring::FastEffects.sample(
                            ui.ctx(),
                            action_id.with("stop-color"),
                            mode == ComposerAction::Stop,
                            t.motion,
                        );
                        let active_k = Spring::FastEffects.sample(
                            ui.ctx(),
                            action_id.with("active"),
                            enabled,
                            t.motion,
                        );
                        let pill_r = lerp(22.0_f32..=8.0, state.press);
                        let stop_r = lerp(16.0_f32..=22.0, state.press);
                        let radius = CornerRadius::same(
                            lerp(pill_r..=stop_r, stop_k).clamp(8., 22.).round() as u8,
                        );
                        let active_fill = t.primary.lerp_to_gamma(t.accent, stop_color_k);
                        let active_ink = t.on_primary.lerp_to_gamma(t.on_accent, stop_color_k);
                        let fill = t.high.lerp_to_gamma(active_fill, active_k);
                        let ink = t.muted.lerp_to_gamma(active_ink, active_k);
                        let focus = if enabled { active_ink } else { t.primary };
                        let p = ui.painter();
                        p.rect_filled(rect, radius, fill);
                        state.paint(p, rect, radius, ink, focus);
                        match mode {
                            ComposerAction::Play => {
                                let poly_r = rect.width().min(rect.height()) * 0.24;
                                p.add(Shape::convex_polygon(
                                    design::rounded_play_polygon(rect.center(), poly_r),
                                    ink,
                                    Stroke::NONE,
                                ));
                            }
                            ComposerAction::Stop => {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    ic::STOP,
                                    design::filled_symbol(26.),
                                    ink,
                                );
                            }
                            ComposerAction::Send => {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    ic::ARROW_UP,
                                    design::symbol(24.),
                                    ink,
                                );
                            }
                        }
                        if r.on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            match mode {
                                ComposerAction::Stop => self.stop(),
                                ComposerAction::Play | ComposerAction::Send => send = true,
                            }
                        }
                    });
                    if follow_up {
                        let stop = ui.add_enabled_ui(can_stop, |ui| {
                            icon_button(ui, t, ic::STOP, stop_tip, Kind::Stop, size)
                        });
                        if stop.inner.clicked() {
                            send = false;
                            self.stop();
                        }
                    }
                });
            });
        });
        // A coincident send shortcut must not spend a cancelled note as chat.
        if cancel_override {
            self.pending_override = None;
            self.focus = true;
            ui.ctx().request_repaint();
        } else if toggle_clicked {
            self.editor.toggle();
            self.focus = true;
            ui.ctx().request_repaint();
        } else if send {
            self.submit();
        }
    }
    pub(super) fn reference(&mut self) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        if let Some(path) = rfd::FileDialog::new()
            .set_title(tr("Reference a file"))
            .set_directory(project)
            .pick_file()
        {
            let Ok(root) = project.canonicalize() else {
                self.error = tr("Project unavailable.").into();
                return;
            };
            let relative = path
                .canonicalize()
                .ok()
                .and_then(|p| reference_path(&root, &p, &self.accounts.info["reference"]));
            let Some(name) = relative
                .as_ref()
                .and_then(|p| p.to_str())
                .filter(|s| !s.chars().any(char::is_control))
            else {
                self.error = tr(
                    "Choose a project file or share its folder in Settings → Project and tools.",
                )
                .into();
                return;
            };
            if !self.draft.is_empty() {
                self.draft.push(' ');
            }
            self.draft.push_str(&format!(
                "\u{60}{}\u{60} ",
                name.replace('\\', "/").replace('\u{60}', "\\\u{60}")
            ));
            self.focus = true;
        }
    }
}

fn reference_path(
    root: &std::path::Path,
    path: &std::path::Path,
    folder: &Value,
) -> Option<PathBuf> {
    if let Ok(local) = path.strip_prefix(root) {
        return Some(local.to_owned());
    }
    let relative = path.strip_prefix(folder["path"].as_str()?).ok()?;
    Some(PathBuf::from(folder["name"].as_str()?).join(relative))
}

#[test]
fn welcome_fades_through_without_ghost_text_across_scopes_or_after_reversal() {
    let ctx = Context::default();
    let frame = |time, scope, empty, motion| {
        let mut opacity = (0., 0.);
        let _ = ctx.run(
            RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ctx| opacity = reading_opacity(ctx, Id::new(scope), empty, motion),
        );
        opacity
    };
    assert_eq!(frame(0., 1, true, true), (1., 0.));
    assert_eq!(frame(1., 1, false, true), (1., 0.));
    let departing = frame(1.025, 1, false, true);
    assert!(departing.0 > 0.2 && departing.0 < 0.9 && departing.1 == 0.);
    let arriving = frame(1.08, 1, false, true);
    assert!(arriving.0 == 0. && arriving.1 > 0.4 && arriving.1 < 0.9);
    assert_eq!(frame(1.10, 1, true, true).1, 0.);
    assert_eq!(frame(1.12, 2, false, true), (0., 1.));
    assert_eq!(frame(1.14, 2, true, false), (1., 0.));
    assert_eq!(frame(1.16, 2, false, false), (0., 1.));
}

#[test]
fn dock_moves_only_between_views_and_never_overshoots_the_window() {
    let ctx = Context::default();
    let frame = |time, welcome, motion, bottom| {
        let mut geometry = Vec2::ZERO;
        let _ = ctx.run(
            RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ctx| {
                geometry =
                    dock_position(ctx, welcome, motion, vec2(300., 152.), vec2(bottom, 122.));
            },
        );
        geometry
    };
    assert_eq!(frame(0., true, true, 600.), vec2(300., 152.));
    assert_eq!(frame(1., false, true, 600.), vec2(300., 152.));
    let moving = frame(1.09, false, true, 600.);
    assert!((400.0..560.).contains(&moving.x));
    assert!((122.0..152.).contains(&moving.y));
    assert_eq!(frame(1.27, false, true, 600.), vec2(600., 122.));
    assert_eq!(frame(1.5, false, true, 430.), vec2(430., 122.));
    assert_eq!(frame(1.6, true, false, 430.), vec2(300., 152.));
    assert_eq!(frame(1.7, false, false, 430.), vec2(430., 122.));
}

#[test]
fn paperclip_exposes_only_granted_paths() {
    use std::path::Path;
    let project = Path::new("work");
    let grant = json!({"path":"assets", "name":"@ref-0123456789ab"});
    let pick = |path: &str| reference_path(project, Path::new(path), &grant);
    assert_eq!(pick("work/a"), Some("a".into()));
    assert_eq!(pick("assets/b"), Some("@ref-0123456789ab/b".into()));
    assert!(pick("assets-old/b").is_none());
    assert!(reference_path(project, Path::new("assets/b"), &Value::Null).is_none());
}

#[test]
fn selected_history_keeps_its_fill_on_hover_and_motion_can_snap() {
    let ctx = Context::default();
    let theme = Theme::new(Color32::BLUE, false, true);
    let render = |time: f64, selected: bool, motion: bool| {
        let out = ctx.run(
            RawInput {
                time: Some(time),
                events: vec![Event::PointerMoved(pos2(80., 30.))],
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let (rect, response) = ui.allocate_exact_size(vec2(228., 48.), Sense::click());
                    if time > 0. {
                        assert!(response.hovered());
                    }
                    let mut themed = theme;
                    themed.motion = motion;
                    paint_history_selection(&response, rect, ui.painter(), themed, selected);
                });
            },
        );
        let rects = out.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Rect(r) => Some(r),
            _ => None,
        });
        let fill = rects.clone().any(|r| r.fill == theme.accent);
        let marker = rects
            .filter(|r| {
                (r.rect.width() - 4.).abs() < 0.5 && r.fill.a() > 0 && r.fill != theme.accent
            })
            .map(|r| r.rect.height())
            .next();
        (fill, marker)
    };
    assert_eq!(render(0., false, true).1, None);
    let _seed = render(0.08, true, true);
    let first = render(0.10, true, true).1.unwrap();
    let moving = render(0.14, true, true).1.unwrap();
    let (fill, settled) = render(0.15, true, false);
    assert!(fill && first < moving && moving < settled.unwrap());
    // Symmetric exit: vertical marker shrinks & fades out cleanly when deselected.
    let _exit_seed = render(0.16, true, true);
    let _exit_flip = render(0.18, false, true);
    let exiting = render(0.20, false, true).1.unwrap();
    assert!(exiting < settled.unwrap());
    assert_eq!(render(0.50, false, true).1, None);
    assert_eq!(render(0.52, false, false), (false, None));
}

#[test]
fn operator_note_and_cancel_fit_above_the_first_line_at_minimum_width() {
    let ctx = Context::default();
    fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    for width in [394., 760., 1100.] {
        let mut input_y = 0.;
        let mut cancel = "";
        let out = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let area = Rect::from_min_size(ui.max_rect().min, vec2(width, 240.));
                let note = NoteHeader::new(ui.painter(), theme, width);
                cancel = note.cancel_label;
                input_y = area.top() + note.height() + 15.;
                assert!(!note.show(ui, theme, area));
            });
        });
        let bounds = |text: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == text => {
                        Some(Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                })
                .expect("complete label")
        };
        let message = bounds(if width >= 600. {
            tr("Your next message is an operator note.")
        } else {
            tr("Operator note")
        });
        let action = bounds(cancel);
        assert!(message.right() < action.left());
        assert!(action.right() < width - 48.);
        assert!(message.bottom().max(action.bottom()) < input_y);
    }
}

#[test]
fn permission_slider_stays_visible_on_empty_unconfigured_and_single_line_model_bar() {
    use crate::permissions::PermissionMode;

    let ctx = Context::default();
    fonts(&ctx);

    // A folderless, unconfigured draft still exposes the current mode.
    let (bridge, _peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = false;
    let render = |app: &mut Desktop, width: f32, events: Vec<Event>| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.))),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| app.workspace(ui));
            },
        )
    };
    let click = |app: &mut Desktop, width: f32, pos: Pos2| {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        render(app, width, vec![Event::PointerMoved(pos), button(true)]);
        render(app, width, vec![button(false)])
    };
    let find_text = |out: &egui::FullOutput, label: &str| {
        out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == label => Some((
                Rect::from_min_size(t.pos, t.galley.size()),
                t.galley.rows.len(),
            )),
            _ => None,
        })
    };
    let anchors = |app: &Desktop| {
        (
            app.folder_anchor.expect("folder anchor"),
            app.model_anchor.expect("model anchor"),
            ctx.read_response(Id::new("composer-primary-action"))
                .map(|r| r.rect),
        )
    };
    let out = render(&mut app, 920., vec![]);
    assert!(find_text(&out, tr("Choose a model")).is_some());
    let auto = PermissionMode::Auto.label();
    let full = PermissionMode::FullAccess.label();
    let (active, _) = find_text(&out, auto).expect("current access mode");
    assert!(find_text(&out, full).is_none());
    assert!(find_text(&out, PermissionMode::Ask.label()).is_none());
    let initial = anchors(&app);
    assert_eq!(initial.0.height(), 36.);
    assert_eq!(initial.1.height(), 40.);
    assert!(initial.2.is_none());
    let out = click(&mut app, 920., active.center());
    assert_eq!(app.permissions.mode, PermissionMode::Auto);
    assert!(app.panel.is_none());
    assert_eq!(anchors(&app), initial);
    for mode in PermissionMode::ALL {
        assert!(
            find_text(&out, mode.label()).is_some(),
            "missing {:?} on empty unconfigured workspace",
            mode
        );
    }
    let (full_rect, _) = find_text(&out, full).unwrap();
    let out = click(&mut app, 920., full_rect.center());
    assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
    assert!(find_text(&out, full).is_some());
    assert!(find_text(&out, auto).is_none());
    assert_eq!(anchors(&app), initial);

    // A long model name remains on one line above the footer.
    app.model = "deepseek/deepseek-v4.1-flash-1214-free".into();
    let out = render(&mut app, 920., vec![]);
    let (model_text_rect, rows) =
        find_text(&out, "DeepSeek V4.1 Flash 1214 Free").expect("full single-line model name");
    assert_eq!(rows, 1, "model label must never wrap to 2 lines");
    assert!(model_text_rect.height() < 24.);
    assert_eq!(app.model_anchor.expect("model pill anchor").height(), 36.);
    let hint = tr("Shift + Enter for a new line");
    let (hint_rect, _) = find_text(&out, hint).expect("footer hint");
    let (active, _) = find_text(&out, full).expect("selected mode");
    assert!(
        hint_rect.right() < active.left(),
        "footer hint must stay cleanly left of the permission slider"
    );

    // At minimum width the hint can disappear. Dismissing over the model
    // button must not open its picker or move the draft controls.
    app.draft = "keep writing".into();
    // read_response uses the previous pass until the new viewport settles.
    let _ = render(&mut app, 460., vec![]);
    let out = render(&mut app, 460., vec![]);
    let compact = anchors(&app);
    assert_eq!(compact.2.expect("send button").height(), 44.);
    let (active, _) = find_text(&out, PermissionMode::FullAccess.short_label()).unwrap();
    let open = click(&mut app, 460., active.center());
    let mut left = 0.;
    for mode in PermissionMode::ALL {
        let (rect, rows) = find_text(&open, mode.short_label()).expect("compact mode");
        assert_eq!(rows, 1);
        assert!(rect.left() > left && rect.right() < 460.);
        left = rect.right();
    }
    if let Some((text, _)) = find_text(&open, hint) {
        assert!(
            text.right()
                < find_text(&open, PermissionMode::Ask.label())
                    .unwrap()
                    .0
                    .left()
        );
    }
    assert_eq!(anchors(&app), compact);
    let closed = click(&mut app, 460., compact.1.center());
    assert!(find_text(&closed, auto).is_none());
    assert!(app.panel.is_none());
    assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
    assert_eq!(app.draft, "keep writing");
    assert_eq!(anchors(&app), compact);

    app.project = Some(PathBuf::from("chosen"));
    app.prefs.show_path = false;
    app.session = "admin-chat".into();
    let standard = render(&mut app, 920., vec![]);
    let unchanged = tr("Windows permissions unchanged");
    assert_eq!(find_text(&standard, unchanged).is_some(), cfg!(windows));
    app.elevation.bind("admin-chat");
    let elevated = render(&mut app, 920., vec![]);
    assert!(find_text(&elevated, tr("Admin")).is_some());
    assert!(find_text(&elevated, unchanged).is_none());
}

#[test]
fn subagent_inspection_uses_side_sheet_on_wide_and_breadcrumb_on_compact() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    fonts(&ctx);
    let (bridge, _peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = false;
    app.session = "root".into();
    app.model = "openai/gpt-5".into();
    app.draft = "keep drafting".into();
    app.conversation.attach(&json!({
        "session": {"session_id": "root", "running": true},
        "running": true,
        "replay": [
            {"event": "turn_start", "session": "root", "turn_id": "t1"},
            {"event": "subagent_spawn", "session": "root", "child_session_id": "child", "handle": "alpha", "name": "Oak"}
        ]
    }));
    app.open_agent(0, true);

    let render = |app: &mut Desktop, width: f32, events: Vec<Event>| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 680.))),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| app.workspace(ui));
            },
        )
    };
    let find_text = |out: &egui::FullOutput, label: &str| {
        out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == label => {
                Some(Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
    };

    // Wide viewport (>= 840px): trailing side sheet alongside live parent workspace.
    let out = render(&mut app, 1040., vec![]);
    assert!(app.threads.side_sheet);
    assert!(app.ready_to_send());
    assert!(app.model_anchor.is_some());
    let expected_sheet_w = (1040.0_f32 * 0.42).clamp(320., 460.);
    let sheet_left = 1040. - expected_sheet_w - 24.;
    let oak_in_sheet = out.shapes.iter().any(|s| match &s.shape {
        Shape::Text(t) if t.galley.job.text == "Oak" => t.pos.x >= sheet_left,
        _ => false,
    });
    assert!(
        oak_in_sheet,
        "Oak heading should appear in trailing side sheet"
    );
    assert!(find_text(&out, ic::X).is_some());
    assert!(find_text(&out, tr("Messages go to the main conversation.")).is_some());
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    assert_eq!(
        tree.nodes
            .iter()
            .filter(|(_, node)| node.label() == Some(tr("Stop entire reply")))
            .count(),
        1,
        "the main composer owns the only Stop action in the wide layout"
    );
    let send = find_text(&out, ic::ARROW_UP).expect("send the parent follow-up");
    let stop = find_text(&out, ic::STOP).expect("interrupt the parent without clearing its draft");
    assert!(stop.right() < send.left() && send.right() < sheet_left);
    assert_eq!(app.draft, "keep drafting");

    // Clearing the busy draft leaves just Stop in the parent composer.
    app.draft.clear();
    let out = render(&mut app, 1040., vec![]);
    assert!(find_text(&out, ic::STOP).is_some());
    assert!(find_text(&out, ic::ARROW_UP).is_none());
    app.draft = "keep drafting".into();

    // Compact viewport (< 840px): full-pane view with clickable breadcrumb & pinned Stop.
    app.model_anchor = None;
    let out = render(&mut app, 640., vec![]);
    assert!(!app.threads.side_sheet);
    assert!(app.model_anchor.is_none());
    let conv_crumb = find_text(&out, tr("Conversation")).expect("Conversation breadcrumb");
    assert!(find_text(&out, "›").is_some());
    assert!(find_text(&out, "Oak").is_some());
    assert!(find_text(&out, ic::STOP).is_some());

    // Clicking the Conversation breadcrumb returns cleanly to the parent workspace.
    let pt = conv_crumb.center();
    for pressed in [true, false] {
        render(
            &mut app,
            640.,
            vec![
                Event::PointerMoved(pt),
                Event::PointerButton {
                    pos: pt,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    assert!(!app.threads.inspecting());
}

#[test]
fn docked_follow_up_queue_and_error_card_render_cleanly_around_composer() {
    let ctx = Context::default();
    fonts(&ctx);
    let (bridge, _peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = false;
    app.session = "s1".into();
    app.model = "openai/gpt-5".into();
    app.conversation.attach(&json!({
        "session": {"session_id": "s1", "running": true},
        "running": true,
        "replay": []
    }));
    app.conversation.queue.update(&json!({
        "queue": [
            {"qid": "q1", "text": "First queued follow-up", "state": "queued"},
            {"qid": "q2", "text": "Second queued follow-up", "state": "queued"},
            {"qid": "q3", "text": "Third queued follow-up", "state": "queued"},
            {"qid": "q4", "text": "Fourth queued follow-up", "state": "queued"}
        ]
    }));
    app.error = "Connection lost while streaming".into();

    let out = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(920., 700.))),
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| app.workspace(ui));
        },
    );
    let t = app.theme;
    let header = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(txt) if txt.galley.job.text == format!("{} (4)", tr("Queued")) => {
                Some(Rect::from_min_size(txt.pos, txt.galley.size()))
            }
            _ => None,
        })
        .expect("Queued (4) header");
    let composer_rect = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r) if r.fill == t.paper => Some(r.rect),
            _ => None,
        })
        .expect("composer paper rect");
    let queue_rect = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r)
                if r.fill == t.container
                    && r.corner_radius == CornerRadius::same(shape::LARGE)
                    && r.rect.width() > 300. =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("docked queue container rect");
    assert!(header.top() >= queue_rect.top() && header.bottom() <= queue_rect.bottom());
    assert!(queue_rect.bottom() < composer_rect.top());
    assert!(queue_rect.height() <= 132.5);
    assert!(out.shapes.iter().any(|s| matches!(
        &s.shape,
        Shape::Text(txt) if txt.galley.job.text == "First queued follow-up"
    )));

    let error_card = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r)
                if r.fill == t.error_container
                    && r.corner_radius == CornerRadius::same(shape::LARGE) =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("error_container card");
    assert!(error_card.top() > composer_rect.bottom());
    assert!((error_card.width() - composer_rect.width()).abs() < 2.);
}

#[test]
fn busy_draft_keeps_stop_and_send_separate_through_interrupt_and_completion() {
    use egui::accesskit::{Action, ActionRequest};
    for (width, attachment, expanded) in [
        (460., false, false),
        (460., true, false),
        (460., true, true),
        (1050., false, true),
    ] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        fonts(&ctx);
        let (bridge, mut peer) = bridge::fixture::pair();
        let project = PathBuf::from("Project with a deliberately long folder name");
        let mut app = Desktop::with_bridge(&ctx, project, bridge, Preferences::default());
        app.online = true;
        app.theme.motion = false;
        app.session = "work".into();
        app.model = "a-model-with-a-long-name-and-adjustable-effort".into();
        app.effort = effort::Effort::from_snapshot(&json!({
            "session_id":"work","model":app.model,"supported":true,"levels":["high"]
        }));
        app.editor.expanded = expanded;
        app.conversation.attach(&json!({
            "session":{"session_id":"work"},"running":true,
            "replay":[
                {"event":"turn_start","session":"work","turn_id":"t"},
                {"event":"user","session":"work","turn_id":"t","text":"Check the report"}
            ]
        }));
        let window = Rect::from_min_size(Pos2::ZERO, vec2(width, 530.));
        let render = |app: &mut Desktop, events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(window),
                    events,
                    ..Default::default()
                },
                |ctx| app.paint(ctx),
            )
        };
        let button = |out: &FullOutput, label: &str| {
            let tree = out.platform_output.accesskit_update.as_ref().unwrap();
            let (id, node) = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(tr(label)))?;
            let r = node.bounds()?;
            let rect = Rect::from_min_max(
                pos2(r.x0 as f32, r.y0 as f32),
                pos2(r.x1 as f32, r.y1 as f32),
            );
            Some((*id, rect))
        };
        let click = |pos, pressed| {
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
        render(&mut app, vec![]);
        let empty = render(&mut app, vec![]);
        let (_, single) = button(&empty, "Stop this turn").unwrap();
        assert!(button(&empty, "Send without stopping").is_none());
        if !expanded && !attachment {
            assert!(empty
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(txt)
                if txt.galley.job.text == tr("Add without stopping…")
                    && txt.pos.x + txt.galley.size().x <= s.clip_rect.right() + 0.5)));
        }
        // A newly available upload or keystroke can change the primary action
        // while Stop is pressed. Releasing it must not submit the new draft.
        render(&mut app, click(single.center(), true));
        if attachment {
            app.attachments.push(
                attachments::from_wire_json(
                    None,
                    &json!({"relative_path":"attachments-abcdef1234/1/notes.txt"}),
                )
                .unwrap(),
            );
        } else {
            app.draft = "Keep this draft".into();
        }
        let draft = app.draft.clone();
        let files = app.attachments.clone();
        render(&mut app, click(single.center(), false));
        assert!(peer.next().is_none());
        let out = render(&mut app, vec![]);
        let (target, stop) = button(&out, "Stop this turn").expect("Stop alongside the draft");
        let (_, send) = button(&out, "Send without stopping").unwrap();
        assert!(app.ready_to_send());
        assert_eq!(stop.size(), Vec2::splat(44.));
        assert_eq!(send.size(), stop.size());
        assert!(window.contains_rect(stop) && window.contains_rect(send));
        assert!(app.effort_anchor.unwrap().right() < stop.left() && stop.right() < send.left());
        assert_eq!(stop.center().y, send.center().y);
        if expanded {
            render(
                &mut app,
                vec![Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target,
                    data: None,
                })],
            );
        } else {
            render(&mut app, click(stop.center(), true));
            render(&mut app, click(stop.center(), false));
        }
        let (id, method, params) = peer.next().expect("interrupt from Stop");
        assert_eq!(method, "interrupt");
        assert_eq!(params, json!({"session_id":"work","mode":"now"}));
        peer.reply(
            id,
            &method,
            Ok(json!({"session_id":"work","delivery":"accepted"})),
        );
        app.receive(&ctx);
        let pending = render(&mut app, vec![]);
        assert_eq!(button(&pending, "Stopping…").unwrap().1, stop);
        assert!(app.stopping() && !app.ready_to_send());
        render(&mut app, click(stop.center(), true));
        render(&mut app, click(stop.center(), false));
        assert!(peer.next().is_none());
        peer.push(Notice::Frame(json!({
            "event":"turn_end","session":"work","turn_id":"t","reason":"interrupted"
        })));
        app.receive(&ctx);
        let idle = render(&mut app, vec![]);
        assert!(button(&idle, "Stop this turn").is_none());
        assert!(button(&idle, "Stopping…").is_none());
        let send_label = if expanded {
            "Ctrl + Enter to send"
        } else {
            "Send message   Enter"
        };
        assert_eq!(button(&idle, send_label).unwrap().1, send);
        assert_eq!(app.draft, draft);
        assert_eq!(app.attachments, files);
        assert!(app.ready_to_send());
        while let Some((_, method, _)) = peer.next() {
            assert_eq!(method, "library");
        }
        if !attachment {
            app.conversation.frame(&json!({
                "event":"turn_start","session":"work","turn_id":"next"
            }));
            let next = render(&mut app, vec![]);
            let (_, follow_up) = button(&next, "Send without stopping").unwrap();
            render(&mut app, click(follow_up.center(), true));
            render(&mut app, click(follow_up.center(), false));
            let (_, method, params) = peer.next().unwrap();
            assert_eq!(method, "queue");
            assert_eq!(params["text"], draft);
            assert!(peer.next().is_none());
        }
    }
}

#[test]
fn compact_attachment_queue_scrolls_between_agents_and_editor() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    fonts(&ctx);
    let (bridge, _peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = false;
    app.theme.apply(&ctx);
    app.session = "root".into();
    app.model = "fixture-model".into();
    app.draft = "Keep these notes.\nSave the originals too.".into();
    app.attachments.push(
        attachments::from_wire_json(
            None,
            &json!({"relative_path":"attachments-abcdef1234/1/notes.txt"}),
        )
        .unwrap(),
    );
    app.conversation.attach(&json!({
        "session":{"session_id":"root","running":true},
        "running":true,
        "replay":[
            {"event":"turn_start","session":"root","turn_id":"t1"},
            {"event":"subagent_spawn","session":"root","child_session_id":"child",
             "handle":"alpha","name":"Oak"}
        ],
        "queue":[
            {"qid":"first","text":"Recover me","state":"expired",
             "origin_session":"root","reason":"promote_failed"},
            {"qid":"second","text":"In progress","state":"injecting"},
            {"qid":"last","text":"Last item","state":"queued"}
        ]
    }));

    let render = |app: &mut Desktop, size: Vec2, events: Vec<Event>| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| {
                app.title_strip(ctx, size.x >= 840.);
                // Outer and inner margins of the actual workspace.
                CentralPanel::default()
                    .frame(Frame::NONE.inner_margin(Margin {
                        left: 28,
                        right: 28,
                        top: 14,
                        bottom: 24,
                    }))
                    .show(ctx, |ui| app.workspace(ui));
            },
        )
    };
    let bounds = |out: &FullOutput, label: &str| {
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let rect = tree.nodes.iter().find_map(|(_, node)| {
            node.label()
                .filter(|text| text.starts_with(label))
                .and_then(|_| node.bounds())
        });
        let r = rect.unwrap_or_else(|| panic!("missing {label}"));
        Rect::from_min_max(
            pos2(r.x0 as f32, r.y0 as f32),
            pos2(r.x1 as f32, r.y1 as f32),
        )
    };
    // At minimum size a short draft and all three queue rows fit together.
    // Check the paint clips: an allocated but clipped text row is unreadable.
    let out = render(&mut app, vec2(460., 530.), vec![]);
    let visible = |text: &str| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(line) if line.galley.text() == text => {
                    let r = Rect::from_min_size(line.pos, line.galley.size());
                    assert!(
                        s.clip_rect.contains_rect(r),
                        "{text}: {r:?} in {:?}",
                        s.clip_rect
                    );
                    Some(r)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {text}"))
    };
    let last = visible("Last item");
    let draft = visible(&app.draft);
    assert!(
        last.bottom() < draft.top() && draft.bottom() < bounds(&out, tr("Stop this turn")).top()
    );
    let heading = format!("{} (3)", tr("Follow-ups"));
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.label() == Some("Recover me") && node.description() == Some(heading.as_str())
    }));

    app.draft = "Keep this draft.\n".repeat(12);
    app.error = "Missing copy".into();
    for (size, expanded) in [
        (vec2(920., 810.), false),
        (vec2(460., 530.), true),
        (vec2(920., 530.), false),
        (vec2(460., 530.), false),
    ] {
        app.editor.expanded = expanded;
        let out = render(&mut app, size, vec![]);
        let restore = bounds(&out, tr("Restore draft"));
        let send = bounds(&out, tr("Send without stopping"));
        let stop = bounds(&out, tr("Stop this turn"));
        let card = |color, anchor: Rect| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Rect(r)
                        if r.fill == color
                            && r.rect.width() > 300.
                            && r.rect.intersect(s.clip_rect).contains(anchor.center()) =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing card around {anchor:?} at {size:?}"))
        };
        let queue = card(app.theme.container, restore);
        let editor = card(app.theme.paper, send);
        let notice = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill == app.theme.error_container && r.rect.width() > 300. => {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("error card");
        if !expanded {
            let agent = bounds(&out, "Oak,");
            assert!(
                agent.bottom() + 40. <= queue.top(),
                "{size:?}: agent {agent:?}, queue {queue:?}"
            );
        }
        assert!(queue.contains_rect(restore));
        assert!(queue.bottom() < editor.top() && editor.bottom() < notice.top());
        assert!(editor.contains_rect(bounds(&out, tr("Remove attachment"))));
        assert!(editor.contains_rect(send) && editor.contains_rect(stop));
        assert!(stop.right() < send.left());
        assert!(notice.bottom() <= size.y);
        if size.y == 810. {
            assert_eq!(queue.height(), 132.);
        }
        if size == vec2(460., 530.) && !expanded {
            let wheel = Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0., -200.),
                modifiers: Modifiers::NONE,
            };
            render(
                &mut app,
                size,
                vec![Event::PointerMoved(queue.center()), wheel],
            );
            for _ in 0..12 {
                render(&mut app, size, vec![]);
            }
            let out = render(&mut app, size, vec![]);
            assert!(queue.contains_rect(bounds(&out, tr("Remove queued message"))));
        }
    }
    assert_eq!(app.attachments.len(), 1);
    assert_eq!(app.draft, "Keep this draft.\n".repeat(12));
}

#[test]
fn synchronous_composer_height_and_symmetric_workspace_exits() {
    let ctx = Context::default();
    fonts(&ctx);
    let (bridge, _peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.online = true;
    app.theme.motion = true;
    app.session = "s1".into();
    app.model = "openai/gpt-5".into();
    app.conversation.attach(&json!({
        "session": {"session_id": "s1", "running": false},
        "running": false,
        "replay": [
            {"event": "turn_start", "session": "s1", "turn_id": "t1"},
            {"event": "user", "session": "s1", "turn_id": "t1", "text": "Hi"},
            {"event": "assistant", "session": "s1", "turn_id": "t1", "text": "Hello"},
            {"event": "turn_end", "session": "s1", "turn_id": "t1", "reason": "done"}
        ]
    }));

    let render = |app: &mut Desktop, time: f64, width: f32| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 680.))),
                time: Some(time),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| app.workspace(ui));
            },
        )
    };
    let composer_rect = |out: &egui::FullOutput, t: Theme| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill == t.paper => Some(r.rect),
                _ => None,
            })
            .expect("composer paper rect")
    };

    // 1. Synchronous composer height: switching to a multi-line draft computes exact height on frame 0.
    render(&mut app, 0.0, 920.);
    let empty_h = composer_rect(&render(&mut app, 0.016, 920.), app.theme).height();
    app.draft = "Long wrapped message to force multiple lines immediately on switch. ".repeat(6);
    let f0 = composer_rect(&render(&mut app, 0.032, 920.), app.theme).height();
    let f1 = composer_rect(&render(&mut app, 0.048, 920.), app.theme).height();
    assert!(
        f0 > empty_h + 40.,
        "expected immediate tall composer on frame 0, got {f0} vs {empty_h}"
    );
    assert!(
        (f0 - f1).abs() < 1.0,
        "zero 1-frame jump between frame 0 ({f0}) and frame 1 ({f1})"
    );
    app.draft.clear();

    // 2. Error banner symmetric exit: stays mounted & fades out after clearing.
    app.error = "Temporary network error".into();
    for step in 0..20 {
        render(&mut app, 0.1 + step as f64 * 0.016, 920.);
    }
    app.error.clear();
    let exiting_err = render(&mut app, 0.45, 920.);
    assert!(exiting_err.shapes.iter().any(|s| matches!(
        &s.shape,
        Shape::Text(txt) if txt.galley.job.text == "Temporary network error"
    )));
    let mut done_err = exiting_err;
    for step in 0..30 {
        done_err = render(&mut app, 0.466 + step as f64 * 0.016, 920.);
    }
    assert!(!done_err.shapes.iter().any(|s| matches!(
        &s.shape,
        Shape::Text(txt) if txt.galley.job.text == "Temporary network error"
    )));

    // 3. Expanded composer animates smoothly between inline and expanded widths/heights.
    let inline_w = composer_rect(&render(&mut app, 1.0, 920.), app.theme).width();
    app.editor.toggle();
    let _seed = render(&mut app, 1.016, 920.);
    let mid_expand_w = composer_rect(&render(&mut app, 1.05, 920.), app.theme).width();
    assert!(
        mid_expand_w > inline_w && mid_expand_w < 910.,
        "expected intermediate expanded width, got {mid_expand_w} (inline={inline_w})"
    );
}
