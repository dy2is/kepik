use super::*;
use crate::design::icons as ic;
use design::{control, icon, Kind};

mod outgoing;
pub(super) use outgoing::Outgoing;

mod accounts;
mod custom;
pub(super) use custom::{CatalogWatch, ProviderDraft};

#[cfg(test)]
mod key_entry;

thread_local! {
    static LAST_VIEW_WIDTH: std::cell::Cell<f32> = const { std::cell::Cell::new(0.) };
}

const KEY_FIELD: &str = "settings-api-key";

pub(super) fn clear_key_field(ctx: &Context) {
    // Removing the backing string alone leaves the undo history in egui.
    ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(Id::new(KEY_FIELD)));
}

fn begin_entry(ctx: &Context, secret: bool) -> bool {
    let opening = ctx
        .data_mut(|d| d.remove_temp::<bool>(Id::new("account-entry-focus")))
        .is_some();
    if opening && secret {
        // Reset before constructing the field, including after an interruption.
        clear_key_field(ctx);
    }
    opening
}

fn account_field(
    ui: &mut Ui,
    t: Theme,
    id: Id,
    caption: &str,
    text: &mut String,
    hint: &str,
    secret: bool,
) -> Response {
    let label = ui.add(
        Label::new(
            RichText::new(caption)
                .font(design::type_scale::label_large())
                .color(t.primary),
        )
        .sense(Sense::click()),
    );
    let width = ui.available_width();
    let response = ui
        .add(
            TextEdit::singleline(text)
                .id(id)
                .hint_text(RichText::new(hint).color(t.muted))
                .password(secret)
                .frame(false)
                .vertical_align(Align::Center)
                .margin(Margin::symmetric(16, 0))
                .font(design::type_scale::body_large())
                .min_size(vec2(width, 48.))
                .desired_width((width - 32.).max(1.)),
        )
        .labelled_by(label.id);
    if label.clicked() {
        response.request_focus();
    }
    let stroke = if response.has_focus() {
        Stroke::new(2_f32, t.primary)
    } else if response.hovered() {
        Stroke::new(1_f32, t.text)
    } else {
        Stroke::new(1_f32, t.control_outline)
    };
    ui.painter()
        .rect_stroke(response.rect, design::shape::XS, stroke, StrokeKind::Inside);
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response
}

pub(super) fn group(ui: &mut Ui, t: Theme, f: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(t.container)
        .inner_margin(Margin::symmetric(16, 12))
        .corner_radius(design::shape::LARGE_PLUS)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            f(ui);
        });
}
pub(super) fn subtitle(ui: &mut Ui, t: Theme, text: &str) {
    ui.add(
        Label::new(
            RichText::new(text)
                .font(design::type_scale::body_medium())
                .color(t.muted),
        )
        .wrap(),
    );
}
pub(super) fn action(ui: &mut Ui, t: Theme, icon: &str, label: &str) -> bool {
    control(
        ui,
        t,
        icon,
        label,
        Kind::Plain,
        vec2(ui.available_width(), 48.),
    )
    .clicked()
}

pub(super) fn destructive_button(ui: &mut Ui, t: Theme, label: &str, size: Vec2) -> Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), label));
    let state = design::Interaction::sample(&r, t);
    let radius = design::shape::button(Kind::Primary, size.y, state.press);
    let (fill, ink) = if r.enabled() {
        (t.error, t.on_error)
    } else {
        (t.high, t.muted)
    };
    let p = ui.painter();
    p.rect_filled(rect, radius, fill);
    state.paint(p, rect, radius, ink, ink);
    let font = design::type_scale::emphasized(design::type_scale::label_large());
    let text = design::elide(p, label, font.clone(), (size.x - 16.).max(0.));
    p.text(rect.center(), Align2::CENTER_CENTER, text, font, ink);
    r.on_hover_cursor(CursorIcon::PointingHand)
}

pub(super) fn button_width(ui: &Ui, label: &str, min_w: f32) -> f32 {
    let font = design::type_scale::emphasized(design::type_scale::label_large());
    let w = ui
        .painter()
        .layout_no_wrap(label.into(), font, Color32::WHITE)
        .size()
        .x
        .ceil();
    (w + 40.).max(min_w)
}

fn is_settings_section(panel: Panel) -> bool {
    matches!(
        panel,
        Panel::Settings
            | Panel::Display
            | Panel::Chat
            | Panel::Project
            | Panel::Keys
            | Panel::Accounts
            | Panel::Updates
    )
}

// The header stays put on page changes. Rapid backtracking should not pulse.
#[derive(Clone, Copy)]
struct PageChange {
    page: Id,
    depth: u8,
    start: Option<(f64, f32)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct PageMotion {
    alpha: f32,
    shift: f32,
}

impl PageMotion {
    const STILL: Self = Self {
        alpha: 1.,
        shift: 0.,
    };

    fn body(self, ui: &mut Ui, show: impl FnOnce(&mut Ui)) {
        // Move paint and hit targets together. Measure the unshifted bounds so
        // the dialog does not expand or drift relative to its center anchor.
        let delta = vec2(self.shift, 0.);
        let bounds = ui.available_rect_before_wrap().translate(delta);
        let mut body = ui.new_child(UiBuilder::new().max_rect(bounds));
        body.multiply_opacity(self.alpha);
        show(&mut body);
        ui.advance_cursor_after_rect(body.min_rect().translate(-delta));
    }
}

fn transition(ctx: &Context, page: Id, depth: u8, enabled: bool) -> PageMotion {
    let id = Id::new("settings-fade");
    let now = ctx.input(|i| i.time);
    let start = ctx.data_mut(|d| {
        let start = match d.get_temp::<PageChange>(id) {
            None => None,
            Some(_) if !enabled => None,
            Some(old) if old.page == page => old.start,
            Some(old) if old.start.is_some_and(|(t, _)| now - t < 0.14) => None,
            Some(old) => Some((
                now,
                (f32::from(depth) - f32::from(old.depth)).clamp(-1., 1.),
            )),
        };
        d.insert_temp(id, PageChange { page, depth, start });
        start
    });
    let Some((at, direction)) = start else {
        return PageMotion::STILL;
    };
    let elapsed = (now - at).max(0.) as f32;
    if elapsed >= 0.32 || (direction == 0. && elapsed >= 0.14) {
        return PageMotion::STILL;
    }
    design::motion::request_repaint_if_visible(ctx, None);
    PageMotion {
        alpha: 1. - 0.25 * (1. - elapsed / 0.14).max(0.).powi(2),
        shift: 20. * direction * design::motion::Spring::Spatial.remaining(elapsed),
    }
}

struct PopoverGeometry {
    safe: Rect,
    start_rect: Rect,
    target_rect: Rect,
    trigger_height: f32,
}

fn popover_geometry(
    panel: Panel,
    anchor: Option<Rect>,
    view: Rect,
    target_height: f32,
) -> PopoverGeometry {
    let inset = 10.0_f32.min(view.width() * 0.25).min(view.height() * 0.25);
    let safe = view.shrink(inset);
    let preferred_w: f32 = match panel {
        Panel::Folder => 256.0,
        Panel::Models => 336.0,
        Panel::Effort => 228.0,
        _ => 300.0,
    };
    let target_w = preferred_w.min(safe.width()).max(safe.width().min(180.0));
    let anchor_rect = match anchor {
        Some(r) if r.is_positive() && view.intersects(r) => r,
        _ => {
            let bottom = (safe.bottom() - 24.0)
                .max(safe.top() + 120.0)
                .min(safe.bottom());
            let left = (view.center().x - target_w * 0.5)
                .clamp(safe.left(), (safe.right() - target_w).max(safe.left()));
            Rect::from_min_max(
                pos2(left, (bottom - 36.0).max(safe.top())),
                pos2((left + target_w).min(safe.right()), bottom),
            )
        }
    };
    let trigger_height = anchor_rect.height().clamp(32.0, 44.0);
    let max_y = anchor_rect
        .bottom()
        .clamp(safe.top() + trigger_height + 48.0, safe.bottom());
    let min_x = anchor_rect
        .left()
        .clamp(safe.left(), (safe.right() - target_w).max(safe.left()));
    let max_x = (min_x + target_w).min(safe.right());
    let min_y = (max_y - target_height).max(safe.top());
    let target_rect = Rect::from_min_max(pos2(min_x, min_y), pos2(max_x, max_y));

    let start_w = anchor_rect.width().min(safe.width()).max(32.0);
    let start_left = anchor_rect
        .left()
        .clamp(safe.left(), (safe.right() - start_w).max(safe.left()));
    let start_rect = Rect::from_min_max(
        pos2(start_left, (max_y - trigger_height).max(safe.top())),
        pos2((start_left + start_w).min(safe.right()), max_y),
    );

    PopoverGeometry {
        safe,
        start_rect,
        target_rect,
        trigger_height,
    }
}

fn popover_presence_id(panel: Panel) -> Id {
    Id::new(("composer-popover-presence", panel))
}

fn modal_group_id(panel: Panel) -> Id {
    let short = matches!(
        panel,
        Panel::Exit | Panel::Rename | Panel::Grant | Panel::Review
    );
    Id::new((
        "preferences",
        short.then_some(panel),
        panel == Panel::History,
    ))
}

fn modal_presence_id(modal_id: Id) -> Id {
    modal_id.with("presence")
}

fn reset_popover_motion(ctx: &Context) {
    ctx.data_mut(|d| d.remove::<Panel>(Id::new("composer-popover-panel")));
    for panel in [Panel::Folder, Panel::Models, Panel::Effort] {
        design::motion::Presence::clear(ctx, popover_presence_id(panel));
    }
}

fn sample_popover_motion(ctx: &Context, panel: Panel, motion: bool) -> (f32, f32) {
    let prev = ctx.data_mut(|d| {
        let prev = d.get_temp::<Panel>(Id::new("composer-popover-panel"));
        d.insert_temp(Id::new("composer-popover-panel"), panel);
        prev
    });
    if let Some(old) = prev.filter(|&p| p != panel) {
        design::motion::Presence::clear(ctx, popover_presence_id(old));
    }
    let presence = design::motion::Presence::sample(
        ctx,
        popover_presence_id(panel),
        true,
        motion,
        design::motion::PresenceSpec::POPOVER,
    );
    (presence.spatial, presence.effects)
}

impl Desktop {
    /// Dismiss an open composer popover cleanly, cancelling any in-flight catalog
    /// request and restoring keyboard focus to the composer.
    pub(crate) fn close_popover(&mut self) {
        self.cancel_picker_requests();
        if self.panel == Some(Panel::Models) {
            let picker = std::mem::take(&mut self.picker);
            let models = std::mem::take(&mut self.accounts.models);
            self.retired_picker = Some((picker, models));
            self.accounts.query.clear();
            self.accounts.message.clear();
        }
        self.panel = None;
        self.focus = true;
    }

    /// Retire the local IDs before another picker can open. The bridge
    /// still drains both RPC replies, including a late browser result.
    pub(super) fn cancel_picker_requests(&mut self) {
        if !matches!(self.panel, Some(Panel::Models | Panel::Accounts)) {
            return;
        }
        let pending = self.picker.pending.take();
        let settings = self.accounts.request.as_ref().and_then(|(id, op)| {
            matches!(
                op.as_str(),
                "connect" | "add_account" | "refresh_models" | "preview_provider"
            )
            .then_some(*id)
        });
        if settings.is_some() {
            self.accounts.request = None;
        }
        for id in pending.into_iter().chain(settings) {
            self.request("settings", json!({"op":"cancel_pending","request_id":id}));
        }
        self.accounts.watch = Default::default();
    }

