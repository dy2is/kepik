//! A single right-anchored control. Only its visible part occupies the footer.

use super::*;
use crate::design::{motion, motion::Spring, shape, type_scale, Interaction};

#[cfg(test)]
#[path = "selector_tests.rs"]
mod tests;

const HEIGHT: f32 = 32.;
const INSET: f32 = 3.;
const FOLD: f32 = 26.;
const GAP: f32 = 2.;
const ICON: f32 = 20.;
const ADMIN: usize = PermissionMode::ALL.len();

/// Windows elevation is a local action, never another permission on the wire.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Admin {
    Hidden,
    Available,
    OnSend,
    Active,
}

impl Admin {
    fn status(app: &Desktop) -> Self {
        if app.admin_active() {
            Self::Active
        } else if app.admin_selected() {
            Self::OnSend
        } else if app.admin_available() {
            Self::Available
        } else {
            Self::Hidden
        }
    }

    fn count(self) -> usize {
        ADMIN + usize::from(self != Admin::Hidden)
    }

    fn current(self, mode: PermissionMode) -> usize {
        match self {
            Self::OnSend | Self::Active => ADMIN,
            _ => mode.index(),
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Active => tr("Windows administrator access is active for this chat"),
            Self::OnSend => tr("Admin on send"),
            _ => tr("Request Windows administrator access for this chat"),
        }
    }
}

#[derive(Clone, Copy)]
struct Expanded {
    id: Id,
    origin: Option<Pos2>,
    track: Rect,
    revealed: bool,
}

fn expanded(ctx: &Context) -> Option<Expanded> {
    let key = ctx.viewport_id().0;
    ctx.data(|d| d.get_temp::<Expanded>(key))
}

fn close(ctx: &Context) {
    let key = ctx.viewport_id().0;
    ctx.data_mut(|d| d.remove::<Expanded>(key));
}

/// Handle Escape before the expanded draft editor can claim the same key.
pub(crate) fn dismiss_selector(ctx: &Context) -> bool {
    if let Some(open) = expanded(ctx) {
        if ctx.read_response(open.id).is_some()
            && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            close(ctx);
            ctx.memory_mut(|m| m.request_focus(open.id));
            return true;
        }
    }
    false
}

fn activated(r: &Response) -> bool {
    r.clicked()
        && r.interact_pointer_pos()
            .is_none_or(|pos| r.interact_rect.contains(pos))
        && !r.ctx.input(|input| {
            input.events.iter().any(|e| {
                matches!(
                    e,
                    Event::Key {
                        key: Key::Space | Key::Enter,
                        pressed: true,
                        repeat: true,
                        ..
                    }
                )
            })
        })
}

impl Desktop {
    /// The banner can be dismissed independently of the unconfirmed grant.
    pub(crate) fn access_unconfirmed(&self) -> bool {
        self.online
            && (!self.permissions.error.is_empty() || self.default_access_unconfirmed())
            && self.permissions.pending.is_none()
            && self.global_permissions_pending.is_none()
    }

