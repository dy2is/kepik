use super::*;
use crate::design::icons as ic;
use design::{control, icon_button, motion::Spring, shape, type_scale, Interaction, Kind};
use std::sync::Arc;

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
    if selected {
        let marker = Rect::from_center_size(
            rect.left_center() + vec2(9., 0.),
            vec2(4., lerp(6.0..=rect.height() * 0.52, shape)),
        );
        painter.rect_filled(marker, 2, t.on_accent);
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
        if self.threads.inspecting() {
            self.thread_view(ui);
            return;
        }
        let t = self.theme;
        let mut rect = ui.max_rect();
        if !self.editor.expanded
            && self.conversation.busy()
            && (0..self.conversation.agents().len()).any(|n| self.conversation.active(n))
        {
            let header = Rect::from_min_size(rect.min, vec2(rect.width(), 54.));
            area(ui, "active_agents", header, |ui| self.active_agents(ui));
            rect.min.y = header.bottom();
        }
        self.follow_up_bar(ui, &mut rect);
        let w = rect.width();
        let narrow = w < 605.;
        let expanded = self.editor.expanded;
        let welcome = !expanded && self.conversation.is_empty();
        let top = rect.top();
        let cw = if expanded {
            w - 10.
        } else {
            (w - 10.).min(792.)
        };
        let cx = rect.center().x;
        let needs_review = self.online && self.review.is_some() && self.conversation.blocked();
        let error_h = if self.error.is_empty() && !needs_review {
            0.
        } else {
            56.
        };
        let bottom = rect.bottom() - error_h;
        let mut note = self
            .pending_override
            .as_ref()
            .map(|_| NoteHeader::new(ui.painter(), t, cw));
        let reserve = if expanded {
            0.
        } else {
            note.as_ref().map_or(0., NoteHeader::height)
        };
        let docked_h =
            self.editor
                .height(bottom - top - reserve, false, narrow, self.draft.is_empty());
        let welcome_h = self
            .editor
            .height(bottom - top, true, narrow, self.draft.is_empty());
        // An offline notice and an undo action can coexist, even at the
        // minimum window size. The editor always owns its full action row.
        let banner_h = (bottom - top - welcome_h - 8.).clamp(0., if narrow { 116. } else { 164. });
        let start = top + banner_h + ((bottom - top - banner_h - welcome_h - 35.) * 0.42).max(0.);
        // Move top and height together so the action row never jumps up on
        // the first frame after sending. Keep the editor at its full width.
        let animate = t.motion && !expanded && note.is_none() && error_h == 0.;
        let dock = dock_position(
            ui.ctx(),
            self.conversation.is_empty(),
            animate,
            vec2(start, welcome_h),
            vec2(bottom - docked_h - 6., docked_h),
        );
        let (intro, reading) = reading_opacity(
            ui.ctx(),
            ui.id().with(("reading", self.project.as_deref())),
            self.conversation.is_empty(),
            animate,
        );
        if !expanded && intro > 0. {
            let y = if welcome { dock.x } else { start };
            let banner = Rect::from_min_size(pos2(cx - cw * 0.5, y - banner_h), vec2(cw, banner_h));
            self.welcome(ui, banner, narrow, welcome);
            // Fade the completed illustration as a unit. Reducing the opacity
            // of each primitive would expose the quills through the face.
            if intro < 1. {
                ui.painter().rect_filled(
                    banner.expand(2.),
                    0,
                    t.surface.gamma_multiply(1. - intro),
                );
            }
        }
        let edit_h = dock.y;
        let edit_y = if expanded {
            top + 6.
        } else if welcome {
            dock.x
        } else {
            let y = dock.x;
            let history =
                Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), y - reserve - 8.));
            area(ui, "transcript", history, |ui| {
                let opacity = ui.opacity() * reading;
                if reading < 0.5 {
                    ui.disable();
                }
                ui.set_opacity(opacity);
                let available = self.online
                    && !self.locked()
                    && self.panel.is_none()
                    && !self.override_indeterminate_block;
                if let Some(action) = self.conversation.show(ui, &t, available) {
                    match action {
                        crate::conversation::MessageAction::OpenAgent(n) => {
                            self.open_agent(n, true)
                        }
                        crate::conversation::MessageAction::Branch(branch) => self.branch(branch),
                        crate::conversation::MessageAction::OverrideRefusal { turn } => {
                            self.override_refusal(turn)
                        }
                        crate::conversation::MessageAction::OverrideWithNote { turn } => {
                            self.arm_override_note(turn);
                            if self.pending_override.is_some() {
                                note = Some(NoteHeader::new(ui.painter(), t, cw));
                                ui.ctx().request_repaint();
                            }
                        }
                        crate::conversation::MessageAction::ApproveGate { gate_id } => {
                            self.respond_approval(&gate_id, "allow");
                        }
                        crate::conversation::MessageAction::ApproveSimilarGate { gate_id } => {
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
                    }
                }
            });
            y
        };
        if self.pending_override.is_none() {
            note = None;
        }
        let mut edit = Rect::from_min_size(pos2(cx - cw / 2., edit_y), vec2(cw, edit_h));
        if !expanded {
            edit.min.y -= note.as_ref().map_or(0., NoteHeader::height);
        }
        self.composer(ui, edit, note);
        if self.prefs.show_path
            && self.explicit_project().is_some()
            && welcome
            && edit.bottom() + 30. < bottom
        {
            let path = middle_elide(
                ui.painter(),
                &self
                    .project
                    .as_deref()
                    .map(scope::display_path)
                    .unwrap_or_default(),
                type_scale::body_medium(),
                cw - 42.,
            );
            ui.painter().text(
                pos2(edit.left() + 20., edit.bottom() + 22.),
                Align2::LEFT_CENTER,
                path,
                type_scale::body_medium(),
                t.muted,
            );
        }
        if needs_review && self.error.is_empty() {
            let bounds = Rect::from_min_max(
                pos2(edit.left(), bottom + 3.),
                pos2(edit.right(), rect.bottom()),
            );
            area(ui, "review_notice", bounds, |ui| {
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
        } else if !self.error.is_empty() {
            let bounds = Rect::from_min_max(
                pos2(edit.left(), bottom + 3.),
                pos2(edit.right(), rect.bottom()),
            );
            area(ui, "notice", bounds, |ui| {
                ui.horizontal_centered(|ui| {
                    let action = if self.offline {
                        tr("Reconnect")
                    } else if self.override_indeterminate_block {
                        tr("Reload")
                    } else {
                        tr("Dismiss")
                    };
                    let compact = cw < 376. && !self.override_indeterminate_block;
                    let button_w = if compact {
                        48.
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
                            + 38.
                    };
                    let width = (cw - button_w - 16.).max(1.);
                    let mut job = egui::text::LayoutJob::simple(
                        self.error.chars().take(360).collect(),
                        type_scale::body_medium(),
                        t.error,
                        width,
                    );
                    job.wrap.max_rows = 2;
                    let text = ui.painter().layout_job(job);
                    let (rect, message) =
                        ui.allocate_exact_size(vec2(width, text.size().y), Sense::hover());
                    message
                        .widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &self.error));
                    message.on_hover_text(&self.error);
                    ui.painter().galley(rect.min, text, t.error);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let button = if compact {
                            let glyph = if self.offline {
                                ic::ARROW_CLOCKWISE
                            } else {
                                ic::X
                            };
                            icon_button(ui, t, glyph, action, Kind::Soft, Vec2::splat(48.))
                        } else {
                            control(ui, t, "", action, Kind::Soft, vec2(button_w, 44.))
                        };
                        if button.clicked() {
                            if self.offline {
                                let next = Bridge::open(
                                    self.project.clone(),
                                    ui.ctx().clone(),
                                    self.launch_prefs(),
                                );
                                std::mem::replace(&mut self.bridge, next).retire();
                                self.offline = false;
                            } else if self.override_indeterminate_block {
                                self.attach(&self.session.clone());
                                return;
                            }
                            self.error.clear();
                        }
                    });
                });
            });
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

    fn folder_button(&mut self, ui: &mut Ui, configured: bool) {
        let t = self.theme;
        let label = tr("Attach files or folders");
        let reserve =
            if configured { 196. } else { 220. } + if self.has_effort() { 54. } else { 0. };
        let width = (ui.available_width() - reserve).clamp(48., 196.);
        let action = ui
            .add_enabled_ui(self.can_navigate(), |ui| {
                if self.explicit_project().is_some() && width >= 110. {
                    let name = middle_elide(
                        ui.painter(),
                        self.project_name(),
                        type_scale::label_large(),
                        width - 50.,
                    );
                    let r = control(ui, t, ic::PLUS, &name, Kind::Tonal, vec2(width, 48.));
                    ui.ctx()
                        .accesskit_node_builder(r.id, |node| node.set_label(label));
                    r.on_hover_text(label)
                } else {
                    icon_button(ui, t, ic::PLUS, label, Kind::Tonal, Vec2::splat(48.))
                }
            })
            .inner;
        if action.clicked() {
            self.panel = Some(Panel::Folder);
        }
    }

    fn composer(&mut self, ui: &mut Ui, r: Rect, note: Option<NoteHeader>) {
        let t = self.theme;
        let busy = self.conversation.busy();
        let draft_id = if self.session.is_empty() {
            &self.scratch
        } else {
            &self.session
        };
        let id = Id::new(("prompt", draft_id));
        let focused = ui.memory(|m| m.has_focus(id));
        let active = (focused || self.focus) && self.panel.is_none();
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
        let stroke = Stroke::new(
            1. + color,
            t.control_outline.lerp_to_gamma(t.primary, color),
        );
        ui.painter()
            .rect_filled(r.translate(vec2(0., 2. + lift * 2.)), radius, t.high);
        ui.painter()
            .rect(r, radius, t.paper, stroke, StrokeKind::Inside);

        let header = note.as_ref().map_or(0., NoteHeader::height);
        if note.is_some_and(|notice| notice.show(ui, t, r)) {
            self.pending_override = None;
            self.focus = true;
            ui.ctx().request_repaint();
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
        let mut text = Rect::from_min_max(r.min + vec2(21., 15. + header), r.max - vec2(55., 61.));
        if self.editor.expanded && text.width() > 900. {
            text.set_width(900.);
            text.set_center(pos2(r.center().x, text.center().y));
        }
        let mut send = false;
        area(ui, "input", text, |ui| {
            if focused && active && keys.consume_send(ui.ctx()) {
                send = true;
            }
            ui.add_enabled_ui(
                self.scope.pending.is_none()
                    && self.edit_draft.is_none()
                    && self.submitting.is_none()
                    && !self.send_on_attach,
                |ui| {
                    ScrollArea::vertical()
                        .max_height(text.height())
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let hint = if text.width() < 450. {
                                tr("Message…")
                            } else if busy {
                                tr("Add instructions without stopping…")
                            } else {
                                tr("Message Kepik…")
                            };
                            let response =
                                self.editor
                                    .edit(ui, id, &mut self.draft, keys.ctrl_enter, hint);
                            ui.ctx().accesskit_node_builder(id, |node| {
                                node.set_label(tr("Message Kepik"))
                            });
                            if self.focus && active && ui.is_enabled() {
                                // egui remembers the modal layer from the preceding pass.
                                // Queue focus now so the first keystroke reaches the editor.
                                response.request_focus();
                                self.focus = false;
                            }
                        });
                },
            );
        });
        let bottom = Rect::from_min_max(
            pos2(r.left() + 14., r.bottom() - 58.),
            r.max - vec2(10., 10.),
        );
        area(ui, "actions", bottom, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                let configured = !self.model.is_empty() || self.default_model().is_some();
                self.folder_button(ui, configured);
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
                                + 68.;
                            let size = vec2(width.min(ui.available_width()), 48.);
                            let glyph = if size.x < width - 18. {
                                ""
                            } else {
                                ic::PLUGS_CONNECTED
                            };
                            if control(ui, t, glyph, title, Kind::Primary, size)
                                .on_hover_text(self.prefs.keys.label(keys::Action::Models))
                                .clicked()
                            {
                                self.start_picker();
                            }
                        });
                    });
                    return;
                }
                ui.add_enabled_ui(can_choose, |ui| {
                    let compact = room < 560.;
                    let has_perms = self.project.is_some();
                    let perm_reserve = if has_perms {
                        if compact {
                            154.
                        } else {
                            214.
                        }
                    } else {
                        0.
                    };
                    let reserve = perm_reserve
                        + if self.has_effort() {
                            if compact {
                                54.
                            } else {
                                132.
                            }
                        } else {
                            0.
                        };
                    self.model_button(
                        ui,
                        (room - if busy { 114. } else { 60. } - reserve).clamp(96., 246.),
                    );
                    if self.has_effort() {
                        self.effort_button(ui, compact);
                    }
                    if has_perms {
                        self.permission_selector(ui, compact);
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if busy {
                        ui.add_enabled_ui(!self.stopping && self.online, |ui| {
                            let tip = if self.stopping {
                                tr("Stopping…")
                            } else {
                                tr("Stop this turn")
                            };
                            if icon_button(ui, t, ic::STOP, tip, Kind::Stop, Vec2::splat(48.))
                                .clicked()
                            {
                                self.stop();
                            }
                        });
                    }
                    {
                        let ready = self.ready_to_send();
                        ui.add_enabled_ui(ready, |ui| {
                            let play = self.play_target().is_some();
                            let tip = if play {
                                tr("Resume this turn")
                            } else if busy {
                                tr("Send without stopping")
                            } else if keys.ctrl_enter {
                                tr("Ctrl + Enter to send")
                            } else {
                                tr("Send message   Enter")
                            };
                            if icon_button(
                                ui,
                                t,
                                if play { "▶" } else { ic::ARROW_UP },
                                tip,
                                Kind::Primary,
                                Vec2::splat(48.),
                            )
                            .clicked()
                            {
                                send = true;
                            }
                        });
                    }
                    let hint = if self.stopping {
                        tr("Stopping…")
                    } else if busy
                        || !self.online
                        || self.conversation.blocked()
                        || self.override_indeterminate_block
                    {
                        return;
                    } else if self.locked() {
                        tr("Waiting for Kepik…")
                    } else if self.play_target().is_some() {
                        tr("Resume this turn")
                    } else if !self.prefs.hints {
                        return;
                    } else if keys.ctrl_enter {
                        tr("Ctrl + Enter to send")
                    } else {
                        tr("Shift + Enter for a new line")
                    };
                    let font = FontId::proportional(12.5);
                    let width = ui
                        .painter()
                        .layout_no_wrap(hint.into(), font.clone(), t.muted)
                        .size()
                        .x;
                    if ui.available_width() >= width + 16. {
                        ui.label(RichText::new(hint).font(font).color(t.muted));
                    }
                });
            });
        });
        if toggle_clicked {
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
            .filter(|r| r.fill == theme.on_accent)
            .map(|r| r.rect.height())
            .next();
        (fill, marker)
    };
    assert_eq!(render(0., false, true).1, None);
    let first = render(0.10, true, true).1.unwrap();
    let moving = render(0.14, true, true).1.unwrap();
    let (fill, settled) = render(0.15, true, false);
    assert!(fill && first < moving && moving < settled.unwrap());
    assert_eq!(render(0.16, false, false), (false, None));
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