    fn two_col_settings(&self, width: f32, panel: Panel) -> bool {
        width >= 760.
            && is_settings_section(panel)
            && !(panel == Panel::Accounts && self.from_picker)
    }

    pub(super) fn back(&mut self) {
        let two_col = self
            .panel
            .is_some_and(|p| self.two_col_settings(self.last_view_width(), p));
        self.cancel_picker_requests();
        if self.panel == Some(Panel::Grant) {
            self.cancel_grant();
            return;
        }
        if self.panel == Some(Panel::Rename) {
            self.cancel_rename();
            return;
        }
        if self.panel == Some(Panel::Models) && self.picker.source.is_some() {
            let multi = self.model_sources().len() > 1;
            self.picker = models::Picker::default();
            self.accounts.models.clear();
            self.accounts.query.clear();
            self.accounts.message.clear();
            if multi && self.accounts.request.is_none() {
                return;
            }
            self.panel = None;
            self.focus = true;
            return;
        }
        if self.panel == Some(Panel::Accounts) {
            self.accounts.message.clear();
            if let Some(Entry::Provider(draft)) = &mut self.accounts.entry {
                if draft.leave_preview() {
                    return;
                }
            }
            if self.accounts.entry.take().is_some() {
                if !self.accounts.managing() {
                    self.accounts.provider.clear();
                }
                return;
            }
            if self.accounts.catalog {
                self.accounts.catalog = false;
                self.accounts.models.clear();
                self.accounts.query.clear();
                if !self.accounts.managing() {
                    self.accounts.provider.clear();
                }
                return;
            }
            if self.accounts.managing() {
                self.accounts.provider.clear();
                return;
            }
            self.panel = if self.from_picker {
                if self.model_sources().is_empty() {
                    self.focus = true;
                    None
                } else {
                    Some(Panel::Models)
                }
            } else if two_col {
                self.focus = true;
                None
            } else {
                Some(Panel::Settings)
            };
            self.from_picker = false;
            return;
        }
        if self.panel == Some(Panel::Keys) && self.sheet.from_help {
            self.panel = Some(Panel::Help);
            self.sheet = Default::default();
            return;
        }
        if matches!(
            self.panel,
            Some(Panel::Project | Panel::Chat | Panel::Display | Panel::Keys | Panel::Updates)
        ) {
            if two_col {
                self.panel = None;
                self.focus = true;
            } else {
                self.panel = Some(Panel::Settings);
            }
            return;
        }
        self.panel = None;
        self.focus = true;
    }

    fn last_view_width(&self) -> f32 {
        // Updated during modal() from ctx.screen_rect().width().
        LAST_VIEW_WIDTH.with(|w| w.get())
    }
    fn next_exit_id(&mut self) -> Id {
        self.outgoing_seq = self.outgoing_seq.wrapping_add(1);
        Id::new(("outgoing-exit", self.outgoing_seq))
    }

    pub fn modal(&mut self, ctx: &Context) {
        let editing_key = matches!(
            self.accounts.entry,
            Some(Entry::Key(_) | Entry::Provider(_))
        );
        let just_toggled = std::mem::take(&mut self.popover_toggled);
        let prev = self.last_panel;
        let curr = self.panel;

        // Path 2: `self.panel` closed or switched outside `modal()` (e.g. trigger
        // button toggle, RPC attach/model switch, or direct state update).
        // Capture `old` once into an off-layer so open frames do zero cloning.
        if let Some(old) = prev.filter(|&old| curr != Some(old)) {
            let same_modal_group = !old.is_popover()
                && curr.is_some_and(|next| {
                    !next.is_popover() && modal_group_id(old) == modal_group_id(next)
                });
            if !same_modal_group {
                if self.theme.motion && !design::motion::is_window_minimized(ctx) {
                    let exit_id = self.next_exit_id();
                    let capture_id = Id::new("outgoing-capture");
                    let capture_layer = LayerId::new(Order::Foreground, capture_id);
                    if old.is_popover() {
                        let presence = design::motion::Presence::sample(
                            ctx,
                            popover_presence_id(old),
                            true,
                            true,
                            design::motion::PresenceSpec::POPOVER,
                        );
                        let restored = if old == Panel::Models
                            && self.accounts.models.is_empty()
                            && self.picker.source.is_none()
                        {
                            self.retired_picker.take().map(|(picker, models)| {
                                (
                                    std::mem::replace(&mut self.picker, picker),
                                    std::mem::replace(&mut self.accounts.models, models),
                                )
                            })
                        } else {
                            None
                        };
                        let (_, geo, cur_rect, start_r, end_r) = self.render_popover_area(
                            ctx,
                            old,
                            presence.spatial,
                            presence.effects,
                            false,
                            Some(capture_id),
                        );
                        if let Some((prev_picker, prev_models)) = restored {
                            self.picker = prev_picker;
                            self.accounts.models = prev_models;
                        }
                        self.outgoing = Outgoing::record_popover(
                            ctx,
                            old,
                            exit_id,
                            capture_layer,
                            geo.start_rect,
                            geo.target_rect,
                            cur_rect,
                            geo.safe,
                            presence.effects,
                            start_r,
                            end_r,
                            self.theme,
                            true,
                        );
                        design::motion::Presence::hand_off_exit(
                            ctx,
                            popover_presence_id(old),
                            exit_id,
                        );
                    } else {
                        let old_modal_id = modal_group_id(old);
                        let old_presence_id = modal_presence_id(old_modal_id);
                        let presence = design::motion::Presence::sample(
                            ctx,
                            old_presence_id,
                            true,
                            true,
                            design::motion::PresenceSpec::STANDARD,
                        );
                        let (_, offset, alpha) =
                            self.render_modal_surface(ctx, old, presence, Some(capture_id));
                        self.outgoing = Outgoing::record_modal(
                            ctx,
                            old,
                            exit_id,
                            capture_layer,
                            offset,
                            alpha,
                            true,
                        );
                        design::motion::Presence::hand_off_exit(ctx, old_presence_id, exit_id);
                    }
                } else if old.is_popover() {
                    design::motion::Presence::clear(ctx, popover_presence_id(old));
                } else {
                    design::motion::Presence::clear(ctx, modal_presence_id(modal_group_id(old)));
                }
            }
        }
        self.retired_picker = None;

        if self.panel != Some(Panel::Rename) {
            self.finish_rename();
        }
        if curr.is_none() && editing_key {
            self.accounts.entry = None;
            clear_key_field(ctx);
        }

        let active_modal = curr.is_some_and(|p| !p.is_popover());
        if let Some(outgoing) = &self.outgoing {
            if !outgoing.paint(ctx, self.theme.motion, active_modal) {
                self.outgoing = None;
            }
        }

        let Some(panel) = curr else {
            reset_popover_motion(ctx);
            self.last_panel = None;
            if self.outgoing.is_none() {
                ctx.data_mut(|d| d.remove::<PageChange>(Id::new("settings-fade")));
            }
            return;
        };

        if panel.is_popover() {
            ctx.data_mut(|d| d.remove::<PageChange>(Id::new("settings-fade")));
            self.composer_popover(ctx, panel, just_toggled);
            self.last_panel = self.panel;
            return;
        }

        reset_popover_motion(ctx);
        let modal_id = modal_group_id(panel);
        let presence_id = modal_presence_id(modal_id);
        let presence = design::motion::Presence::sample(
            ctx,
            presence_id,
            true,
            self.theme.motion,
            design::motion::PresenceSpec::STANDARD,
        );
        let (layer_id, offset, alpha) = self.render_modal_surface(ctx, panel, presence, None);

        // Path 1: `self.panel` closed or switched during this frame inside `modal()`.
        if self.panel != Some(panel) {
            let switched_same_group = self
                .panel
                .is_some_and(|next| !next.is_popover() && modal_group_id(next) == modal_id);
            if !switched_same_group {
                if self.theme.motion && !design::motion::is_window_minimized(ctx) {
                    let exit_id = self.next_exit_id();
                    self.outgoing =
                        Outgoing::record_modal(ctx, panel, exit_id, layer_id, offset, alpha, false);
                    design::motion::Presence::hand_off_exit(ctx, presence_id, exit_id);
                    design::motion::request_repaint_if_visible(ctx, None);
                } else {
                    design::motion::Presence::clear(ctx, presence_id);
                }
            }
            if self.panel.is_some() {
                design::motion::request_repaint_if_visible(ctx, None);
            }
        }
        self.last_panel = self.panel;

        if self.panel != Some(Panel::Accounts) {
            self.accounts.entry = None;
        }
        if editing_key
            && !matches!(
                self.accounts.entry,
                Some(Entry::Key(_) | Entry::Provider(_))
            )
        {
            clear_key_field(ctx);
        }
    }

