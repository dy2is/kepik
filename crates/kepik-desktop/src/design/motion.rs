//! Material motion for the desktop. Sample elapsed time, not frame counts.
use super::Theme;
use egui::{
    vec2, Area, Color32, Context, CornerRadius, Frame, Id, Key, Mesh, Modifiers, Order, Pos2, Rect,
    Response, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use std::f32::consts::TAU;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spring {
    FastSpatial,
    Spatial,
    FastEffects,
    Effects,
}

/// Returns true when the viewport is currently minimized.
pub fn is_window_minimized(ctx: &Context) -> bool {
    ctx.input(|i| i.viewport().minimized == Some(true))
}

/// Schedule a repaint only when the window is visible (not minimized).
pub fn request_repaint_if_visible(ctx: &Context, after: Option<Duration>) {
    if is_window_minimized(ctx) {
        return;
    }
    match after {
        Some(delay) => ctx.request_repaint_after(delay),
        None => ctx.request_repaint(),
    }
}

/// A deadline can lose its wake to an earlier repaint in the same pass.
/// Re-arm it whenever the timed state is drawn, until it actually expires.
pub fn before_deadline(ctx: &Context, until: f64) -> bool {
    let remaining = ctx.input(|i| until - i.time);
    if remaining > 0. {
        request_repaint_if_visible(ctx, Some(Duration::from_secs_f64(remaining)));
        true
    } else {
        false
    }
}

#[derive(Clone, Copy)]
struct Motion {
    spring: Spring,
    target: f32,
    x: f32,
    velocity: f32,
    time: f64,
    frame: u64,
}

// egui's temporary widget data lives until shutdown. Store the springs together
// so scrolling through new rows does not leave a boxed Motion per property.
#[derive(Clone, Default)]
struct Springs {
    frame: u64,
    entries: egui::IdMap<Motion>,
}

impl Springs {
    fn sample_state(&mut self, id: Id, rest: Motion) -> &mut Motion {
        if self.frame != rest.frame {
            self.frame = rest.frame;
            // A control returning after a missed frame starts at rest. Keep
            // the previous frame through every layout pass of this one.
            self.entries.retain(|_, m| rest.frame <= m.frame + 1);
        }
        self.entries.entry(id).or_insert(rest)
    }
}

// Exact damped oscillator for unit mass. The critical case is the limit
// of sin(w*t)/w at w = 0. Keep velocity when the destination changes.
fn step(x: f32, velocity: f32, dt: f32, damping: f32, stiffness: f32) -> (f32, f32) {
    let decay = damping * stiffness.sqrt();
    let frequency = (stiffness * (1. - damping * damping)).sqrt();
    let (sin, cos) = if frequency == 0. {
        (dt, 1.)
    } else {
        let (s, c) = (frequency * dt).sin_cos();
        (s / frequency, c)
    };
    let envelope = (-decay * dt).exp();
    (
        envelope * (x * cos + (velocity + decay * x) * sin),
        envelope * (velocity * cos - (stiffness * x + decay * velocity) * sin),
    )
}

impl Spring {
    // AndroidX Material 3 ExpressiveMotionTokens, damping ratio and stiffness.
    fn parameters(self) -> (f32, f32) {
        match self {
            Self::FastSpatial => (0.6, 800.),
            Self::Spatial => (0.8, 380.),
            Self::FastEffects => (1., 3800.),
            Self::Effects => (1., 1600.),
        }
    }

    /// Distance still to travel for an uninterrupted entrance from rest.
    pub fn remaining(self, elapsed: f32) -> f32 {
        let (damping, stiffness) = self.parameters();
        step(1., 0., elapsed, damping, stiffness).0
    }

    /// Continuous spring sampler for scalar targets (such as normalized
    /// segment indices). Preserves velocity across interruptions and snaps
    /// immediately when motion is reduced or after a missed frame.
    pub fn sample_value(self, ctx: &Context, id: Id, target: f32, motion: bool) -> f32 {
        let (time, viewport) = ctx.input(|i| (i.time, i.raw.viewport_id));
        let frame = ctx.cumulative_frame_nr_for(viewport);
        let rest = Motion {
            spring: self,
            target,
            x: target,
            velocity: 0.,
            time,
            frame,
        };
        let (value, active) = ctx.data_mut(|d| {
            let springs = d.get_temp_mut_or_default::<Springs>(viewport.0);
            let m = springs.sample_state(id, rest);
            if !motion || time < m.time {
                *m = rest;
                return (target, false);
            }
            if m.x != m.target || m.velocity != 0. {
                let (damping, stiffness) = m.spring.parameters();
                let dt = (time - m.time).min(1.) as f32;
                let (x, v) = step(m.x - m.target, m.velocity, dt, damping, stiffness);
                m.x = m.target + x;
                m.velocity = v;
            }
            if (m.x - target).abs() < 0.001 && m.velocity.abs() < 0.02 {
                *m = rest;
                return (target, false);
            }
            *m = Motion {
                x: m.x,
                velocity: m.velocity,
                ..rest
            };
            (m.x, true)
        });
        if active {
            request_repaint_if_visible(ctx, None);
        }
        value
    }

    /// Each property needs a distinct, stable id. Effects are bounded.
    /// Only spatial values can travel past the endpoint.
    pub fn sample(self, ctx: &Context, id: Id, on: bool, motion: bool) -> f32 {
        let value = self.sample_value(ctx, id, if on { 1. } else { 0. }, motion);
        match self {
            Self::FastSpatial | Self::Spatial => value,
            Self::FastEffects | Self::Effects => value.clamp(0., 1.),
        }
    }
}

/// Keep very short clicks and keyboard activations visible. This holds only
/// the painted shape, never the action, focus, layout or pointer response.
pub fn press(r: &Response, motion: bool) -> f32 {
    let ctx = &r.ctx;
    let now = ctx.input(|i| i.time);
    let stamp = r.id.with("press-until").with(ctx.viewport_id());
    let clicked = r.clicked();
    let pulse = ctx.data_mut(|d| {
        if motion && r.enabled() {
            if clicked {
                d.insert_temp(stamp, now + 0.06);
            }
            if d.get_temp::<f64>(stamp).is_some_and(|end| now < end) {
                return true;
            }
        }
        d.remove::<f64>(stamp);
        false
    });
    if pulse {
        request_repaint_if_visible(ctx, None);
    }
    let down = r.is_pointer_button_down_on() || pulse;
    Spring::Effects.sample(ctx, r.id.with("press-shape"), down, motion)
}

/// The same disclosure mark turns in place in history and the transcript.
pub fn chevron(painter: &egui::Painter, center: egui::Pos2, openness: f32, color: Color32) {
    let axis = Vec2::angled(openness * std::f32::consts::FRAC_PI_2);
    let base = center - 2. * axis;
    let wing = 4. * axis.rot90();
    painter.line(
        vec![base - wing, center + 2. * axis, base + wing],
        egui::Stroke::new(1.8_f32, color),
    );
}

// AndroidX LoadingIndicator timing. Use a soft burst, scallop, rounded
// pentagon and oval sized for a desktop status row.
fn contour(angle: f32, index: usize) -> f32 {
    match index % 4 {
        0 => 0.86 + 0.14 * (8. * angle).cos(),
        1 => 0.84 + 0.16 * (4. * angle).cos(),
        2 => 0.91 + 0.09 * (5. * angle).cos(),
        _ => 0.83 + 0.17 * (2. * angle).cos(),
    }
}

fn indicator(ui: &mut Ui, t: Theme) {
    let (rect, _) = ui.allocate_exact_size(vec2(32., 32.), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let time = if t.motion {
        request_repaint_if_visible(ui.ctx(), Some(Duration::from_millis(32)));
        ui.input(|i| i.time)
    } else {
        0.
    };
    let phase = (time / 0.65).rem_euclid(4.) as f32;
    let index = phase as usize;
    let (offset, _) = step(-1., 0., phase.fract() * 0.65, 0.6, 200.);
    let mix = (1. + offset).clamp(0., 1.);
    let rotation = TAU * ((index as f32 + mix) / 4. + (time / 4.666).fract() as f32);
    // The contours are star-shaped, so a triangle fan follows the concave
    // edges too. Feather the outermost physical pixel.
    const COUNT: u32 = 72;
    let center = rect.center();
    let feather = 1. / ui.painter().pixels_per_point();
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(1 + 2 * COUNT as usize);
    mesh.reserve_triangles(3 * COUNT as usize);
    mesh.colored_vertex(center, t.primary);
    for i in 0..COUNT {
        let angle = TAU * i as f32 / COUNT as f32;
        let radius = 13. * egui::lerp(contour(angle, index)..=contour(angle, index + 1), mix);
        let ray = Vec2::angled(angle + rotation);
        mesh.colored_vertex(center + ray * (radius - feather), t.primary);
        mesh.colored_vertex(center + ray * radius, Color32::TRANSPARENT);
        let a = 1 + 2 * i;
        let b = 1 + 2 * ((i + 1) % COUNT);
        mesh.add_triangle(0, a, b);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
    ui.painter().add(mesh);
}

/// Keep the reason for waiting visible, including with reduced motion.
pub fn waiting(ui: &mut Ui, t: Theme, label: &str) {
    ui.horizontal(|ui| {
        indicator(ui, t);
        ui.add(egui::Label::new(egui::RichText::new(label).color(t.muted)).wrap());
    });
}

/// Paired spatial and effects springs for symmetric enter/exit animations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresenceSpec {
    pub enter_spatial: Spring,
    pub enter_effects: Spring,
    pub exit_spatial: Spring,
    pub exit_effects: Spring,
}

impl PresenceSpec {
    pub const FAST: Self = Self {
        enter_spatial: Spring::FastSpatial,
        enter_effects: Spring::FastEffects,
        exit_spatial: Spring::FastEffects,
        exit_effects: Spring::FastEffects,
    };

    pub const STANDARD: Self = Self {
        enter_spatial: Spring::Spatial,
        enter_effects: Spring::Effects,
        exit_spatial: Spring::FastEffects,
        exit_effects: Spring::FastEffects,
    };

    pub const POPOVER: Self = Self {
        enter_spatial: Spring::FastSpatial,
        enter_effects: Spring::FastEffects,
        exit_spatial: Spring::FastEffects,
        exit_effects: Spring::FastEffects,
    };
}

/// Sampled mount/visibility state for a symmetrically animated UI element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Presence {
    pub spatial: f32,
    pub effects: f32,
    pub active: bool,
    pub mounted: bool,
    pub interactive: bool,
}

#[derive(Clone, Copy)]
struct PresenceState {
    spatial_x: f32,
    spatial_v: f32,
    effects_x: f32,
    effects_v: f32,
    target: f32,
    time: f64,
    frame: u64,
    spec: PresenceSpec,
    cached: Presence,
}

impl Presence {
    /// Retire interaction without egui's extra disabled tint. Preserve the
    /// parent's fade and clipping when this is a nested transition.
    pub fn apply(self, ui: &mut Ui) {
        let opacity = ui.opacity() * self.effects;
        if !self.interactive {
            ui.disable();
        }
        ui.set_opacity(opacity);
    }

    pub const HIDDEN: Self = Self {
        spatial: 0.,
        effects: 0.,
        active: false,
        mounted: false,
        interactive: false,
    };

    const SETTLED: Self = Self {
        spatial: 1.,
        effects: 1.,
        active: true,
        mounted: true,
        interactive: true,
    };

    /// Sample enter/exit progress for `id`.
    ///
    /// Closed & unmounted widgets cost zero state and zero repaints.
    pub fn sample(ctx: &Context, id: Id, open: bool, motion: bool, spec: PresenceSpec) -> Self {
        let id = id.with(ctx.viewport_id());
        let minimized = is_window_minimized(ctx);
        if !motion || minimized {
            if !open {
                ctx.data_mut(|d| d.remove::<PresenceState>(id));
                return Self::HIDDEN;
            }
            let time = ctx.input(|i| i.time);
            let frame = ctx.cumulative_frame_nr();
            ctx.data_mut(|d| {
                d.insert_temp(
                    id,
                    PresenceState {
                        spatial_x: 1.,
                        spatial_v: 0.,
                        effects_x: 1.,
                        effects_v: 0.,
                        target: 1.,
                        time,
                        frame,
                        spec,
                        cached: Self::SETTLED,
                    },
                );
            });
            return Self::SETTLED;
        }

        let time = ctx.input(|i| i.time);
        let frame = ctx.cumulative_frame_nr();
        let target = if open { 1. } else { 0. };

        let (result, repaint) = ctx.data_mut(|d| {
            let Some(mut state) = d.get_temp::<PresenceState>(id) else {
                if !open {
                    // Fast-path: closed & unmounted costs zero allocations and zero repaints.
                    return (Self::HIDDEN, false);
                }
                // Enter from unmounted always starts cleanly at 0 -> 1.
                let seeded = Presence {
                    spatial: 0.,
                    effects: 0.,
                    active: true,
                    mounted: true,
                    interactive: true,
                };
                d.insert_temp(
                    id,
                    PresenceState {
                        spatial_x: 0.,
                        spatial_v: 0.,
                        effects_x: 0.,
                        effects_v: 0.,
                        target: 1.,
                        time,
                        frame,
                        spec,
                        cached: seeded,
                    },
                );
                return (seeded, true);
            };

            if frame == state.frame && (state.target >= 0.5) == open {
                return (state.cached, !is_settled(&state));
            }

            if frame > state.frame + 1 || time < state.time {
                if !open {
                    d.remove::<PresenceState>(id);
                    return (Self::HIDDEN, false);
                }
                d.insert_temp(
                    id,
                    PresenceState {
                        spatial_x: 1.,
                        spatial_v: 0.,
                        effects_x: 1.,
                        effects_v: 0.,
                        target: 1.,
                        time,
                        frame,
                        spec,
                        cached: Self::SETTLED,
                    },
                );
                return (Self::SETTLED, false);
            }

            let dt = if frame == state.frame {
                0.
            } else {
                (time - state.time).clamp(0., 1.) as f32
            };

            if dt > 0. {
                let prev_open = state.target >= 0.5;
                let (spatial_spring, effects_spring) = if prev_open {
                    (state.spec.enter_spatial, state.spec.enter_effects)
                } else {
                    (state.spec.exit_spatial, state.spec.exit_effects)
                };
                if state.spatial_x != state.target || state.spatial_v != 0. {
                    let (damping, stiffness) = spatial_spring.parameters();
                    let (dx, v) = step(
                        state.spatial_x - state.target,
                        state.spatial_v,
                        dt,
                        damping,
                        stiffness,
                    );
                    state.spatial_x = state.target + dx;
                    state.spatial_v = v;
                }
                if state.effects_x != state.target || state.effects_v != 0. {
                    let (damping, stiffness) = effects_spring.parameters();
                    let (dx, v) = step(
                        state.effects_x - state.target,
                        state.effects_v,
                        dt,
                        damping,
                        stiffness,
                    );
                    state.effects_x = state.target + dx;
                    state.effects_v = v;
                }
            }

            let clamped_effects = state.effects_x.clamp(0., 1.);
            if !open
                && clamped_effects <= 0.002
                && state.spatial_x.abs() <= 0.002
                && state.effects_v.abs() <= 0.02
                && state.spatial_v.abs() <= 0.02
            {
                d.remove::<PresenceState>(id);
                return (Self::HIDDEN, false);
            }

            let spatial_settled =
                (state.spatial_x - target).abs() <= 0.002 && state.spatial_v.abs() <= 0.02;
            let effects_settled =
                (state.effects_x - target).abs() <= 0.002 && state.effects_v.abs() <= 0.02;
            if open && spatial_settled && effects_settled {
                d.insert_temp(
                    id,
                    PresenceState {
                        spatial_x: 1.,
                        spatial_v: 0.,
                        effects_x: 1.,
                        effects_v: 0.,
                        target: 1.,
                        time,
                        frame,
                        spec,
                        cached: Self::SETTLED,
                    },
                );
                return (Self::SETTLED, false);
            }

            let next = Presence {
                spatial: state.spatial_x,
                effects: clamped_effects,
                active: open,
                mounted: true,
                interactive: open,
            };
            d.insert_temp(
                id,
                PresenceState {
                    spatial_x: state.spatial_x,
                    spatial_v: state.spatial_v,
                    effects_x: state.effects_x,
                    effects_v: state.effects_v,
                    target,
                    time,
                    frame,
                    spec,
                    cached: next,
                },
            );
            (next, true)
        });

        if repaint {
            request_repaint_if_visible(ctx, None);
        }
        result
    }

    /// Returns true if `id` currently has mounted presence state in `ctx.data`.
    pub fn is_mounted(ctx: &Context, id: Id) -> bool {
        let id = id.with(ctx.viewport_id());
        ctx.data(|d| d.get_temp::<PresenceState>(id).is_some())
    }

    /// Remove stored presence state for `id`.
    pub fn clear(ctx: &Context, id: Id) {
        let id = id.with(ctx.viewport_id());
        ctx.data_mut(|d| d.remove::<PresenceState>(id));
    }
}

fn is_settled(state: &PresenceState) -> bool {
    (state.spatial_x - state.target).abs() <= 0.002
        && state.spatial_v.abs() <= 0.02
        && (state.effects_x - state.target).abs() <= 0.002
        && state.effects_v.abs() <= 0.02
}

/// Cached `T` paired with its `Presence` for exit animations after `Option<T>` becomes `None`.
#[derive(Clone, Debug, PartialEq)]
pub struct Retained<T> {
    pub value: T,
    pub presence: Presence,
}

/// Framer-Motion-style `AnimatePresence` for `Option<&T>` data.
///
/// Caches `T` while `Some`, replays the cached `T` with `presence.interactive == false`
/// while exiting `1 -> 0`, and drops `T` from `ctx.data` once unmounted.
pub fn retain<T: Clone + Send + Sync + 'static>(
    ctx: &Context,
    id: Id,
    current: Option<&T>,
    motion: bool,
    spec: PresenceSpec,
) -> Option<Retained<T>> {
    let presence = Presence::sample(ctx, id.with("presence"), current.is_some(), motion, spec);
    let cache_id = id.with("retained").with(ctx.viewport_id());
    if !presence.mounted {
        ctx.data_mut(|d| d.remove::<T>(cache_id));
        return None;
    }
    if let Some(val) = current {
        ctx.data_mut(|d| d.insert_temp(cache_id, val.clone()));
        return Some(Retained {
            value: val.clone(),
            presence,
        });
    }
    ctx.data(|d| d.get_temp::<T>(cache_id))
        .map(|value| Retained { value, presence })
}

