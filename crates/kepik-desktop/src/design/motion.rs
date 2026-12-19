//! Material motion for the desktop. Sample elapsed time, not frame counts.
use super::Theme;
use egui::{vec2, Color32, Context, Id, Mesh, Response, Sense, Ui, Vec2};
use std::f32::consts::TAU;
use std::time::Duration;

#[derive(Clone, Copy)]
pub enum Spring {
    FastSpatial,
    Spatial,
    FastEffects,
    Effects,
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
        let time = ctx.input(|i| i.time);
        let frame = ctx.cumulative_frame_nr();
        let rest = Motion {
            spring: self,
            target,
            x: target,
            velocity: 0.,
            time,
            frame,
        };
        let (value, active) = ctx.data_mut(|d| {
            let m = d.get_temp_mut_or(id, rest);
            // A control returning after being hidden starts at its current state.
            if !motion || frame > m.frame + 1 || time < m.time {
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
            ctx.request_repaint();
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
    let stamp = r.id.with("press-until");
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
        ctx.request_repaint();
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
        ui.ctx().request_repaint_after(Duration::from_millis(32));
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
}