    fn render_modal_surface(
        &mut self,
        ctx: &Context,
        panel: Panel,
        presence: design::motion::Presence,
        capture_id: Option<Id>,
    ) -> (LayerId, Vec2, f32) {
        let t = self.theme;
        let k = presence.effects;
        let pos_k = presence.spatial;
        let view = ctx.screen_rect();
        if capture_id.is_none() {
            LAST_VIEW_WIDTH.with(|w| w.set(view.width()));
        }
        let two_col = self.two_col_settings(view.width(), panel);
        let active_panel = if two_col && panel == Panel::Settings {
            Panel::Display
        } else {
            panel
        };
        let short = matches!(
            panel,
            Panel::Exit | Panel::Rename | Panel::Grant | Panel::Review
        );
        let full = !short && view.width() < 600.;
        let padding = if full {
            16
        } else if view.width() < 600. {
            18
        } else {
            24
        };
        let limit = match panel {
            Panel::History => 720.,
            Panel::Grant | Panel::Exit | Panel::Rename => 448.,
            _ => 540.,
        };
        let margin = if full {
            0.
        } else if view.width() < 600. {
            12.
        } else {
            24.
        };
        let w = if two_col {
            ((view.width() - 48.).min(760.) - 2. * f32::from(padding)).max(240.)
        } else {
            (view.width() - 2. * (padding as f32 + margin))
                .clamp(240., if full { 600. } else { limit })
        };
        let h = (view.height() - 2. * (padding as f32 + margin) - 64.)
            .clamp(188., if full { view.height().max(188.) } else { 658. });
        let frame = Frame::NONE
            .corner_radius(if full {
                0
            } else {
                (16. + 12. * pos_k.clamp(0., 1.)).round() as u8
            })
            .fill(t.raised.gamma_multiply(k))
            .stroke(if t.dark && !full {
                Stroke::new(1_f32, t.outline.gamma_multiply(k))
            } else {
                Stroke::NONE
            })
            .shadow(if full {
                Shadow::NONE
            } else {
                design::elevation_shadow(t, 3, k)
            })
            .inner_margin(padding - i8::from(t.dark && !full));
        let id = modal_group_id(panel);
        let offset = vec2(0., (1. - pos_k) * 24.);
        let depth = match active_panel {
            Panel::Settings | Panel::Help | Panel::History | Panel::Exit => 0,
            Panel::Accounts => {
                u8::from(!two_col)
                    + u8::from(self.accounts.managing())
                    + u8::from(self.accounts.entry.is_some() || self.accounts.catalog)
                    + u8::from(self.accounts.previewing())
            }
            _ => u8::from(!two_col),
        };
        let page = Id::new((active_panel, depth, self.accounts.entry.is_some()));
        let motion = if capture_id.is_some() {
            PageMotion::STILL
        } else {
            transition(ctx, page, depth, t.motion)
        };

        if let Some(cap_id) = capture_id {
            let cap_layer = LayerId::new(Order::Foreground, cap_id);
            ctx.layer_painter(cap_layer)
                .rect_filled(view, 0, t.scrim.gamma_multiply(0.32 * k));
            let area = Area::new(cap_id)
                .order(Order::Foreground)
                .movable(false)
                .fade_in(false)
                .interactable(false)
                .anchor(Align2::CENTER_CENTER, offset)
                .show(ctx, |ui| {
                    ui.disable();
                    ui.set_opacity(k);
                    frame.show(ui, |ui| {
                        ui.set_width(w);
                        if !short {
                            ui.set_height(h + 64.);
                        }
                        let bounds = ui.max_rect();
                        ui.scope_builder(UiBuilder::new().id_salt(page).max_rect(bounds), |ui| {
                            ui.set_clip_rect(ui.clip_rect().intersect(bounds.expand(3.)));
                            self.panel_header(ui, panel, w, two_col);
                            if two_col {
                                self.settings_two_col(ui, active_panel, page, h, motion);
                            } else {
                                motion.body(ui, |ui| self.panel_body(ui, panel, page, h));
                            }
                        });
                    });
                });
            return (area.response.layer_id, offset, k);
        }

        let before = self.prefs;
        let modal = Modal::new(id)
            .area(
                Modal::default_area(id)
                    .fade_in(false)
                    .anchor(Align2::CENTER_CENTER, offset),
            )
            .backdrop_color(t.scrim.gamma_multiply(0.32 * k))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_opacity(k);
                ui.set_width(w);
                if !short {
                    ui.set_height(h + 64.);
                }
                let bounds = ui.max_rect();
                ui.scope_builder(UiBuilder::new().id_salt(page).max_rect(bounds), |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(bounds.expand(3.)));
                    self.panel_header(ui, panel, w, two_col);
                    if two_col {
                        self.settings_two_col(ui, active_panel, page, h, motion);
                    } else {
                        motion.body(ui, |ui| self.panel_body(ui, panel, page, h));
                    }
                });
            });
        if before != self.prefs {
            if before.launch_differs(&self.prefs) {
                if !self.can_change_access() || !self.persist_preferences() {
                    self.prefs = before;
                } else {
                    if panel != Panel::Project {
                        self.prefs.apply(ctx);
                        self.refresh_theme(ctx);
                    }
                    if self.project.is_some() {
                        self.restart_bridge(ctx);
                    }
                }
            } else {
                self.save(ctx);
            }
        }
        if modal.should_close()
            && !design::motion::is_any_menu_open(ctx)
            && self.panel == Some(panel)
        {
            self.back();
        }
        (modal.response.layer_id, offset, k)
    }

    fn render_popover_area(
        &mut self,
        ctx: &Context,
        panel: Panel,
        k: f32,
        alpha: f32,
        interactable: bool,
        layer_id_override: Option<Id>,
    ) -> (Response, PopoverGeometry, Rect, f32, f32) {
        let t = self.theme;
        let view = ctx.screen_rect();
        let anchor = match panel {
            Panel::Folder => self.folder_anchor,
            Panel::Models => self.model_anchor,
            Panel::Effort => self.effort_anchor,
            _ => None,
        };
        let trigger_h = anchor
            .filter(|r| r.is_positive())
            .map_or(36.0, |r| r.height().clamp(32.0, 44.0));
        let body_h = match panel {
            Panel::Folder => self.folder_menu_body_height(),
            Panel::Models => self.model_picker_height(),
            Panel::Effort => self.effort_menu_body_height(),
            _ => 180.0,
        };
        let geo = popover_geometry(panel, anchor, view, body_h + trigger_h + 1.0);
        let cur_min = pos2(
            lerp(geo.start_rect.min.x..=geo.target_rect.min.x, k),
            lerp(geo.start_rect.min.y..=geo.target_rect.min.y, k),
        );
        let cur_max = pos2(
            lerp(geo.start_rect.max.x..=geo.target_rect.max.x, k),
            lerp(geo.start_rect.max.y..=geo.target_rect.max.y, k),
        );
        let cur_rect = Rect::from_min_max(cur_min.max(geo.safe.min), cur_max.min(geo.safe.max));
        let start_r = f32::from(design::shape::full(geo.trigger_height));
        let end_r = f32::from(design::shape::LARGE_PLUS);
        let corner_r = lerp(start_r..=end_r, k.clamp(0., 1.)).round() as u8;
        let area_id = layer_id_override.unwrap_or_else(|| Id::new(("composer-popover", panel)));
        let page = Id::new((
            "popover-page",
            panel,
            panel == Panel::Models && self.picker.source.is_some(),
        ));
        let frame = Frame::NONE
            .fill(t.raised.gamma_multiply(alpha))
            .stroke(Stroke::new(1_f32, t.outline.gamma_multiply(alpha)))
            .corner_radius(CornerRadius::same(corner_r))
            .shadow(design::elevation_shadow(
                t,
                3,
                (0.35 + 0.65 * alpha).min(1.0) * alpha,
            ));
        let area = Area::new(area_id)
            .order(Order::Foreground)
            .movable(false)
            .fade_in(false)
            .interactable(interactable)
            .fixed_pos(cur_rect.min)
            .constrain(false)
            .show(ctx, |ui| {
                if !interactable {
                    ui.disable();
                }
                frame.show(ui, |ui| {
                    let frame_inner = (cur_rect.size() - Vec2::splat(2.0)).max(Vec2::ZERO);
                    ui.set_min_size(frame_inner);
                    ui.set_max_size(frame_inner);
                    let inner_clip = cur_rect.shrink(1.0);
                    let divider_y =
                        (cur_rect.bottom() - geo.trigger_height - 0.5).max(cur_rect.top());
                    let body_clip = Rect::from_min_max(
                        inner_clip.min,
                        pos2(inner_clip.right(), divider_y.max(inner_clip.top())),
                    );
                    let body_w = (geo.target_rect.width() - 16.0).max(120.0);
                    let body_max_h =
                        (geo.target_rect.height() - geo.trigger_height - 17.0).max(40.0);
                    let body_bounds = Rect::from_min_size(
                        pos2(cur_rect.left() + 8.0, cur_rect.top() + 8.0),
                        vec2(body_w, body_max_h),
                    );
                    if body_clip.height() > 2.0 && alpha > 0.01 {
                        let mut body_ui = ui.new_child(UiBuilder::new().max_rect(body_bounds));
                        body_ui.set_clip_rect(body_clip);
                        body_ui.multiply_opacity(alpha);
                        match panel {
                            Panel::Folder => {
                                body_ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                                ScrollArea::vertical()
                                    .id_salt(page)
                                    .animated(t.motion)
                                    .max_height(body_max_h)
                                    .auto_shrink([false, true])
                                    .show(&mut body_ui, |ui| self.folder_actions(ui));
                            }
                            Panel::Models => self.model_picker(&mut body_ui, body_max_h),
                            Panel::Effort => {
                                body_ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                                ScrollArea::vertical()
                                    .id_salt(page)
                                    .animated(t.motion)
                                    .max_height(body_max_h)
                                    .auto_shrink([false, true])
                                    .show(&mut body_ui, |ui| self.effort_popover(ui));
                            }
                            _ => {}
                        }
                    }

                    ui.painter().hline(
                        inner_clip.left()..=inner_clip.right(),
                        divider_y,
                        Stroke::new(1_f32, t.outline.gamma_multiply(0.45 * alpha)),
                    );

                    let strip_rect = Rect::from_min_max(
                        pos2(
                            cur_rect.left() + 8.0,
                            (cur_rect.bottom() - geo.trigger_height).max(cur_rect.top()),
                        ),
                        pos2(cur_rect.right() - 8.0, cur_rect.bottom()),
                    );
                    if strip_rect.width() > 24.0 && strip_rect.height() > 12.0 {
                        let mut strip_ui = ui.new_child(UiBuilder::new().max_rect(strip_rect));
                        strip_ui.set_clip_rect(inner_clip);
                        strip_ui.multiply_opacity(alpha);
                        self.popover_bottom_strip(&mut strip_ui, panel, geo.start_rect, strip_rect);
                    }
                })
            });
        (area.response, geo, cur_rect, start_r, end_r)
    }

    fn composer_popover(&mut self, ctx: &Context, panel: Panel, just_toggled: bool) {
        let t = self.theme;
        let (k, alpha) = sample_popover_motion(ctx, panel, t.motion);
        let any_popup_open = design::motion::is_any_menu_open(ctx);
        let (area_resp, geo, cur_rect, start_r, end_r) =
            self.render_popover_area(ctx, panel, k, alpha, true, None);
        let popover_rect = area_resp.rect;
        if self.panel == Some(panel) {
            if !any_popup_open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.back();
            } else if !just_toggled
                && !any_popup_open
                && popover_rect.is_positive()
                && ctx.input(|i| i.pointer.any_pressed())
            {
                if let Some(pointer) = ctx.input(|i| i.pointer.interact_pos()) {
                    let can_folder =
                        self.online && !self.controls_locked() && self.accounts.request.is_none();
                    let can_choose =
                        self.online && !self.locked() && self.accounts.request.is_none();
                    let on_trigger = [
                        can_folder.then_some(self.folder_anchor).flatten(),
                        can_choose.then_some(self.model_anchor).flatten(),
                        can_choose.then_some(self.effort_anchor).flatten(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|r| r.contains(pointer));
                    if !popover_rect.contains(pointer) && !on_trigger {
                        self.close_popover();
                    }
                }
            }
        }
        // Path 1: closed or switched inside `composer_popover()` (Esc, outside click,
        // Close pill, Add connection, Open a project, etc.).
        if self.panel != Some(panel) {
            if t.motion && !design::motion::is_window_minimized(ctx) {
                let exit_id = self.next_exit_id();
                self.outgoing = Outgoing::record_popover(
                    ctx,
                    panel,
                    exit_id,
                    area_resp.layer_id,
                    geo.start_rect,
                    geo.target_rect,
                    cur_rect,
                    geo.safe,
                    alpha,
                    start_r,
                    end_r,
                    t,
                    false,
                );
                design::motion::Presence::hand_off_exit(ctx, popover_presence_id(panel), exit_id);
            } else {
                design::motion::Presence::clear(ctx, popover_presence_id(panel));
            }
            design::motion::request_repaint_if_visible(ctx, None);
        }
    }

    fn popover_bottom_strip(
        &mut self,
        ui: &mut Ui,
        panel: Panel,
        start_rect: Rect,
        strip_rect: Rect,
    ) {
        let t = self.theme;
        match panel {
            Panel::Models => {
                self.model_picker_footer(ui, strip_rect.width(), strip_rect.height());
            }
            Panel::Folder => {
                let font = design::type_scale::emphasized(design::type_scale::label_large());
                let project = self.explicit_project().is_some();
                let label_text = if project {
                    self.project_name()
                } else {
                    tr("Attach")
                };
                let pill_w = start_rect
                    .width()
                    .max(if project { 92.0 } else { 36.0 })
                    .min(strip_rect.width());
                let pill_h = 30.0_f32.min(strip_rect.height());
                let y = strip_rect.center().y - pill_h * 0.5;
                let x = (start_rect.left() - strip_rect.left())
                    .clamp(0.0, (strip_rect.width() - pill_w).max(0.0));
                let pill_rect =
                    Rect::from_min_size(pos2(strip_rect.left() + x, y), vec2(pill_w, pill_h));
                let r = ui.interact(pill_rect, ui.id().with("folder-close-pill"), Sense::click());
                r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), tr("Close")));
                let state = design::Interaction::sample(&r, t);
                let radius = CornerRadius::same(design::shape::full(pill_h));
                let p = ui.painter();
                p.rect_filled(pill_rect, radius, t.accent);
                state.paint(p, pill_rect, radius, t.on_accent, t.on_accent);
                if pill_w <= 44.0 {
                    p.text(
                        pill_rect.center(),
                        Align2::CENTER_CENTER,
                        ic::X,
                        design::symbol(18.),
                        t.on_accent,
                    );
                } else {
                    p.text(
                        pill_rect.left_center() + vec2(14., 0.),
                        Align2::CENTER_CENTER,
                        ic::PLUS,
                        design::symbol(16.),
                        t.on_accent,
                    );
                    let shown = design::elide(p, label_text, font.clone(), (pill_w - 48.).max(0.));
                    p.text(
                        pill_rect.left_center() + vec2(26., 0.),
                        Align2::LEFT_CENTER,
                        shown,
                        font,
                        t.on_accent,
                    );
                    design::motion::chevron(
                        p,
                        pill_rect.right_center() - vec2(12., 0.),
                        -1.0,
                        t.on_accent,
                    );
                }
                if r.on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tr("Close"))
                    .clicked()
                {
                    self.close_popover();
                }
            }
            Panel::Effort => {
                let font = design::type_scale::label_large();
                let level = self.effort_label();
                let text_w = ui
                    .painter()
                    .layout_no_wrap(level.into(), font.clone(), t.text)
                    .size()
                    .x;
                let pill_w = (text_w + 52.0)
                    .max(start_rect.width())
                    .min(strip_rect.width());
                let pill_h = 30.0_f32.min(strip_rect.height());
                let y = strip_rect.center().y - pill_h * 0.5;
                let x = (start_rect.center().x - strip_rect.left() - pill_w * 0.5)
                    .clamp(0.0, (strip_rect.width() - pill_w).max(0.0));
                let pill_rect =
                    Rect::from_min_size(pos2(strip_rect.left() + x, y), vec2(pill_w, pill_h));
                let r = ui.interact(pill_rect, ui.id().with("effort-close-pill"), Sense::click());
                r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), tr("Close")));
                let state = design::Interaction::sample(&r, t);
                let radius = CornerRadius::same(design::shape::full(pill_h));
                let p = ui.painter();
                p.rect(
                    pill_rect,
                    radius,
                    t.container,
                    Stroke::new(1_f32, t.primary.gamma_multiply(0.55)),
                    StrokeKind::Inside,
                );
                state.paint(p, pill_rect, radius, t.primary, t.primary);
                p.text(
                    pill_rect.left_center() + vec2(14., 0.),
                    Align2::CENTER_CENTER,
                    ic::BRAIN,
                    design::symbol(16.),
                    t.primary,
                );
                let shown = design::elide(p, level, font.clone(), (pill_w - 48.).max(0.));
                p.text(
                    pill_rect.left_center() + vec2(26., 0.),
                    Align2::LEFT_CENTER,
                    shown,
                    font,
                    t.text,
                );
                design::motion::chevron(
                    p,
                    pill_rect.right_center() - vec2(12., 0.),
                    -1.0,
                    t.primary,
                );
                if r.on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tr("Close"))
                    .clicked()
                {
                    self.close_popover();
                }
            }
            _ => {}
        }
    }

    fn panel_header(&mut self, ui: &mut Ui, panel: Panel, w: f32, two_col: bool) {
        let t = self.theme;
        let provider = (!two_col
            && panel == Panel::Accounts
            && self.accounts.managing()
            && self.accounts.entry.is_none()
            && !self.accounts.catalog)
            .then(|| self.accounts.current_provider())
            .flatten();
        let name = if two_col {
            tr("Settings")
        } else {
            match panel {
                Panel::Models => tr("Choose a model"),
                Panel::Settings => tr("Settings"),
                Panel::Accounts if matches!(self.accounts.entry, Some(Entry::Confirm { .. })) => {
                    tr("Confirm action")
                }
                Panel::Accounts if self.accounts.previewing() => tr("Review models"),
                Panel::Accounts if matches!(self.accounts.entry, Some(Entry::Provider(_))) => {
                    tr("Custom provider")
                }
                Panel::Accounts if self.accounts.entry.is_some() => tr("Connection details"),
                Panel::Accounts if self.accounts.catalog => tr("Choose a model"),
                Panel::Accounts => provider
                    .as_ref()
                    .map_or_else(|| tr("Accounts & models"), |p| p.label.as_str()),
                Panel::Display => tr("Appearance"),
                Panel::Chat => tr("Conversation"),
                Panel::Project => tr("Project and tools"),
                Panel::Help => tr("Keyboard shortcuts"),
                Panel::Keys => tr("Edit shortcuts"),
                Panel::Updates => tr("Updates"),
                Panel::Effort => tr("Reasoning effort"),
                Panel::History => tr("Conversations"),
                Panel::Exit => tr("Close Kepik?"),
                Panel::Grant => self.grant_title(),
                Panel::Review => tr("Review interruption"),
                Panel::Rename => tr("Rename conversation"),
                Panel::Folder => tr("Add to conversation"),
            }
        };
        ui.horizontal(|ui| {
            let nested = !two_col
                && (matches!(
                    panel,
                    Panel::Accounts
                        | Panel::Display
                        | Panel::Chat
                        | Panel::Keys
                        | Panel::Project
                        | Panel::Updates
                ) || (panel == Panel::Models && self.picker.source.is_some()));
            if nested && icon(ui, t, ic::ARROW_LEFT, tr("Back")).clicked() {
                self.back();
            }
            if let Some(provider) = &provider {
                let (r, _) = ui.allocate_exact_size(vec2(26., 32.), Sense::hover());
                models::mark(ui, t, &provider.id, r.center());
            }
            let mut font = design::type_scale::emphasized(if w < 395. {
                design::type_scale::title_large()
            } else {
                design::type_scale::headline_small()
            });
            let available = (ui.available_width() - 48.).max(1.);
            if provider.is_some() {
                let width = ui
                    .painter()
                    .layout_no_wrap(name.into(), font.clone(), t.text)
                    .size()
                    .x;
                if width > available {
                    font.size = ((available - 2.) * font.size / width).floor().max(15.);
                }
            }
            if w < 395.
                && font.size > design::type_scale::title_medium().size
                && ui
                    .painter()
                    .layout_no_wrap(name.into(), font.clone(), t.text)
                    .size()
                    .x
                    > available
            {
                font = design::type_scale::emphasized(design::type_scale::title_medium());
            }
            let title = design::elide(ui.painter(), name, font.clone(), available);
            let truncated = title != name;
            let heading = ui.label(RichText::new(title).font(font));
            if truncated {
                ui.ctx()
                    .accesskit_node_builder(heading.id, |node| node.set_value(name));
                heading.on_hover_text(name);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon(ui, t, ic::X, tr("Close")).clicked() {
                    if matches!(panel, Panel::Grant | Panel::Rename) {
                        self.back();
                    } else {
                        self.cancel_picker_requests();
                        self.panel = None;
                        self.focus = true;
                    }
                }
            });
        });
        ui.add_space(12.);
    }

    fn settings_two_col(
        &mut self,
        ui: &mut Ui,
        active: Panel,
        page: Id,
        h: f32,
        motion: PageMotion,
    ) {
        let t = self.theme;
        let rail_w = 208.;
        let gap = 16.;
        let total = ui.available_rect_before_wrap();
        let rail_rect = Rect::from_min_size(total.min, vec2(rail_w, h));
        let content_rect = Rect::from_min_max(
            pos2((rail_rect.right() + gap).min(total.right()), total.top()),
            pos2(total.right(), (total.top() + h).min(total.bottom())),
        );
        ui.scope_builder(UiBuilder::new().max_rect(rail_rect), |ui| {
            Frame::NONE
                .fill(t.container)
                .corner_radius(design::shape::LARGE)
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(rail_w - 16.);
                    ui.set_min_height((h - 16.).max(1.));
                    ui.spacing_mut().item_spacing.y = 4.;
                    let items = [
                        (Panel::Display, ic::PALETTE, tr("Appearance")),
                        (Panel::Chat, ic::CHAT_CIRCLE_TEXT, tr("Conversation")),
                        (Panel::Project, ic::FOLDER_OPEN, tr("Project and tools")),
                        (
                            Panel::Accounts,
                            ic::PLUGS_CONNECTED,
                            tr("Accounts & models"),
                        ),
                        (Panel::Keys, ic::KEYBOARD, tr("Edit shortcuts")),
                        (Panel::Updates, ic::DOWNLOAD_SIMPLE, tr("Updates")),
                    ];
                    let attention = self.updates.has_attention();
                    let dot_k = design::motion::Spring::FastEffects
                        .sample(ui.ctx(), Id::new("rail-updates-dot"), attention, t.motion)
                        .clamp(0., 1.);
                    let pill_w = ui.available_width();
                    for (target, glyph, label) in items {
                        let selected = active == target;
                        let show_dot = target == Panel::Updates && (attention || dot_k > 0.01);
                        let (r, resp) = ui.allocate_exact_size(vec2(pill_w, 44.), Sense::click());
                        resp.widget_info(|| {
                            WidgetInfo::selected(
                                WidgetType::Button,
                                resp.enabled(),
                                selected,
                                label,
                            )
                        });
                        let state = design::Interaction::sample(&resp, t);
                        let radius = CornerRadius::same(design::shape::full(44.));
                        let (fill, ink, icon_font) = if selected {
                            (t.accent, t.on_accent, design::filled_symbol(20.))
                        } else {
                            (Color32::TRANSPARENT, t.text, design::symbol(20.))
                        };
                        let p = ui.painter();
                        if fill != Color32::TRANSPARENT {
                            p.rect_filled(r, radius, fill);
                        }
                        state.paint(
                            p,
                            r,
                            radius,
                            if selected { t.on_accent } else { t.primary },
                            t.primary,
                        );
                        p.text(
                            r.left_center() + vec2(18., 0.),
                            Align2::CENTER_CENTER,
                            glyph,
                            icon_font,
                            if selected { t.on_accent } else { t.primary },
                        );
                        let font = if selected {
                            design::type_scale::emphasized(design::type_scale::label_large())
                        } else {
                            design::type_scale::label_large()
                        };
                        let reserved = if show_dot { 56. } else { 42. };
                        let text =
                            design::elide(p, label, font.clone(), (pill_w - reserved).max(1.));
                        p.text(
                            r.left_center() + vec2(34., 0.),
                            Align2::LEFT_CENTER,
                            text,
                            font,
                            ink,
                        );
                        if show_dot {
                            let dot_center = r.right_center() - vec2(16., 0.);
                            let dot_color = if selected { t.on_accent } else { t.primary };
                            if t.motion && attention {
                                design::motion::request_repaint_if_visible(
                                    ui.ctx(),
                                    Some(std::time::Duration::from_millis(60)),
                                );
                                let pulse = 0.5 + 0.5 * (ui.input(|i| i.time) * 3.2).sin() as f32;
                                p.circle_filled(
                                    dot_center,
                                    (4. + 3.5 * pulse) * dot_k,
                                    dot_color.gamma_multiply(0.28 * (1. - 0.5 * pulse) * dot_k),
                                );
                            }
                            p.circle_filled(
                                dot_center,
                                4. * dot_k,
                                dot_color.gamma_multiply(dot_k),
                            );
                        }
                        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                        if resp.clicked() {
                            if target == Panel::Accounts {
                                self.open_accounts();
                            } else {
                                self.sheet = Default::default();
                                self.panel = Some(target);
                            }
                        }
                    }
                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        self.reset_preferences_button(ui, true);
                        ui.add(
                            Label::new(
                                RichText::new(format!("Kepik v{}", kepik_updates::build_version()))
                                    .font(design::type_scale::label_medium())
                                    .color(t.muted),
                            )
                            .wrap(),
                        );
                    });
                });
        });

        ui.scope_builder(UiBuilder::new().max_rect(content_rect), |ui| {
            motion.body(ui, |ui| {
                let nested_accounts = active == Panel::Accounts
                    && (self.accounts.managing()
                        || self.accounts.entry.is_some()
                        || self.accounts.catalog);
                let nested_keys = active == Panel::Keys && self.sheet.from_help;
                let mut body_h = h;
                if nested_accounts || nested_keys {
                    let sub_title = if nested_keys {
                        tr("Edit shortcuts").to_owned()
                    } else if matches!(self.accounts.entry, Some(Entry::Confirm { .. })) {
                        tr("Confirm action").to_owned()
                    } else if self.accounts.previewing() {
                        tr("Review models").to_owned()
                    } else if matches!(self.accounts.entry, Some(Entry::Provider(_))) {
                        tr("Custom provider").to_owned()
                    } else if self.accounts.entry.is_some() {
                        tr("Connection details").to_owned()
                    } else if self.accounts.catalog {
                        tr("Choose a model").to_owned()
                    } else {
                        self.accounts
                            .current_provider()
                            .map_or_else(String::new, |p| p.label)
                    };
                    let mut go_back = false;
                    let mut provider_id = String::new();
                    if self.accounts.managing()
                        && self.accounts.entry.is_none()
                        && !self.accounts.catalog
                    {
                        if let Some(p) = self.accounts.current_provider() {
                            provider_id = p.id;
                        }
                    }
                    ui.horizontal(|ui| {
                        go_back = icon(ui, t, ic::ARROW_LEFT, tr("Back")).clicked();
                        if !provider_id.is_empty() {
                            let (r, _) = ui.allocate_exact_size(vec2(24., 28.), Sense::hover());
                            models::mark(ui, t, &provider_id, r.center());
                        }
                        ui.label(
                            RichText::new(sub_title)
                                .font(design::type_scale::emphasized(
                                    design::type_scale::title_medium(),
                                ))
                                .color(t.text),
                        );
                    });
                    ui.add_space(6.);
                    body_h = (h - 46.).max(96.);
                    if go_back {
                        self.back();
                        return;
                    }
                }
                match active {
                    Panel::Display => {
                        self.display_preview(ui);
                        ui.add_space(8.);
                        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                        let scroll_h = ui.available_height().min(body_h).max(96.);
                        ScrollArea::vertical()
                            .id_salt(page)
                            .animated(t.motion)
                            .max_height(scroll_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| self.display_preferences_body(ui, true));
                    }
                    Panel::Chat | Panel::Project | Panel::Keys | Panel::Updates => {
                        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                        ScrollArea::vertical()
                            .id_salt(page)
                            .animated(t.motion)
                            .max_height(body_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| match active {
                                Panel::Chat => self.chat_preferences(ui),
                                Panel::Project => self.project_preferences(ui),
                                Panel::Updates => self.updates_preferences(ui),
                                _ => self.shortcuts(ui, true),
                            });
                    }
                    Panel::Accounts => self.connections(ui, body_h),
                    _ => {}
                }
            });
        });
    }

    fn panel_body(&mut self, ui: &mut Ui, panel: Panel, page: Id, h: f32) {
        let t = self.theme;
        match panel {
            Panel::Display => {
                self.display_preview(ui);
                ui.add_space(8.);
                ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                let scroll_h = ui.available_height().min(h).max(96.);
                ScrollArea::vertical()
                    .id_salt(page)
                    .animated(t.motion)
                    .max_height(scroll_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.display_preferences_body(ui, false));
            }
            Panel::Settings
            | Panel::Chat
            | Panel::Project
            | Panel::Help
            | Panel::Keys
            | Panel::Updates => {
                // Keep overflow discoverable at rest, including with keyboard navigation.
                ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                ScrollArea::vertical()
                    .id_salt(page)
                    .animated(t.motion)
                    .max_height(h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match panel {
                        Panel::Settings => self.preferences(ui),
                        Panel::Chat => self.chat_preferences(ui),
                        Panel::Project => self.project_preferences(ui),
                        Panel::Updates => self.updates_preferences(ui),
                        _ => self.shortcuts(ui, panel == Panel::Keys),
                    });
            }
            Panel::Folder | Panel::Models | Panel::Effort => {}
            Panel::Accounts => self.connections(ui, h),

            Panel::History if self.archive_height(ui.ctx()) >= 0.5 => {
                let height = self.archive_height(ui.ctx());
                let mut results = ui.available_rect_before_wrap();
                let mut footer = results;
                results.max.y -= height;
                footer.min.y = results.bottom() + 8.;
                ui.scope_builder(UiBuilder::new().max_rect(results), |ui| {
                    self.search_view(ui, results.height())
                });
                self.archive_bar(ui, footer, height);
            }
            Panel::History => self.search_view(ui, h),
            Panel::Grant => self.grant(ui, h),
            Panel::Review => self.project_review(ui, h),
            Panel::Rename => self.rename(ui),
            Panel::Exit => {
                ui.label(tr("Closing stops active work and discards unsent drafts. Saved conversations stay on this device."));
                ui.add_space(16.);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 48.),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let close_w = button_width(ui, tr("Close"), 104.);
                        let keep_w = button_width(ui, tr("Keep open"), 128.);
                        if destructive_button(ui, t, tr("Close"), vec2(close_w, 48.)).clicked() {
                            self.close = true;
                            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                        }
                        if control(ui, t, "", tr("Keep open"), Kind::Soft, vec2(keep_w, 48.))
                            .clicked()
                        {
                            self.panel = None;
                        }
                    },
                );
            }
        }
    }

    fn connections(&mut self, ui: &mut Ui, h: f32) {
        let t = self.theme;
        if !self.online {
            subtitle(ui, t, tr("Reconnect to Kepik before managing accounts."));
            return;
        }
        if let Some((_, op)) = self
            .accounts
            .request
            .as_ref()
            .filter(|(_, op)| op != "refresh_models")
        {
            let label = if op == "add_account" {
                tr("Check your browser for consent. Waiting for the provider…")
            } else if op == "preview_provider" {
                tr("Reading model catalog…")
            } else {
                tr("Waiting for Kepik…")
            };
            design::motion::waiting(ui, t, label);
            return;
        }
        if matches!(self.accounts.entry, Some(Entry::Provider(_))) {
            self.provider_editor(ui, h);
            return;
        }
        if self.accounts.entry.is_some() || self.accounts.managing() && !self.accounts.catalog {
            ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
            ScrollArea::vertical()
                .id_salt((
                    "provider",
                    &self.accounts.provider,
                    self.accounts.entry.is_some(),
                ))
                .auto_shrink([false, true])
                .animated(t.motion)
                .max_height(h)
                .show(ui, |ui| {
                    if !self.accounts.message.is_empty() {
                        subtitle(ui, t, &self.accounts.message);
                    }
                    if self.accounts.entry.is_some() {
                        self.connection_entry(ui);
                    } else {
                        self.manage_provider(ui);
                    }
                });
            return;
        }
        if !self.accounts.message.is_empty() {
            subtitle(ui, t, &self.accounts.message);
        }
        self.connection_list(ui, h);
    }

    fn connection_entry(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let plan = plan_info(&self.accounts.info, &self.accounts.provider);
        if let Some(entry) = &mut self.accounts.entry {
            let (secret, value) = match entry {
                Entry::Key(key) => (true, key),
                Entry::Model(id) => (false, id),
                Entry::Confirm { .. } => return self.confirm_removal(ui),
                Entry::Provider(_) => return,
            };
            let provider_label = providers(&self.accounts.info)
                .into_iter()
                .find(|p| p.id == self.accounts.provider)
                .map(|p| p.label)
                .unwrap_or_default();
            ui.label(
                RichText::new(provider_label).font(design::type_scale::emphasized(
                    design::type_scale::title_medium(),
                )),
            );
            if let Some(metadata) = plan {
                subtitle(ui,t,tr("Use the dedicated plan key. Check your plan’s overage settings before use."));
                if self.accounts.provider == "minimax-plan" {
                    subtitle(
                        ui,
                        t,
                        tr("After the included quota, MiniMax may use your remaining credits."),
                    );
                }
                if let Some(hint) = metadata["key_hint"].as_str().filter(|v| !v.is_empty()) {
                    subtitle(ui, t, &format!("{} · {hint}", tr("Plan key")));
                }
                if let Some(link) = metadata["manage_url"]
                    .as_str()
                    .filter(|s| s.starts_with("https://"))
                {
                    ui.hyperlink_to(tr("Manage plan"), link);
                }
            }
            let label = if !secret {
                tr("Exact model ID")
            } else if plan.is_some() {
                tr("Plan key")
            } else {
                tr("API key")
            };
            ui.add_space(6.);
            let opening = begin_entry(ui.ctx(), secret);
            let id = if secret {
                Id::new(KEY_FIELD)
            } else {
                Id::new(("manual-model", &self.accounts.provider))
            };
            let field = account_field(ui, t, id, label, value, "", secret);
            if opening {
                field.request_focus();
                field.scroll_to_me(None);
            }
            if secret {
                subtitle(ui,t,tr("Your Windows profile protects saved keys. If encryption is unavailable, the key stays in memory for this session."));
            }
            let valid = !value.trim().is_empty();
            ui.add_space(6.);
            let submit = ui
                .add_enabled_ui(valid, |ui| {
                    control(
                        ui,
                        t,
                        "",
                        if secret {
                            tr("Save key")
                        } else {
                            tr("Select model")
                        },
                        Kind::Primary,
                        vec2(ui.available_width(), 48.),
                    )
                })
                .inner
                .clicked()
                || (valid && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
            if submit {
                let v = value.trim().to_owned();
                self.accounts.entry = None;
                self.settings(if secret {
                    json!({"op":"save_key","provider":self.accounts.provider,"key":v})
                } else {
                    json!({"op":"connect","provider":self.accounts.provider,"model":v})
                });
            }
        }
    }
    fn connection_list(&mut self, ui: &mut Ui, h: f32) {
        let t = self.theme;
        let choosing = self.accounts.catalog;
        if choosing {
            self.model_switch_hint(ui, &self.accounts.provider);
            let source = self.accounts.provider.clone();
            self.catalog_refresh(ui, &source, true);
        }
        if !choosing {
            preferences::segments(
                ui,
                t,
                &mut self.accounts.filter,
                [(0, tr("All")), (1, tr("Plans")), (2, tr("Connected"))],
            );
        }
        let hint = if choosing {
            tr("Search models")
        } else {
            tr("Search providers")
        };
        preferences::search(ui, t, &mut self.accounts.query, hint);
        let query = self.accounts.query.trim().to_lowercase();
        let mut choice = None;
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        ScrollArea::vertical()
            .id_salt(("list", choosing, self.accounts.filter, &query))
            .animated(t.motion)
            .max_height((ui.available_height() - 4.).min(h - 52.).max(96.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if choosing {
                    if let Some(id) = self
                        .model_catalog(ui, &self.accounts.provider, &query, &[])
                        .filter(|_| !self.accounts.refreshing())
                    {
                        choice = Some(
                            json!({"op":"start","provider":self.accounts.provider,"model":id}),
                        );
                    }
                    return;
                }
                let rows = visible_providers(&self.accounts.info, self.accounts.filter, &query);
                let create =
                    self.accounts.info["custom_providers"] == true && self.accounts.filter == 0;
                if create
                    && control(
                        ui,
                        t,
                        ic::PLUS,
                        tr("Add custom provider"),
                        Kind::Tonal,
                        vec2(ui.available_width(), 46.),
                    )
                    .clicked()
                {
                    self.accounts.new_provider(ui.ctx());
                }
                if rows.is_empty() && !create {
                    subtitle(ui, t, tr("No matches. Try a shorter name."));
                }
                ui.spacing_mut().item_spacing.y = design::shape::GAP;
                for (i, provider) in rows.iter().enumerate() {
                    let edges = (i == 0, i + 1 == rows.len());
                    ui.push_id(&provider.id, |ui| {
                        if let Some(op) = provider_row(ui, t, &mut self.accounts, provider, edges) {
                            choice = Some(op);
                        }
                    });
                }
            });
        if let Some(request) = choice {
            if request["op"] == "start" && (self.locked() || self.threads.inspecting()) {
                self.accounts.message = tr("Finish this turn before switching.").into();
            } else {
                self.settings(request);
            }
        }
    }
}