#[derive(Clone, Copy)]
struct ActiveMenu {
    id: Id,
    opened_frame: u64,
    last_seen_frame: u64,
}

const ACTIVE_MENU_KEY: &str = "kepik.active_menu";

/// Canonical menu popup ID derived from a trigger widget's `Id`.
pub fn menu_id(trigger_id: Id) -> Id {
    trigger_id.with("popup")
}

/// Open a `menu_popup` by its popup `Id` (derived via `menu_id(trigger.id)`).
pub fn open_menu(ctx: &Context, id: Id) {
    let key = Id::new(ACTIVE_MENU_KEY).with(ctx.viewport_id());
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        d.insert_temp(
            key,
            ActiveMenu {
                id,
                opened_frame: frame,
                last_seen_frame: frame,
            },
        );
    });
    request_repaint_if_visible(ctx, None);
}

/// Close a `menu_popup` by its popup `Id`.
pub fn close_menu(ctx: &Context, id: Id) {
    let key = Id::new(ACTIVE_MENU_KEY).with(ctx.viewport_id());
    ctx.data_mut(|d| {
        if d.get_temp::<ActiveMenu>(key).is_some_and(|m| m.id == id) {
            d.remove::<ActiveMenu>(key);
        }
    });
    request_repaint_if_visible(ctx, None);
}