    fn permission_description(&self, mode: PermissionMode) -> &'static str {
        if self.project.is_none() {
            tr("No folder attached. File access and commands are off.")
        } else if self.text_only_connection() {
            tr("This connection cannot use file tools or run commands.")
        } else if self.prefs.effective_access() == crate::preferences::AccessLevel::ReadOnly {
            crate::preferences::AccessLevel::ReadOnly.description()
        } else if self.permissions.pending.is_some() && self.permissions.mode == mode {
            tr("Checking access with Kepik…")
        } else {
            mode.description()
        }
    }

    // Read last frame's hit targets before painting this frame's transition.
    // The opening gesture cannot activate a newly revealed choice.
    fn permission_input(&mut self, ui: &Ui, id: Id) -> Option<Expanded> {
        let ctx = ui.ctx();
        if !ui.is_enabled()
            || self.panel.is_some()
            || self.preview_attachment.is_some()
            || self.elevation.blocking()
            || dismiss_selector(ctx)
        {
            return None;
        }
        let toggle = ctx.read_response(id)?;
        let admin = Admin::status(self);
        let current = admin.current(self.permissions.mode);
        let Some(rail) = expanded(ctx).filter(|o| o.id == id) else {
            if !activated(&toggle) {
                return None;
            }
            if toggle.has_focus() {
                ctx.memory_mut(|m| m.request_focus(id.with(current)));
            }
            return Some(Expanded {
                id,
                origin: toggle.interact_pointer_pos(),
                track: toggle.rect,
                revealed: false,
            });
        };
        let outside = ctx.input(|i| {
            !i.focused
                || (i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|p| !rail.track.contains(p)))
        });
        if outside || activated(&toggle) {
            return None;
        }
        for i in 0..admin.count() {
            let Some(r) = ctx.read_response(id.with(i)) else {
                continue;
            };
            if !activated(&r)
                || (!rail.revealed && r.interact_pointer_pos().is_some() && i != current)
            {
                continue;
            }
            // A second click on the original label must not pick the option
            // now occupying that spot, even with motion off.
            if (r.double_clicked() || r.triple_clicked())
                && rail
                    .origin
                    .zip(r.interact_pointer_pos())
                    .is_some_and(|(a, b)| a.distance(b) < 6.)
            {
                return None;
            }
            if r.has_focus() {
                ctx.memory_mut(|m| m.request_focus(id));
            }
            if let Some(&mode) = PermissionMode::ALL.get(i) {
                if current == ADMIN {
                    self.leave_admin(mode, ctx);
                } else if current != i || self.access_unconfirmed() {
                    self.set_session_permission_mode(mode);
                }
            } else if admin == Admin::Available {
                self.select_admin(ctx);
            }
            // Any choice, Admin included, retries the refused default. The
            // footer then shows the check and its result.
            if self.default_access_refused() && !self.elevation.blocking() {
                self.sync_global_permissions();
            }
            return None;
        }
        Some(rail)
    }

    pub(crate) fn permission_selector(&mut self, ui: &mut Ui, compact: bool) -> Rect {
        let ctx = ui.ctx();
        // Two unsent drafts can share a project and an empty session ID.
        let draft_id = if self.session.is_empty() {
            &self.scratch
        } else {
            &self.session
        };
        let id = ui.id().with(("permission-slider", draft_id, &self.project));
        let open = self.permission_input(ui, id);
        let admin = Admin::status(self);
        let current = admin.current(self.permissions.mode);
        let t = self.theme;
        let k = Spring::FastSpatial
            .sample(ctx, id.with("open"), open.is_some(), t.motion)
            .clamp(0., 1.);
        let position =
            Spring::FastSpatial.sample_value(ctx, id.with("pos"), current as f32, t.motion);
        let unconfirmed = self.access_unconfirmed();
        let rail = Rail::layout(
            ui,
            compact,
            admin,
            current,
            k,
            unconfirmed && open.is_none(),
        );
        if let Some(mut state) = open {
            state.track = rail.track;
            state.revealed = k >= 0.94;
            let key = ui.ctx().viewport_id().0;
            ui.data_mut(|d| d.insert_temp(key, state));
            // Catch the dismissal press before it can activate Send, a model
            // picker or an approval behind the inline control.
            let clip = ui.clip_rect();
            let screen = ui.ctx().screen_rect();
            ui.set_clip_rect(screen);
            ui.interact(screen, id.with("dismiss"), Sense::CLICK | Sense::DRAG);
            ui.set_clip_rect(clip);
        } else {
            close(ui.ctx());
        }

        let tip = |i: usize| match PermissionMode::ALL.get(i) {
            Some(&mode) => self.permission_description(mode).to_owned(),
            None => {
                let scope = if self.project.is_none() || self.text_only_connection() {
                    self.permission_description(self.permissions.mode)
                } else {
                    tr(crate::elevation::ADMIN_COMMANDS)
                };
                format!("{}\n{scope}", admin.description())
            }
        };
        let expanded = open.is_some();
        let toggle = ui.interact(
            if expanded { rail.fold } else { rail.collapsed },
            id,
            Sense::click(),
        );
        let action = if expanded {
            tr("Collapse permissions")
        } else {
            tr("Change permissions")
        };
        let label = if expanded {
            action.to_owned()
        } else {
            format!("{action} · {}", rail.labels[current])
        };
        let description = if unconfirmed {
            tr("Choose an access mode again before sending.").to_owned()
        } else {
            tip(current)
        };
        toggle.widget_info(|| WidgetInfo::labeled(WidgetType::Button, toggle.enabled(), &label));
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_expanded(expanded);
            node.set_description(description.clone());
        });
        let toggle = toggle
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if expanded {
                action.to_owned()
            } else {
                format!("{action}\n{description}")
            });
        let mut responses = Vec::new();
        if expanded {
            for i in 0..rail.count {
                let rect = rail.cells[i].expand2(vec2(0., INSET));
                let response = ui.interact(rect, id.with(i), Sense::click());
                response.widget_info(|| {
                    if let Some(&mode) = PermissionMode::ALL.get(i) {
                        WidgetInfo::selected(
                            WidgetType::RadioButton,
                            response.enabled(),
                            current == i && !unconfirmed,
                            mode.label(),
                        )
                    } else {
                        WidgetInfo::selected(
                            WidgetType::Button,
                            response.enabled(),
                            current == i,
                            rail.labels[i],
                        )
                    }
                });
                ui.ctx()
                    .accesskit_node_builder(response.id, |node| node.set_description(tip(i)));
                responses.push(
                    response
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(tip(i)),
                );
            }
        }
        rail.paint(t, position, &toggle, &responses, unconfirmed);
        rail.track
    }
}