fn visible_providers(info: &Value, filter: u8, query: &str) -> Vec<Provider> {
    providers(info)
        .into_iter()
        .filter(|p| {
            let plan = p.id == "chatgpt" || plan_info(info, &p.id).is_some();
            let connected = connected(info, &p.id);
            (filter != 1 || plan)
                && (filter != 2 || connected)
                && format!("{} {}", p.id, p.label)
                    .to_lowercase()
                    .contains(query)
        })
        .collect()
}

fn provider_row(
    ui: &mut Ui,
    t: Theme,
    accounts: &mut Accounts,
    p: &Provider,
    edges: (bool, bool),
) -> Option<Value> {
    let id = p.id.as_str();
    // Account mutations require the opaque ID of the chosen profile. Keep the
    // old key shortcuts only for providers without a list of profiles.
    let unprofiled = profiles(&accounts.info, id).is_empty();
    let saved = id != "zai"
        && unprofiled
        && custom::definition(&accounts.info, id).is_none()
        && has(&accounts.info, "saved", id);
    let shortcuts = unprofiled && (!p.key || has(&accounts.info, "keys", id));
    enum Secondary {
        Key,
        Model,
        Forget,
    }
    let actions = [
        (
            p.key && shortcuts,
            Secondary::Key,
            ic::KEY,
            tr("Change key"),
        ),
        (
            p.manual && shortcuts,
            Secondary::Model,
            ic::PENCIL,
            tr("Enter a model ID"),
        ),
        (saved, Secondary::Forget, ic::TRASH, tr("Forget saved key")),
    ];
    let count = actions.iter().filter(|(show, ..)| *show).count();
    let ctx = ui.ctx().clone();
    let edit = |accounts: &mut Accounts, entry| {
        accounts.provider = p.id.clone();
        accounts.entry = Some(entry);
        ctx.data_mut(|d| d.insert_temp(Id::new("account-entry-focus"), true));
    };
    let detail = accounts::provider_detail(p, &accounts.info);
    let item = preferences::Item {
        title: &p.label,
        detail: &detail,
        selected: None,
    };
    let response = item.show(ui, t, (edges.0, edges.1 && count == 0), |ui, center, _| {
        models::mark(ui, t, id, center);
    });
    if response.clicked() {
        accounts.provider = p.id.clone();
        accounts.message.clear();
        match id {
            "compatible" if accounts.info["can_import"] != true => {
                return Some(json!({"op":"connect","provider":id}))
            }
            "zai" => {
                // A discontinued provider can only be removed.
                accounts.entry = Some(Entry::Confirm {
                    op: "forget_key",
                    account_id: None,
                    label: p.label.clone(),
                });
            }
            // Refresh first: another client or auto-switch may have changed
            // the active profile while this list was open.
            _ => return Some(json!({"op":"status"})),
        }
    }
    if count > 0 {
        // Keep secondary actions outside the navigation hit target. A narrow
        // dialog still leaves the entire provider name and key source legible.
        Frame::NONE
            .fill(t.base)
            .corner_radius(design::shape::list(false, edges.1, 0., 0.))
            .inner_margin(4)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = design::shape::GAP;
                    let width = (ui.available_width() - design::shape::GAP * (count - 1) as f32)
                        / count as f32;
                    for (_, action, glyph, name) in actions.into_iter().filter(|(show, ..)| *show) {
                        let label = format!("{name} · {}", p.label);
                        let size = vec2(width, 40.);
                        let w = ui
                            .painter()
                            .layout_no_wrap(name.into(), design::type_scale::label_large(), t.text)
                            .size()
                            .x;
                        let response = if w + 44. <= width {
                            control(ui, t, glyph, name, Kind::Plain, size).on_hover_text(label)
                        } else {
                            design::icon_button(ui, t, glyph, &label, Kind::Plain, size)
                        };
                        if response.clicked() {
                            match action {
                                Secondary::Key => edit(accounts, Entry::Key(String::new())),
                                Secondary::Model => edit(accounts, Entry::Model(String::new())),
                                Secondary::Forget => {
                                    accounts.provider = p.id.clone();
                                    accounts.entry = Some(Entry::Confirm {
                                        op: "forget_key",
                                        account_id: None,
                                        label: p.label.clone(),
                                    });
                                }
                            }
                        }
                    }
                });
            });
    }
    None
}