/// Close any open `menu_popup` (and any raw `egui::Popup`).
pub fn close_all_menus(ctx: &Context) {
    let key = Id::new(ACTIVE_MENU_KEY).with(ctx.viewport_id());
    ctx.data_mut(|d| d.remove::<ActiveMenu>(key));
    egui::Popup::close_all(ctx);
}

/// Returns true when the menu `id` is currently active (not merely exiting).
pub fn is_menu_open(ctx: &Context, id: Id) -> bool {
    let key = Id::new(ACTIVE_MENU_KEY).with(ctx.viewport_id());
    let frame = ctx.cumulative_frame_nr();
    ctx.data(|d| d.get_temp::<ActiveMenu>(key))
        .is_some_and(|m| m.id == id && frame <= m.last_seen_frame + 2)
}

/// Returns true when any `menu_popup` or `egui::Popup` is currently active.
pub fn is_any_menu_open(ctx: &Context) -> bool {
    let key = Id::new(ACTIVE_MENU_KEY).with(ctx.viewport_id());
    let frame = ctx.cumulative_frame_nr();
    ctx.data(|d| d.get_temp::<ActiveMenu>(key))
        .is_some_and(|m| frame <= m.last_seen_frame + 2)
        || egui::Popup::is_any_open(ctx)
}