struct Rail {
    painter: Painter,
    current: usize,
    k: f32,
    track: Rect,
    collapsed: Rect,
    fold: Rect,
    cells: [Rect; 4],
    labels: [&'static str; 4],
    icons: [&'static str; 4],
    count: usize,
}

impl Rail {
    fn layout(
        ui: &mut Ui,
        compact: bool,
        admin: Admin,
        current: usize,
        k: f32,
        retry: bool,
    ) -> Self {
        let count = admin.count();
        let [ask, auto, full] = PermissionMode::ALL;
        let mut labels = [
            ask.label(),
            auto.label(),
            if compact {
                full.short_label()
            } else {
                full.label()
            },
            if admin == Admin::OnSend {
                tr("Admin on send")
            } else {
                tr("Admin")
            },
        ];
        let mut icons = [
            ask.icon(),
            auto.icon(),
            full.icon(),
            if admin == Admin::OnSend {
                ic::HOURGLASS_SIMPLE
            } else {
                ic::LOCK
            },
        ];
        let available = ui.available_width();
        let fixed = 2. * INSET + FOLD + GAP * count as f32;
        let font = type_scale::emphasized(type_scale::label_medium());
        let measure = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.into(), font.clone(), Color32::WHITE)
                .size()
                .x
                .ceil()
        };
        let mut widths =
            labels.map(|label| measure(label) + ICON + if compact { 14. } else { 20. });
        if widths[..count].iter().sum::<f32>() + fixed > available {
            labels[2] = full.short_label();
            icons[..ADMIN].fill("");
            widths = labels.map(measure);
            widths[ADMIN] += ICON;
            // Trade padding before abbreviating a translated authority label.
            let room = available - fixed - widths[..count].iter().sum::<f32>();
            let pad = (room / count as f32).clamp(0., 14.).floor();
            for width in &mut widths[..count] {
                *width += pad;
            }
        }
        let w = (widths[..count].iter().sum::<f32>() + fixed).min(available);
        if widths[..count].iter().sum::<f32>() + fixed > w {
            let slot = (w - fixed - if count > ADMIN { ICON } else { 0. }) / count as f32;
            for (i, width) in widths.iter_mut().enumerate().take(count) {
                *width = slot.max(1.) + if i == ADMIN { ICON } else { 0. };
            }
        }

        // The folded choice can use the space its neighbors have released.
        // In particular, keep “Admin on send” distinct from an active grant.
        if retry && current != ADMIN {
            labels[current] = tr("Check access");
            icons[current] = ic::WARNING_CIRCLE;
        }
        let icon = if icons[current].is_empty() { 0. } else { ICON };
        let folded_width = widths[current]
            .max(measure(labels[current]) + icon + 8.)
            .min((w - 2. * INSET - FOLD - GAP).max(1.));

        // Reserve one immutable slot, then reveal its contents from the right.
        let (bounds, _) = ui.allocate_exact_size(vec2(w, HEIGHT), Sense::hover());
        let fold = Rect::from_min_size(
            bounds.right_top() - vec2(FOLD + INSET, 0.),
            vec2(FOLD + INSET, HEIGHT),
        );
        let collapsed = Rect::from_min_max(
            pos2(fold.left() - GAP - folded_width - INSET, bounds.top()),
            bounds.max,
        );
        let mut cells = [Rect::NOTHING; 4];
        let mut x = fold.left() - GAP;
        for i in (0..count).rev() {
            let width = if i == current {
                lerp(folded_width..=widths[i], k)
            } else {
                widths[i] * k
            };
            cells[i] = Rect::from_min_size(
                pos2(x - width, bounds.top() + INSET),
                vec2(width, HEIGHT - INSET * 2.),
            );
            x -= width + GAP * k;
        }
        let track = Rect::from_min_max(pos2(cells[0].left() - INSET, bounds.top()), bounds.max);
        Self {
            painter: ui.painter().clone(),
            current,
            k,
            track,
            collapsed,
            fold,
            cells,
            labels,
            icons,
            count,
        }
    }