fn plan_info<'a>(info: &'a Value, id: &str) -> Option<&'a Value> {
    info["presets"]
        .as_array()?
        .iter()
        .find(|p| p["id"] == id && p["plan"] == true)
}
pub(super) fn has(info: &Value, field: &str, id: &str) -> bool {
    info[field]
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v == id))
}
fn profiles<'a>(info: &'a Value, provider: &str) -> &'a [Value] {
    info["profiles"][provider]["accounts"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}
fn connected(info: &Value, provider: &str) -> bool {
    let rows = profiles(info, provider);
    if !rows.is_empty() {
        return rows.iter().any(|a| a["connected"] == true);
    }
    // Externally supplied API keys do not require a saved profile.
    match provider {
        "chatgpt" => info["connected"] == true,
        "openrouter" => info["router"] == true,
        "compatible" => info["can_import"] == true,
        id if custom::definition(info, id).is_some_and(|p| p["anonymous"] == true) => true,
        _ => has(info, "keys", provider),
    }
}
pub(super) fn can_choose_models(info: &Value, provider: &str) -> bool {
    let rows = profiles(info, provider);
    if rows.is_empty() {
        return connected(info, provider);
    }
    rows.iter()
        .any(|a| a["active"] == true && a["connected"] == true && a["exhausted"] != true)
}
pub(super) struct Provider {
    pub id: String,
    pub label: String,
    detail: String,
    key: bool,
    manual: bool,
}
pub(super) fn providers(info: &Value) -> Vec<Provider> {
    let mut list = Vec::new();
    let mut add = |id: &str, label: &str, detail: &str, key, manual| {
        list.push(Provider {
            id: id.into(),
            label: label.into(),
            detail: detail.into(),
            key,
            manual,
        });
    };
    add(
        "chatgpt",
        tr("ChatGPT plan"),
        tr("Sign in with an eligible ChatGPT plan"),
        false,
        false,
    );
    add(
        "openrouter",
        "OpenRouter",
        tr("Authorize a key with your OpenRouter credits"),
        false,
        false,
    );
    add(
        "openai",
        tr("OpenAI API"),
        tr("Separate API billing"),
        true,
        false,
    );
    add(
        "anthropic",
        tr("Anthropic API"),
        tr("Separate API billing"),
        true,
        false,
    );
    add("google", tr("Gemini API"), tr("Text only"), true, false);
    if has(info, "saved", "zai") {
        add(
            "zai",
            "Z.ai Coding Plan",
            tr("Unsupported here. Remove saved access."),
            false,
            false,
        );
    }
    if info["custom_providers"] != true
        || info["can_import"] == true
        || info["default_available"] == true
    {
        add(
            "compatible",
            tr("Compatible API"),
            tr("Configured Chat Completions server"),
            false,
            true,
        );
    }
    for p in info["presets"].as_array().into_iter().flatten() {
        if let (Some(id), Some(label), Some(origin)) =
            (p["id"].as_str(), p["label"].as_str(), p["origin"].as_str())
        {
            add(
                id,
                label,
                if p["plan"] == true {
                    tr("Coding subscription key")
                } else {
                    origin
                },
                true,
                true,
            );
        }
    }
    list
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_actions_are_based_on_the_daemon_snapshot() {
        let rows = providers(
            &json!({"connected":true,"registration":true,"router":true,"router_saved":true,
                "saved":["go"],"presets":[{"id":"go","label":"OpenCode Go","origin":"fixture"}]}),
        );
        assert_eq!(rows.iter().filter(|p| p.id == "chatgpt").count(), 1);
        assert_eq!(rows.iter().filter(|p| p.id == "openrouter").count(), 1);
        assert!(!rows
            .iter()
            .any(|p| matches!(p.id.as_str(), "usage" | "logout" | "forget_router")));
        assert!(rows.iter().any(|p| p.id == "go" && p.manual && p.key));
        assert!(!rows.iter().any(|p| p.id == "chatgpt" && p.key));
    }

    #[test]
    fn account_filters_retain_only_available_actions_and_search_provider_ids() {
        let info = json!({"connected":false,"keys":["openai","work"],"saved":["work"],
            "presets":[{"id":"work","label":"A coding plan","origin":"fixture","plan":true}]});
        let ids = |filter, query: &str| {
            visible_providers(&info, filter, query)
                .into_iter()
                .map(|p| p.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(1, ""), ["chatgpt", "work"]);
        assert_eq!(ids(2, ""), ["openai", "work"]);
        assert_eq!(ids(2, "work"), ["work"]);
        assert!(ids(1, "openai").is_empty());
        assert!(ids(0, "logout").is_empty());
    }

    #[test]
    fn a_saved_provider_keeps_three_secondary_actions_off_the_main_click_target() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let t = Theme::new(Color32::BLUE, false, false);
        t.apply(&ctx);
        let mut accounts = Accounts {
            info: json!({"keys":["work"], "saved":["work"],
                "presets":[{"id":"work","label":"Un fournisseur de modèles","origin":"https://example.test/api"}]}),
            ..Default::default()
        };
        let provider = visible_providers(&accounts.info, 2, "work").pop().unwrap();
        let mut point = Pos2::ZERO;
        for click in [false, true] {
            let mut input = RawInput::default();
            if click {
                input.events.push(Event::PointerMoved(point));
                for pressed in [true, false] {
                    input.events.push(Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
            let output = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let mut body = ui.new_child(
                        UiBuilder::new()
                            .max_rect(Rect::from_min_size(ui.max_rect().min, vec2(344., 260.))),
                    );
                    let ui = &mut body;
                    let op = provider_row(ui, t, &mut accounts, &provider, (true, true));
                    assert!(op.is_none());
                    assert!(ui.min_rect().width() <= 344.5, "{:?}", ui.min_rect());
                });
            });
            let center = |icon: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Text(txt) if txt.galley.job.text == icon => {
                            Some(txt.pos + txt.galley.size() * 0.5)
                        }
                        _ => None,
                    })
                    .expect("visible account action")
            };
            point = center(ic::KEY);
            assert!(point.x + 40. < center(ic::PENCIL).x);
            assert!(center(ic::PENCIL).x + 40. < center(ic::TRASH).x);
        }
        assert_eq!(accounts.provider, "work");
        assert!(matches!(accounts.entry, Some(Entry::Key(_))));
    }
}