/// Returns true while menu `id` is active or still playing its exit animation.
pub fn is_menu_mounted(ctx: &Context, id: Id) -> bool {
    is_menu_open(ctx, id) || Presence::is_mounted(ctx, id.with("presence"))
}

/// Symmetric M3E menu popup anchored below/above `trigger.rect` clamped to `screen_rect`.
///
/// Handles click-on-trigger toggle, programmatic `open_menu`, click-outside close,
/// `Esc` close, and `ui.close()` close. Disables interaction immediately upon close
/// so pointer events pass through during exit.
pub fn menu_popup<R>(
    ui: &mut Ui,
    t: Theme,
    trigger: &Response,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let ctx = ui.ctx().clone();
    let popup_id = menu_id(trigger.id);

    if trigger.clicked() {
        if is_menu_open(&ctx, popup_id) {
            close_menu(&ctx, popup_id);
        } else {
            open_menu(&ctx, popup_id);
        }
    }

    let active = is_menu_open(&ctx, popup_id);
    if active {
        let frame = ctx.cumulative_frame_nr();
        let key = Id::new(ACTIVE_MENU_KEY).with(ctx.viewport_id());
        ctx.data_mut(|d| {
            if let Some(mut m) = d.get_temp::<ActiveMenu>(key) {
                if m.id == popup_id {
                    m.last_seen_frame = frame;
                    d.insert_temp(key, m);
                }
            }
        });
    }

    let presence = Presence::sample(
        &ctx,
        popup_id.with("presence"),
        active,
        t.motion,
        PresenceSpec::POPOVER,
    );
    let size_id = popup_id.with("size").with(ctx.viewport_id());
    if !presence.mounted {
        ctx.data_mut(|d| d.remove::<Vec2>(size_id));
        return None;
    }

    let screen = ctx.screen_rect().shrink(8.);
    let measured = ctx.data(|d| d.get_temp::<Vec2>(size_id));
    let est_size = measured.unwrap_or(vec2(width, 160.));
    let room_below = screen.bottom() - (trigger.rect.bottom() + 4.);
    let room_above = (trigger.rect.top() - 4.) - screen.top();
    let place_above = room_below < est_size.y && room_above > room_below;

    let x = trigger.rect.left().clamp(
        screen.left(),
        (screen.right() - est_size.x).max(screen.left()),
    );
    let y = if place_above {
        (trigger.rect.top() - 4. - est_size.y).max(screen.top())
    } else {
        (trigger.rect.bottom() + 4.).min((screen.bottom() - est_size.y).max(screen.top()))
    };

    let k = presence.spatial.clamp(0., 1.);
    let slide = 6. * (1. - presence.spatial) * if place_above { 1. } else { -1. };
    let pos = Pos2::new(x, y + slide);

    let frame_style = Frame::NONE
        .fill(t.raised)
        .corner_radius(CornerRadius::same(super::shape::LARGE))
        .inner_margin(6)
        .stroke(Stroke::new(1_f32, t.outline))
        .shadow(super::elevation_shadow(t, 2, 1.));

    let mut out: Option<(R, bool)> = None;
    let area = Area::new(popup_id)
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(presence.interactive)
        .fixed_pos(pos)
        .constrain(false)
        .show(&ctx, |ui| {
            if let Some(full_size) = measured {
                if k < 0.999 {
                    let clip_h = (full_size.y * k).max(1.);
                    let clip_top = if place_above {
                        pos.y + (full_size.y - clip_h)
                    } else {
                        pos.y
                    };
                    let clip =
                        Rect::from_min_size(Pos2::new(pos.x, clip_top), vec2(full_size.x, clip_h))
                            .expand(16.);
                    ui.set_clip_rect(ui.clip_rect().intersect(clip));
                }
            }
            presence.apply(ui);
            frame_style.show(ui, |ui| {
                ui.set_width(width);
                let inner = ui.scope_builder(UiBuilder::new().closable(), |ui| {
                    let res = add_contents(ui);
                    (res, ui.should_close())
                });
                out = Some(inner.inner);
            });
        });

    let actual_size = area.response.rect.size();
    if actual_size.x > 0. && actual_size.y > 0. {
        ctx.data_mut(|d| d.insert_temp(size_id, actual_size));
    }

    if presence.active {
        let key = Id::new(ACTIVE_MENU_KEY).with(ctx.viewport_id());
        let just_opened = ctx
            .data(|d| d.get_temp::<ActiveMenu>(key))
            .is_some_and(|m| m.id == popup_id && m.opened_frame == ctx.cumulative_frame_nr());
        let closed_by_inner = out.as_ref().is_some_and(|(_, c)| *c);
        if closed_by_inner || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            close_menu(&ctx, popup_id);
        } else if !just_opened && ctx.input(|i| i.pointer.any_pressed()) {
            if let Some(pointer) = ctx.input(|i| i.pointer.interact_pos()) {
                if !area.response.rect.contains(pointer) && !trigger.rect.contains(pointer) {
                    close_menu(&ctx, popup_id);
                }
            }
        }
    }

    if presence.interactive {
        out.map(|(res, _)| res)
    } else {
        None
    }
}