    fn paint(
        &self,
        t: Theme,
        position: f32,
        toggle: &Response,
        responses: &[Response],
        unconfirmed: bool,
    ) {
        let p = &self.painter;
        let current = self.current;
        let k = self.k;
        let radius = CornerRadius::same(shape::full(HEIGHT));
        p.rect(
            self.track,
            radius,
            t.container,
            Stroke::new(1_f32, t.control_outline.gamma_multiply(0.35)),
            StrokeKind::Inside,
        );
        let (fill, selected) = match current {
            _ if unconfirmed => (t.error_container, t.on_error_container),
            ADMIN => (t.primary_container, t.on_primary_container),
            i if i == PermissionMode::FullAccess.index() => {
                (t.tertiary_container, t.on_tertiary_container)
            }
            _ => (t.accent, t.on_accent),
        };
        let pill = sliding_pill_rect(
            &self.cells[..self.count],
            lerp(current as f32..=position, k),
        );
        p.rect_filled(pill, radius, fill);
        for i in 0..self.count {
            let cell = self.cells[i];
            if cell.width() < 1. {
                continue;
            }
            let ink = if pill.contains(cell.center()) {
                selected
            } else {
                t.text
            };
            if let Some(response) = responses.get(i) {
                Interaction::sample(response, t).paint(p, cell, radius, ink, ink);
            }
            let opacity = if current == i {
                1.
            } else {
                ((k - 0.65) / 0.35).clamp(0., 1.)
            };
            if opacity == 0. {
                continue;
            }
            let ink = ink.gamma_multiply(opacity);
            let font = if i == current {
                type_scale::emphasized(type_scale::label_medium())
            } else {
                type_scale::label_medium()
            };
            let icon = if self.icons[i].is_empty() { 0. } else { ICON };
            let label = design::elide(
                p,
                self.labels[i],
                font.clone(),
                (cell.width() - icon - 4.).max(0.),
            );
            let text = p.layout_no_wrap(label, font, ink);
            let x = cell.center().x - (text.size().x + icon) * 0.5;
            let painter = p.with_clip_rect(cell);
            if icon > 0. {
                painter.text(
                    pos2(x + 8., cell.center().y),
                    Align2::CENTER_CENTER,
                    self.icons[i],
                    if current == i {
                        design::filled_symbol(16.)
                    } else {
                        design::symbol(16.)
                    },
                    ink,
                );
            }
            painter.galley(
                pos2(x + icon, cell.center().y - text.size().y * 0.5),
                text,
                ink,
            );
        }
        let state = Interaction::sample(toggle, t);
        state.paint(p, toggle.rect, radius, t.text, t.primary);
        motion::chevron(p, self.fold.center() - vec2(1., 0.), 2. * (1. - k), t.text);
    }
}