#[cfg(test)]
mod motion_tests {
    use super::*;

    #[test]
    fn page_body_follows_depth_without_changing_parent_bounds() {
        let ctx = Context::default();
        let frame = |time, depth, enabled| {
            let mut motion = PageMotion::STILL;
            let _ = ctx.run(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    motion = transition(ctx, Id::new(depth), depth, enabled);
                    CentralPanel::default().show(ctx, |ui| {
                        let mut area = ui.new_child(UiBuilder::new());
                        let left = area.max_rect().left();
                        motion.body(&mut area, |body| {
                            let (rect, hit) =
                                body.allocate_exact_size(vec2(120., 40.), Sense::click());
                            assert_eq!(rect, hit.rect);
                            assert!((rect.left() - left - motion.shift).abs() < 0.1);
                        });
                        assert!((area.min_rect().width() - 120.).abs() < 0.1);
                    });
                },
            );
            motion
        };
        assert_eq!(frame(0., 0, true), PageMotion::STILL);
        assert_eq!(frame(1., 1, true).shift, 20.);
        assert!((1.0..18.0).contains(&frame(1.1, 1, true).shift));
        assert_eq!(frame(1.4, 1, true), PageMotion::STILL);
        assert_eq!(frame(2., 0, true).shift, -20.);
        assert_eq!(frame(2.01, 1, true), PageMotion::STILL);
        assert_eq!(frame(3., 0, false), PageMotion::STILL);
    }

    #[test]
    fn page_fade_is_brief_and_stops_on_back_or_reduced_motion() {
        let ctx = Context::default();
        let frame = |time, page, enabled| {
            let mut alpha = 0.;
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                alpha = transition(ctx, Id::new(page), 0, enabled).alpha
            });
            alpha
        };
        assert_eq!(frame(0., "settings", true), 1.);
        assert_eq!(frame(1., "display", true), 0.75);
        assert!((0.93..0.95).contains(&frame(1.07, "display", true)));
        assert_eq!(frame(1.15, "display", true), 1.);
        assert_eq!(frame(2., "settings", true), 0.75);
        assert_eq!(frame(2.04, "display", true), 1.);
        assert_eq!(frame(3., "settings", false), 1.);
        assert_eq!(frame(3.01, "settings", true), 1.);
    }
}