/// Reusable symmetric M3E disclosure body container.
///
/// Measures natural height, clips to `(h * presence.spatial.clamp(0., 1.)).round()`,
/// sets opacity to `presence.effects`, disables input when `!presence.interactive`,
/// and unmounts cleanly at 0.
pub fn collapsible(
    ui: &mut Ui,
    id: Id,
    open: bool,
    motion: bool,
    add_body: impl FnOnce(&mut Ui),
) -> Presence {
    let presence = Presence::sample(
        ui.ctx(),
        id.with("presence"),
        open,
        motion,
        PresenceSpec::FAST,
    );
    let height_id = id.with("height").with(ui.ctx().viewport_id());
    if !presence.mounted {
        ui.ctx().data_mut(|d| d.remove::<f32>(height_id));
        return presence;
    }

    let origin = ui.cursor().min;
    let avail_w = ui.available_width().max(1.);
    let prev_h = ui.ctx().data(|d| d.get_temp::<f32>(height_id));
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(id.with("body"))
            .max_rect(Rect::from_min_size(origin, vec2(avail_w, 10_000.))),
    );
    let settled_open = presence.active && presence.spatial >= 0.999 && presence.effects >= 0.999;
    if !settled_open {
        let est_vis_h = (prev_h.unwrap_or(0.) * presence.spatial.clamp(0., 1.)).round();
        let clip = Rect::from_min_size(origin, vec2(avail_w, est_vis_h));
        child.set_clip_rect(ui.clip_rect().intersect(clip));
    }
    presence.apply(&mut child);
    add_body(&mut child);

    let natural_h = child.min_rect().height().max(0.);
    ui.ctx().data_mut(|d| d.insert_temp(height_id, natural_h));
    let vis_h = (natural_h * presence.spatial.clamp(0., 1.)).round();
    let span_w = child.min_rect().width().max(avail_w);
    ui.advance_cursor_after_rect(Rect::from_min_size(origin, vec2(span_w, vis_h)));
    presence
}

/// Welcome mascot pointer-watch geometry for native hover-gate wakeups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MascotWatch {
    pub layer_id: egui::LayerId,
    pub scene_rect: Rect,
    pub center: Pos2,
    pub eye: Pos2,
    pub scale: f32,
}

/// Per-frame pointer-sensitive regions not represented directly by `WidgetRects`.
#[derive(Clone, Default)]
pub struct HoverRegistry {
    pub watch_rects: Vec<(egui::LayerId, Rect)>,
    pub continuous_rects: Vec<(egui::LayerId, Rect)>,
    pub mascot: Option<MascotWatch>,
}

const HOVER_REGISTRY_KEY: &str = "desktop_hover_registry";

fn hover_registry_handle(ctx: &Context) -> std::sync::Arc<std::sync::Mutex<HoverRegistry>> {
    let id = Id::new(HOVER_REGISTRY_KEY);
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<std::sync::Arc<std::sync::Mutex<HoverRegistry>>>(id)
            .clone()
    })
}

pub fn begin_hover_frame(ctx: &Context) {
    let handle = hover_registry_handle(ctx);
    if let Ok(mut reg) = handle.lock() {
        reg.watch_rects.clear();
        reg.continuous_rects.clear();
        reg.mascot = None;
    };
}

pub fn watch_hover_rect(ui: &Ui, rect: Rect) {
    if !rect.is_positive() {
        return;
    }
    let layer = ui.layer_id();
    let clipped = rect.intersect(ui.clip_rect());
    if !clipped.is_positive() {
        return;
    }
    let handle = hover_registry_handle(ui.ctx());
    if let Ok(mut reg) = handle.lock() {
        reg.watch_rects.push((layer, clipped));
    };
}

pub fn watch_continuous_hover_rect(ui: &Ui, rect: Rect) {
    if !rect.is_positive() {
        return;
    }
    let layer = ui.layer_id();
    let clipped = rect.intersect(ui.clip_rect());
    if !clipped.is_positive() {
        return;
    }
    let handle = hover_registry_handle(ui.ctx());
    if let Ok(mut reg) = handle.lock() {
        reg.continuous_rects.push((layer, clipped));
    };
}

pub fn watch_mascot(ui: &Ui, watch: MascotWatch) {
    let handle = hover_registry_handle(ui.ctx());
    if let Ok(mut reg) = handle.lock() {
        reg.mascot = Some(watch);
    };
}

pub fn with_hover_registry<R>(ctx: &Context, f: impl FnOnce(&HoverRegistry) -> R) -> R {
    let id = Id::new(HOVER_REGISTRY_KEY);
    let handle = ctx.data(|d| d.get_temp::<std::sync::Arc<std::sync::Mutex<HoverRegistry>>>(id));
    if let Some(handle) = handle {
        let guard = handle.lock();
        if let Ok(reg) = guard {
            return f(&reg);
        }
    }
    let empty = HoverRegistry::default();
    f(&empty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{CentralPanel, Event, Key, Modifiers, RawInput, Shape};

    fn input(time: f64) -> RawInput {
        RawInput {
            time: Some(time),
            ..Default::default()
        }
    }

    #[test]
    fn closing_disclosure_keeps_its_painted_alpha_and_inherits_the_parent() {
        let ctx = Context::default();
        let sample = |time, open, parent| {
            let mut opacity = None;
            let _ = ctx.run(input(time), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    ui.set_opacity(parent);
                    let presence = collapsible(ui, Id::new("card"), open, true, |child| {
                        assert_eq!(child.is_enabled(), open);
                        opacity = Some(child.opacity());
                        child.add_space(60.);
                    });
                    if let Some(alpha) = opacity {
                        assert!(
                            (alpha - parent * presence.effects).abs() < 1e-5,
                            "painted alpha={alpha} parent={parent} effects={}",
                            presence.effects
                        );
                    }
                });
            });
            opacity
        };
        sample(0., true, 1.);
        assert_eq!(sample(1., true, 1.), Some(1.));
        assert_eq!(sample(1.1, false, 1.), Some(1.));
        assert!((0.1..0.5).contains(&sample(1.12, false, 0.5).unwrap()));
        assert_eq!(sample(1.6, false, 1.), None);
    }

    #[test]
    fn identical_control_ids_in_other_viewports_do_not_interrupt_motion() {
        let ctx = Context::default();
        let other = egui::ViewportId::from_hash_of("second");
        let root = egui::ViewportId::ROOT;
        let sample = |viewport_id, time, open| {
            let mut raw = input(time);
            raw.viewport_id = viewport_id;
            raw.viewports.insert(other, Default::default());
            let mut value = None;
            let _ = ctx.run(raw, |ctx| {
                let key = Id::new("control");
                value = Some((
                    Spring::FastSpatial.sample(ctx, key, open, true),
                    Presence::sample(ctx, key, open, true, PresenceSpec::FAST),
                ));
            });
            value.unwrap()
        };
        sample(root, 0., false);
        sample(root, 1., true);
        let (off, hidden) = sample(other, 1.01, false);
        assert_eq!(off, 0.);
        assert_eq!(hidden, Presence::HIDDEN);
        let (thumb, panel) = sample(root, 1.05, true);
        assert!((0.4..0.7).contains(&thumb));
        assert!((thumb - panel.spatial).abs() < 1e-5);
    }

    #[test]
    fn redraws_drive_springs_through_the_last_sample_and_then_stop() {
        for hz in [30., 60., 120., 144., 240.] {
            let ctx = Context::default();
            let id = Id::new("sample");
            let mut time = 0.;
            for target in [false, true, false] {
                let mut samples = Vec::new();
                for n in 0..300 {
                    let mut passes = Vec::new();
                    let out = ctx.run(input(time), |ctx| {
                        let x = Spring::Spatial.sample(ctx, id, target, true);
                        if n == 1 && passes.is_empty() {
                            ctx.request_discard("measure the same layout twice");
                        }
                        passes.push(x);
                    });
                    assert!(passes.iter().all(|&x| x == passes[0]));
                    samples.push(passes[0]);
                    time += if n == 2 { 0.042 } else { 1. / hz };
                    if out.viewport_output[&egui::ViewportId::ROOT].repaint_delay > Duration::ZERO {
                        break;
                    }
                }
                let goal = if target { 1. } else { 0. };
                if samples[0] != goal {
                    assert!(samples.iter().any(|&x| x > 0. && x < 1.));
                }
                assert_eq!(samples.last(), Some(&goal));
                assert!(samples.len() < 300);
                time += 5.;
            }
        }
    }

    #[test]
    fn scrolling_releases_old_springs_without_interrupting_visible_controls() {
        let ctx = Context::default();
        let thumb = Id::new("thumb");
        for page in 0..64 {
            let _ = ctx.run(input(page as f64 * 0.01), |ctx| {
                for row in 0..32 {
                    Spring::FastEffects.sample(ctx, Id::new((page, row)), false, true);
                }
                let x = Spring::FastSpatial.sample(ctx, thumb, page > 0, true);
                if page == 2 {
                    assert!((x - (1. - Spring::FastSpatial.remaining(0.01))).abs() < 1e-5);
                }
            });
        }
        ctx.data_mut(|d| {
            let springs = d.get_temp_mut_or_default::<Springs>(egui::ViewportId::ROOT.0);
            assert_eq!(springs.entries.len(), 2 * 32 + 1);
        });
    }

    #[test]
    fn interruption_preserves_velocity_and_reduced_motion_clears_it() {
        let ctx = Context::default();
        let frame = |time, on, motion| {
            let mut x = 0.;
            let _ = ctx.run(input(time), |ctx| {
                x = Spring::FastSpatial.sample(ctx, Id::new("thumb"), on, motion);
            });
            x
        };
        assert_eq!(frame(0., false, true), 0.);
        assert_eq!(frame(1., true, true), 0.);
        let reversed = frame(1.05, false, true);
        assert!((0.4..0.7).contains(&reversed));
        assert!(frame(1.051, false, true) > reversed);
        assert!(frame(1.12, false, true) < reversed);
        assert_eq!(frame(1.13, true, false), 1.);
        assert_eq!(frame(1.14, true, true), 1.);
        assert_eq!(frame(1.15, false, false), 0.);
    }

    #[test]
    fn sample_value_glides_across_stops_preserves_velocity_and_snaps_without_motion() {
        let ctx = Context::default();
        let frame = |time, target, motion| {
            let mut x = 0.;
            let _ = ctx.run(input(time), |ctx| {
                x = Spring::FastSpatial.sample_value(ctx, Id::new("mode-pos"), target, motion);
            });
            x
        };
        // First appearance starts at rest on the current stop.
        assert_eq!(frame(0., 1., true), 1.);
        // Retargeting to stop 2 begins gliding smoothly across frames.
        assert_eq!(frame(1., 2., true), 1.);
        let mid = frame(1.05, 2., true);
        assert!((1.4..1.75).contains(&mid), "mid={mid}");
        // Spatial overshoot past 2.0 before settling cleanly at 2.0.
        let peak = frame(1.14, 2., true);
        assert!(peak > 2.0 && peak < 2.15, "peak={peak}");
        assert_eq!(frame(2.0, 2., true), 2.);
        // Mid-flight reversal preserves momentum before turning around.
        assert_eq!(frame(2.5, 0., true), 2.);
        let falling = frame(2.55, 0., true);
        assert!(falling > 0.6 && falling < 1.3, "falling={falling}");
        let reversed = frame(2.551, 2., true);
        assert!(reversed < falling, "velocity should carry past reversal");
        // Reduced motion snaps immediately and clears carried velocity.
        assert_eq!(frame(2.56, 0., false), 0.);
        assert_eq!(frame(2.57, 0., true), 0.);
    }

    #[test]
    fn dropped_frames_preserve_the_spring_and_only_spatial_motion_overshoots() {
        let ctx = Context::default();
        let frame = |time, on| {
            let mut values = [0.; 3];
            let _ = ctx.run(input(time), |ctx| {
                for (i, spring) in [Spring::FastSpatial, Spring::Effects, Spring::FastEffects]
                    .into_iter()
                    .enumerate()
                {
                    values[i] = spring.sample(ctx, Id::new(i), on, true);
                }
            });
            values
        };
        frame(0., false);
        frame(1., true);
        frame(1.04, true);
        let [thumb, fade, hover] = frame(1.14, true);
        assert!((thumb - (1. - Spring::FastSpatial.remaining(0.14))).abs() < 1e-5);
        assert!((1.08..1.1).contains(&thumb));
        assert!(0.9 < fade && fade < hover && hover <= 1.);
        assert_eq!(frame(2., true), [1.; 3]);
        let _ = ctx.run(input(2.1), |_| {});
        assert_eq!(frame(2.2, false), [0.; 3]);
    }

    #[test]
    fn keyboard_activation_acts_once_and_leaves_a_brief_press_cue() {
        let ctx = Context::default();
        let frame = |time, activate| {
            let mut input = input(time);
            if activate {
                input.events.push(Event::Key {
                    key: Key::Space,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
            let mut value = 0.;
            let _ = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let (_, button) = ui.allocate_exact_size(Vec2::splat(48.), Sense::click());
                    button.request_focus();
                    assert_eq!(button.clicked(), activate);
                    value = press(&button, true);
                });
            });
            value
        };
        assert_eq!(frame(0., false), 0.);
        frame(1., true);
        assert!(frame(1.05, false) > 0.5);
        frame(1.08, false);
        assert_eq!(frame(1.5, false), 0.);
    }

    #[test]
    fn waiting_retains_the_label_and_a_still_shape_when_motion_is_reduced() {
        let ctx = Context::default();
        let theme = Theme::new(Color32::BLUE, false, true);
        let frame = |time, motion| {
            let out = ctx.run(input(time), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    waiting(ui, Theme { motion, ..theme }, "Waiting for Kepik");
                });
            });
            assert!(out.shapes.iter().any(
                |s| matches!(&s.shape, Shape::Text(t) if t.galley.job.text == "Waiting for Kepik")
            ));
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Mesh(m) => {
                        assert!(m.is_valid());
                        assert!(m
                            .vertices
                            .iter()
                            .all(|v| v.pos.distance(m.vertices[0].pos) < 14.));
                        Some(m.vertices.iter().map(|v| v.pos).collect::<Vec<_>>())
                    }
                    _ => None,
                })
                .expect("waiting shape")
        };
        assert_ne!(frame(0., true), frame(0.18, true));
        assert_eq!(frame(1., false), frame(1.18, false));
    }

    #[test]
    fn presence_handles_enter_reversal_idempotency_offscreen_unmount_and_minimized() {
        let ctx = Context::default();
        let id = Id::new("presence-test");
        let run = |time: f64, open: bool, motion: bool, minimized: bool| {
            let mut raw = input(time);
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .minimized = Some(minimized);
            let mut out_p = Presence::HIDDEN;
            let full = ctx.run(raw, |ctx| {
                out_p = Presence::sample(ctx, id, open, motion, PresenceSpec::FAST);
            });
            let repaint = full
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|v| v.repaint_delay == Duration::ZERO);
            (out_p, repaint)
        };

        // Warm up initial egui pass so subsequent frames measure only Presence repaints.
        let _ = ctx.run(input(-1.0), |_| {});

        // 1. Closed & unmounted fast-path: zero state, zero repaint.
        let (p, repaint) = run(0.0, false, true, false);
        assert_eq!(p, Presence::HIDDEN);
        assert!(!repaint);
        assert!(!Presence::is_mounted(&ctx, id));

        // 2. Enter from unmounted always starts cleanly at 0 -> 1.
        let (p, repaint) = run(1.0, true, true, false);
        assert_eq!(p.spatial, 0.);
        assert_eq!(p.effects, 0.);
        assert!(p.active && p.mounted && p.interactive);
        assert!(repaint);

        // Same-frame idempotency: sampling twice in one pass does not double-step.
        let mut p2 = Presence::HIDDEN;
        let _ = ctx.run(input(1.05), |ctx| {
            let a = Presence::sample(ctx, id, true, true, PresenceSpec::FAST);
            let b = Presence::sample(ctx, id, true, true, PresenceSpec::FAST);
            assert_eq!(a, b);
            p2 = a;
        });
        assert!(p2.spatial > 0.3 && p2.effects > 0.5);

        // 3. Mid-flight reversal: interactive becomes false immediately, velocity carries.
        let (rev1, _) = run(1.051, false, true, false);
        assert!(!rev1.active && !rev1.interactive && rev1.mounted);
        let (rev2, _) = run(1.06, false, true, false);
        assert!(rev2.effects < rev1.effects);

        // 4. Auto-unmount once settled at 0 (no further repaints after egui's 2-pass window).
        let (end, _) = run(1.4, false, true, false);
        assert_eq!(end, Presence::HIDDEN);
        assert!(!Presence::is_mounted(&ctx, id));
        let (end2, repaint) = run(1.42, false, true, false);
        assert_eq!(end2, Presence::HIDDEN);
        assert!(!repaint);

        // 5. Off-screen scroll guard: skipped frames snap settled or unmount immediately.
        let _ = run(2.0, true, true, false);
        let _ = ctx.run(input(2.02), |_| {});
        let _ = ctx.run(input(2.04), |_| {});
        let (snapped, repaint) = run(2.06, true, true, false);
        assert_eq!(snapped.spatial, 1.);
        assert_eq!(snapped.effects, 1.);
        assert!(!repaint);

        let _ = ctx.run(input(2.08), |_| {});
        let (unmounted, repaint) = run(2.10, false, true, false);
        assert_eq!(unmounted, Presence::HIDDEN);
        assert!(!repaint);

        // 6. Minimized window snaps cleanly and never schedules repaints.
        let (min_open, repaint) = run(3.0, true, true, true);
        assert_eq!(min_open.spatial, 1.);
        assert_eq!(min_open.effects, 1.);
        assert!(!repaint);
        let (min_closed, repaint) = run(3.1, false, true, true);
        assert_eq!(min_closed, Presence::HIDDEN);
        assert!(!repaint);
    }

    #[test]
    fn retain_caches_during_exit_and_drops_data_when_unmounted() {
        let ctx = Context::default();
        let id = Id::new("retain-test");
        let run = |time: f64, item: Option<&str>| {
            let mut res: Option<Retained<String>> = None;
            let _ = ctx.run(input(time), |ctx| {
                let owned = item.map(str::to_owned);
                res = retain(ctx, id, owned.as_ref(), true, PresenceSpec::FAST);
            });
            res
        };

        assert!(run(0.0, None).is_none());
        let enter = run(1.0, Some("v1.2.3")).unwrap();
        assert_eq!(enter.value, "v1.2.3");
        assert!(enter.presence.interactive);
        let settled = run(2.0, Some("v1.2.3")).unwrap();
        assert_eq!(settled.presence.effects, 1.);

        // Data cleared: Retained replays cached value non-interactively during exit.
        let _ = run(2.1, None).unwrap();
        let exiting = run(2.15, None).unwrap();
        assert_eq!(exiting.value, "v1.2.3");
        assert!(!exiting.presence.interactive);
        assert!(exiting.presence.mounted);
        assert!(exiting.presence.effects > 0. && exiting.presence.effects < 1.);

        // Once unmounted, cached T is removed from ctx.data.
        assert!(run(2.5, None).is_none());
        assert!(ctx
            .data(|d| d.get_temp::<String>(id.with("retained").with(egui::ViewportId::ROOT)))
            .is_none());
    }

    #[test]
    fn menu_popup_toggles_closes_on_escape_outside_and_passes_clicks_while_exiting() {
        let ctx = Context::default();
        let theme = Theme::new(Color32::BLUE, false, true);
        let action_clicks = std::cell::Cell::new(0usize);
        let bg_clicks = std::cell::Cell::new(0usize);
        let trigger_rect = std::cell::Cell::new(Rect::NOTHING);
        let item_rect = std::cell::Cell::new(Rect::NOTHING);
        let popup_id = std::cell::Cell::new(Id::NULL);

        let step = |time: f64, events: Vec<Event>| {
            let mut raw = input(time);
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 300.)));
            raw.events = events;
            ctx.run(raw, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let (_, bg) = ui.allocate_exact_size(vec2(120., 32.), Sense::click());
                    if bg.clicked() {
                        bg_clicks.set(bg_clicks.get() + 1);
                    }
                    let (_, trigger) = ui.allocate_exact_size(vec2(80., 32.), Sense::click());
                    trigger_rect.set(trigger.rect);
                    popup_id.set(menu_id(trigger.id));
                    menu_popup(ui, theme, &trigger, 140., |ui| {
                        let (r, btn) = ui.allocate_exact_size(vec2(130., 32.), Sense::click());
                        item_rect.set(r);
                        if btn.clicked() {
                            action_clicks.set(action_clicks.get() + 1);
                            ui.close();
                        }
                    });
                });
            })
        };

        let click = |pos: Pos2| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ]
        };

        step(0.0, vec![]);
        assert!(!is_any_menu_open(&ctx));

        // Open via trigger click.
        step(1.0, click(trigger_rect.get().center()));
        let pid = popup_id.get();
        assert!(is_menu_open(&ctx, pid));
        assert!(is_any_menu_open(&ctx));
        step(1.2, vec![]);
        assert!(item_rect.get().is_positive());

        // Click item -> closes via ui.close() and menu stops being interactive immediately.
        step(1.3, click(item_rect.get().center()));
        assert_eq!(action_clicks.get(), 1);
        assert!(!is_menu_open(&ctx, pid));
        assert!(!is_any_menu_open(&ctx));
        assert!(is_menu_mounted(&ctx, pid));

        // Clicking menu item rect while exiting must NOT fire action_clicks again.
        step(1.33, click(item_rect.get().center()));
        assert_eq!(action_clicks.get(), 1);
        // Settle exit.
        step(1.6, vec![]);
        assert!(!is_menu_mounted(&ctx, pid));

        // Open programmatically and close via Esc.
        open_menu(&ctx, pid);
        step(2.0, vec![]);
        assert!(is_menu_open(&ctx, pid));
        step(
            2.1,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(!is_menu_open(&ctx, pid));

        // Settle, reopen, and close via click-outside.
        step(2.5, vec![]);
        step(2.6, click(trigger_rect.get().center()));
        assert!(is_menu_open(&ctx, pid));
        step(2.8, vec![]);
        step(2.9, click(egui::pos2(350., 250.)));
        assert!(!is_menu_open(&ctx, pid));
        let _ = bg_clicks.get();
    }

    #[test]
    fn collapsible_animates_height_and_disables_input_while_exiting() {
        let ctx = Context::default();
        let id = Id::new("collapsible-test");
        let clicks = std::cell::Cell::new(0usize);
        let btn_rect = std::cell::Cell::new(Rect::NOTHING);

        let step = |time: f64, open: bool, events: Vec<Event>| {
            let mut raw = input(time);
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(300., 300.)));
            raw.events = events;
            let mut y_after = 0.;
            let mut presence = Presence::HIDDEN;
            let _ = ctx.run(raw, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let top = ui.cursor().min.y;
                    presence = collapsible(ui, id, open, true, |ui| {
                        let (r, resp) = ui.allocate_exact_size(vec2(120., 60.), Sense::click());
                        btn_rect.set(r);
                        if resp.clicked() {
                            clicks.set(clicks.get() + 1);
                        }
                    });
                    y_after = ui.cursor().min.y - top;
                });
            });
            (presence, y_after)
        };

        let (p0, h0) = step(0.0, false, vec![]);
        assert!(!p0.mounted);
        assert_eq!(h0, 0.);

        let (p1, _) = step(1.0, true, vec![]);
        assert!(p1.mounted);
        let (p_mid, h_mid) = step(1.05, true, vec![]);
        assert!(h_mid > 10. && h_mid < 62., "h_mid={h_mid}, p_mid={p_mid:?}");
        let (p_full, h_full) = step(1.5, true, vec![]);
        assert_eq!(p_full.spatial, 1.);
        assert!((h_full - 60.).abs() <= 4., "h_full={h_full}");

        // Start closing and try clicking inside: must NOT trigger click while exiting!
        let _ = step(2.0, false, vec![]);
        let target = btn_rect.get().center();
        let (p_exit, h_exit) = step(
            2.04,
            false,
            vec![
                Event::PointerMoved(target),
                Event::PointerButton {
                    pos: target,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: target,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        assert!(p_exit.mounted && !p_exit.interactive);
        assert!(h_exit > 0. && h_exit < 60., "h_exit={h_exit}");
        assert_eq!(clicks.get(), 0);

        let (p_end, h_end) = step(2.4, false, vec![]);
        assert!(!p_end.mounted);
        assert_eq!(h_end, 0.);
    }
}