#[cfg(test)]
mod popover_tests {
    use super::*;

    fn test_app(ctx: &Context) -> (Desktop, bridge::fixture::Peer) {
        let (bridge, peer) = bridge::fixture::pair();
        design::fonts(ctx);
        let mut app = Desktop::with_bridge(ctx, None, bridge, Preferences::default());
        app.online = true;
        app.theme.motion = false;
        app.theme.apply(ctx);
        app.session = "s_pop".into();
        app.model = "openai/gpt-5".into();
        app.route = "OpenAI API".into();
        app.effort = effort::Effort::from_snapshot(&json!({
            "session_id": "s_pop",
            "model": "openai/gpt-5",
            "supported": true,
            "effort": "medium",
            "override": "medium",
            "levels": ["low", "medium", "high"]
        }));
        app.accounts.info = json!({
            "default_available": true,
            "default_model": "openai/gpt-5",
            "keys": ["openai"]
        });
        (app, peer)
    }

    fn run_frame(ctx: &Context, app: &mut Desktop, size: Vec2, events: Vec<Event>) -> FullOutput {
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        ctx.run(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| app.workspace(ui));
                app.modal(ctx);
            },
        )
    }

    fn click_pos(ctx: &Context, app: &mut Desktop, size: Vec2, pos: Pos2) -> FullOutput {
        run_frame(
            ctx,
            app,
            size,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        run_frame(
            ctx,
            app,
            size,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        )
    }

    fn press_esc(ctx: &Context, app: &mut Desktop, size: Vec2) -> FullOutput {
        run_frame(
            ctx,
            app,
            size,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        run_frame(
            ctx,
            app,
            size,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        )
    }

    fn elevated_surface_rect(
        out: &FullOutput,
        fill: Color32,
        radius: Option<CornerRadius>,
        stroke: Option<Color32>,
    ) -> Option<Rect> {
        out.shapes.iter().find_map(|s| {
            let Shape::Vec(items) = &s.shape else {
                return None;
            };
            let has_shadow = items
                .iter()
                .any(|item| matches!(item, Shape::Rect(r) if r.blur_width > 0.));
            if !has_shadow {
                return None;
            }
            items.iter().find_map(|item| match item {
                Shape::Rect(r)
                    if r.fill == fill
                        && radius.is_none_or(|rad| r.corner_radius == rad)
                        && stroke.is_none_or(|col| r.stroke.color == col) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
        })
    }

    fn composer_has_or_queued_focus(ctx: &Context, app: &Desktop) -> bool {
        app.focus || ctx.memory(|m| m.has_focus(Id::new(("prompt", &app.session))))
    }

    fn has_fullscreen_scrim(out: &FullOutput, screen: Rect, t: Theme) -> bool {
        let scrim = t.scrim.gamma_multiply(0.32);
        out.shapes.iter().any(|s| match &s.shape {
            Shape::Rect(r) => {
                (r.rect.width() - screen.width()).abs() < 2.
                    && (r.rect.height() - screen.height()).abs() < 2.
                    && r.fill == scrim
            }
            _ => false,
        })
    }

    #[test]
    fn composer_popovers_anchor_above_triggers_without_scrim_and_clamp_in_compact_viewports() {
        for size in [vec2(1230., 810.), vec2(460., 530.)] {
            let ctx = Context::default();
            let (mut app, _peer) = test_app(&ctx);
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let safe = screen.shrink(9.);

            // Initial frame populates all three composer trigger anchors.
            run_frame(&ctx, &mut app, size, vec![]);
            let anchors = [
                (Panel::Folder, app.folder_anchor.expect("folder anchor")),
                (Panel::Models, app.model_anchor.expect("model anchor")),
                (Panel::Effort, app.effort_anchor.expect("effort anchor")),
            ];

            for (expected, anchor) in anchors {
                click_pos(&ctx, &mut app, size, anchor.center());
                assert_eq!(app.panel, Some(expected), "size={size:?}");
                run_frame(&ctx, &mut app, size, vec![]);
                let out = run_frame(&ctx, &mut app, size, vec![]);
                assert!(
                    !has_fullscreen_scrim(&out, screen, app.theme),
                    "{expected:?} must not render a full-screen dark scrim"
                );
                let rect = elevated_surface_rect(
                    &out,
                    app.theme.raised,
                    Some(CornerRadius::same(design::shape::LARGE_PLUS)),
                    Some(app.theme.outline),
                )
                .unwrap_or_else(|| panic!("missing elevated popover container for {expected:?}"));
                assert!(
                    (rect.bottom() - anchor.bottom()).abs() <= 1. && rect.top() < anchor.top(),
                    "{expected:?} should fuse to trigger bottom and expand upward: popover={rect:?}, anchor={anchor:?}"
                );
                assert!(
                    safe.contains_rect(rect),
                    "{expected:?} overflowed viewport {size:?}: popover={rect:?}, safe={safe:?}"
                );

                // Clicking the fused close control in the bottom strip toggles the popover closed.
                let close_pt = match expected {
                    Panel::Models => pos2(rect.right() - 28., anchor.center().y),
                    _ => anchor.center(),
                };
                click_pos(&ctx, &mut app, size, close_pt);
                assert_eq!(
                    app.panel, None,
                    "{expected:?} should toggle closed via fused bottom trigger"
                );
                assert!(
                    composer_has_or_queued_focus(&ctx, &app),
                    "closing {expected:?} should restore composer focus"
                );
                // Allow egui to retire the closed foreground Area layer before the next trigger click.
                run_frame(&ctx, &mut app, size, vec![]);
            }
        }
    }

    #[test]
    fn composer_popover_outside_click_and_escape_step_back_and_close() {
        let size = vec2(920., 680.);
        let ctx = Context::default();
        let (mut app, mut peer) = test_app(&ctx);
        run_frame(&ctx, &mut app, size, vec![]);

        // 1. Clicking outside Folder popover closes it cleanly.
        let folder = app.folder_anchor.unwrap();
        click_pos(&ctx, &mut app, size, folder.center());
        assert_eq!(app.panel, Some(Panel::Folder));
        run_frame(&ctx, &mut app, size, vec![]);
        click_pos(&ctx, &mut app, size, pos2(20., 20.));
        assert_eq!(app.panel, None);
        assert!(composer_has_or_queued_focus(&ctx, &app));

        // 2. Pressing Esc closes Effort popover cleanly.
        let effort = app.effort_anchor.unwrap();
        click_pos(&ctx, &mut app, size, effort.center());
        assert_eq!(app.panel, Some(Panel::Effort));
        run_frame(&ctx, &mut app, size, vec![]);
        press_esc(&ctx, &mut app, size);
        assert_eq!(app.panel, None);
        assert!(composer_has_or_queued_focus(&ctx, &app));

        // 3. Multi-source Model popover: Esc steps back from model list to source list,
        //    then a second Esc closes it and restores composer focus.
        let model = app.model_anchor.unwrap();
        click_pos(&ctx, &mut app, size, model.center());
        assert_eq!(app.panel, Some(Panel::Models));
        assert!(app.picker.source.is_none());
        app.picker.source = Some("openai".into());
        app.accounts.models = vec![json!({"id": "openai/gpt-5"})];
        run_frame(&ctx, &mut app, size, vec![]);
        let out = run_frame(&ctx, &mut app, size, vec![]);
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(txt) if txt.galley.job.text == ic::ARROW_LEFT
        )));
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(txt) if txt.galley.job.text == tr("Add connection")
        )));
        press_esc(&ctx, &mut app, size);
        assert_eq!(app.panel, Some(Panel::Models));
        assert!(app.picker.source.is_none());
        press_esc(&ctx, &mut app, size);
        assert_eq!(app.panel, None);
        assert!(composer_has_or_queued_focus(&ctx, &app));

        // 4. Single-source Model popover hides Back button, shows Add connection,
        //    and closes directly on a single Esc.
        app.accounts.info = json!({"default_available": true, "default_model": "openai/gpt-5"});
        click_pos(&ctx, &mut app, size, model.center());
        assert_eq!(app.panel, Some(Panel::Models));
        assert_eq!(app.picker.source.as_deref(), Some(""));
        let (id, method, _) = peer.next().expect("models request");
        assert_eq!(method, "models");
        peer.reply(id, &method, Ok(json!({"models": [{"id": "openai/gpt-5"}]})));
        app.receive(&ctx);
        run_frame(&ctx, &mut app, size, vec![]);
        let out = run_frame(&ctx, &mut app, size, vec![]);
        assert!(!out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(txt) if txt.galley.job.text == ic::ARROW_LEFT
        )));
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(txt) if txt.galley.job.text == tr("Add connection")
        )));
        press_esc(&ctx, &mut app, size);
        assert_eq!(app.panel, None);
        assert!(composer_has_or_queued_focus(&ctx, &app));
    }

    #[test]
    fn popover_unfold_motion_blooms_upward_and_respects_reduced_motion() {
        let ctx = Context::default();
        let step = |time: f64, open: Option<Panel>, motion: bool| {
            let mut result = (0., 0.);
            let _ = ctx.run(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| match open {
                    Some(panel) => result = sample_popover_motion(ctx, panel, motion),
                    None => reset_popover_motion(ctx),
                },
            );
            result
        };
        assert_eq!(step(0.0, None, true), (0., 0.));
        // Frame 1 starts from 0 (shifted down toward trigger) and blooms smoothly upward.
        assert_eq!(step(1.0, Some(Panel::Folder), true), (0., 0.));
        let (k_mid, alpha_mid) = step(1.05, Some(Panel::Folder), true);
        assert!((0.3..1.05).contains(&k_mid), "k_mid={k_mid}");
        assert!((0.5..=1.0).contains(&alpha_mid), "alpha_mid={alpha_mid}");
        assert_eq!(step(2.0, Some(Panel::Folder), true), (1., 1.));

        // Switching directly to another popover restarts the bloom cleanly.
        assert_eq!(step(2.1, Some(Panel::Models), true), (0., 0.));
        let (k_next, _) = step(2.15, Some(Panel::Models), true);
        assert!(k_next > 0.3, "k_next={k_next}");

        // Reduced motion snaps immediately to rest.
        assert_eq!(step(2.2, None, false), (0., 0.));
        assert_eq!(step(2.3, Some(Panel::Effort), false), (1., 1.));
    }

    #[test]
    fn m3e_compliance_waiting_indicator_and_advanced_disclosure() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let (mut app, _peer) = test_app(&ctx);
        app.project = Some(PathBuf::from("demo"));
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(720., 640.));

        // 1. Folder attachment import renders Kepik's morphing M3E waiting mesh.
        let (_tx, rx) = std::sync::mpsc::channel();
        app.importing = Some(rx);
        app.panel = Some(Panel::Folder);
        run_frame(&ctx, &mut app, screen.size(), vec![]);
        let out = run_frame(&ctx, &mut app, screen.size(), vec![]);
        assert!(out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Mesh(_))));
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(txt) if txt.galley.job.text == tr("Copying attachments…")
        )));
        app.importing = None;
        app.panel = None;

        // 2. True modal renders on elevated t.raised surface with a 32% scrim, and the
        //    Advanced disclosure row exposes AccessKit expanded state and toggles cleanly.
        app.panel = Some(Panel::Project);
        run_frame(&ctx, &mut app, screen.size(), vec![]);
        let out = run_frame(&ctx, &mut app, screen.size(), vec![]);
        let t = app.theme;
        assert!(has_fullscreen_scrim(&out, screen, t));
        assert!(elevated_surface_rect(&out, t.raised, None, None).is_some());
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let adv = tree
            .nodes
            .iter()
            .find_map(|(_, n)| (n.label() == Some(tr("Advanced"))).then_some(n))
            .expect("Advanced disclosure button in AccessKit tree");
        assert_eq!(adv.is_expanded(), Some(false));
        let bounds = adv.bounds().expect("Advanced bounds");
        let pos = pos2(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        );
        click_pos(&ctx, &mut app, screen.size(), pos);
        assert!(app.advanced_access_open);
        let out = run_frame(&ctx, &mut app, screen.size(), vec![]);
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let adv = tree
            .nodes
            .iter()
            .find_map(|(_, n)| (n.label() == Some(tr("Advanced"))).then_some(n))
            .expect("Advanced disclosure button after expand");
        assert_eq!(adv.is_expanded(), Some(true));
    }

    #[test]
    fn wide_settings_uses_two_column_rail_pinned_preview_and_standardized_exit_dialog() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let (mut app, _peer) = test_app(&ctx);
        let size = vec2(900., 760.);

        // 1. Wide desktop Settings opens 2-column rail defaulting to Appearance with pinned Preview.
        app.panel = Some(Panel::Settings);
        run_frame(&ctx, &mut app, size, vec![]);
        let out = run_frame(&ctx, &mut app, size, vec![]);
        let t = app.theme;
        let has = |label: &str| {
            out.shapes.iter().any(|s| match &s.shape {
                Shape::Text(txt) => txt.galley.job.text == label,
                _ => false,
            })
        };
        assert!(has(tr("Appearance")));
        assert!(has(tr("Conversation")));
        assert!(has(tr("Project and tools")));
        assert!(has(tr("Accounts & models")));
        assert!(has(tr("Edit shortcuts")));
        assert!(has(tr("Updates")));
        assert!(has(tr("Preview")));
        assert!(!has(tr("Quick settings")));
        assert!(!has(tr("Kepik updates")));

        // Clicking Updates in the left rail opens the dedicated Updates tab.
        let updates_btn = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(txt) if txt.galley.job.text == tr("Updates") => {
                    Some(txt.pos + txt.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("Updates rail item");
        click_pos(&ctx, &mut app, size, updates_btn);
        assert_eq!(app.panel, Some(Panel::Updates));
        let out = run_frame(&ctx, &mut app, size, vec![]);
        assert!(out.shapes.iter().any(|s| match &s.shape {
            Shape::Text(txt) => txt.galley.job.text == tr("Release channel"),
            _ => false,
        }));

        // Modal expands up to 760px on wide viewports and Esc closes cleanly.
        let modal_rect = elevated_surface_rect(&out, t.raised, None, None).expect("settings modal");
        assert!((modal_rect.width() - 760.).abs() < 2., "{modal_rect:?}");
        press_esc(&ctx, &mut app, size);
        assert_eq!(app.panel, None);

        // 2. Exit confirmation dialog right-aligns [Keep open (Soft)] [Close (Error)].
        app.panel = Some(Panel::Exit);
        run_frame(&ctx, &mut app, size, vec![]);
        let out = run_frame(&ctx, &mut app, size, vec![]);
        let text_rect = |label: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(txt) if txt.galley.job.text == label => {
                        Some(Rect::from_min_size(txt.pos, txt.galley.size()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label:?}"))
        };
        let keep = text_rect(tr("Keep open"));
        let close = text_rect(tr("Close"));
        assert!(keep.right() < close.left());
        assert!(out.shapes.iter().any(|s| match &s.shape {
            Shape::Rect(r) => r.fill == t.error && r.rect.contains(close.center()),
            _ => false,
        }));
    }

    #[test]
    fn outgoing_never_clones_while_open_and_animates_modal_and_popover_exits() {
        let ctx = Context::default();
        let (mut app, _peer) = test_app(&ctx);
        app.theme.motion = true;
        app.prefs.reduce_motion = false;
        app.theme.apply(&ctx);
        let size = vec2(900., 760.);
        let mut t = 0.0;
        let mut step = |app: &mut Desktop, dt: f64, events: Vec<Event>| {
            t += dt;
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            ctx.run(
                RawInput {
                    time: Some(t),
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| app.workspace(ui));
                    app.modal(ctx);
                },
            )
        };

        // Warmup frame populates anchors.
        step(&mut app, 0.05, vec![]);

        // 1. Open Settings modal: zero Outgoing cloning while modal stays open.
        app.panel = Some(Panel::Settings);
        for _ in 0..8 {
            step(&mut app, 0.05, vec![]);
            assert!(
                app.outgoing.is_none(),
                "open modal must not clone Outgoing every frame"
            );
        }

        // 2. Switch Settings -> History (Modal A -> Modal B): captures outgoing Settings once.
        app.panel = Some(Panel::History);
        step(&mut app, 0.02, vec![]);
        assert_eq!(
            app.outgoing.as_ref().map(|o| o.panel),
            Some(Panel::Settings)
        );
        for _ in 0..10 {
            step(&mut app, 0.05, vec![]);
        }
        assert!(app.outgoing.is_none());

        // 3. Close History via Esc (Path 1): captures outgoing History and animates out.
        step(
            &mut app,
            0.02,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(app.panel, None);
        assert_eq!(app.outgoing.as_ref().map(|o| o.panel), Some(Panel::History));
        for _ in 0..10 {
            step(&mut app, 0.05, vec![]);
        }
        assert!(app.outgoing.is_none());

        // 4. Open Models popover, populate models, and dismiss via close_popover() (Path 2).
        app.panel = Some(Panel::Models);
        app.picker.source = Some("openai".into());
        app.accounts.models = vec![json!({"id": "openai/gpt-5"})];
        for _ in 0..8 {
            step(&mut app, 0.05, vec![]);
            assert!(app.outgoing.is_none());
        }
        app.close_popover();
        assert!(app.accounts.models.is_empty());
        assert!(app.picker.source.is_none());
        let out_exit = step(&mut app, 0.02, vec![]);
        assert_eq!(app.outgoing.as_ref().map(|o| o.panel), Some(Panel::Models));
        fn has_text(shape: &Shape, needle: &str) -> bool {
            match shape {
                Shape::Text(txt) => txt.galley.job.text.contains(needle),
                Shape::Vec(items) => items.iter().any(|s| has_text(s, needle)),
                _ => false,
            }
        }
        assert!(out_exit
            .shapes
            .iter()
            .any(|s| has_text(&s.shape, tr("Add connection"))));
        for _ in 0..10 {
            step(&mut app, 0.05, vec![]);
        }
        assert!(app.outgoing.is_none());

        // 5. Missing anchor fallback for Models uses full target width instead of (120x36).
        let geo = popover_geometry(
            Panel::Models,
            None,
            Rect::from_min_size(Pos2::ZERO, size),
            320.,
        );
        assert!((geo.start_rect.width() - geo.target_rect.width()).abs() < 1.0);
    }
}
