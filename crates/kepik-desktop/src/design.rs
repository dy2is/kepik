//! Material color roles and controls, shared by every desktop surface.
// Setup also includes this module by path, outside Desktop's module tree.
#[path = "design/color.rs"]
pub mod color;
#[path = "design/motion.rs"]
pub mod motion;
#[path = "design/shape.rs"]
pub mod shape;
pub use color::Theme;

use egui::*;
use motion::Spring;

/// Keep attribution and license texts readable offline even when a standalone
/// executable is copied without the source tree or accompanying documents.
pub fn notices(ui: &mut Ui, theme: Theme, heading: &str, desktop: bool) {
    let licenses = [
        (
            "Google Sans Flex · SIL OFL 1.1",
            include_str!("../assets/GoogleSansFlex-OFL.txt"),
        ),
        (
            "Material Symbols Rounded · Apache 2.0",
            include_str!("../assets/MaterialSymbols-LICENSE.txt"),
        ),
        (
            "DejaVu Sans Symbols · Bitstream Vera license",
            include_str!("../assets/DejaVuSans-LICENSE.txt"),
        ),
        (
            "Noto Sans SC · SIL OFL 1.1",
            include_str!("../assets/NotoSansSC-OFL.txt"),
        ),
        ("DM Sans · SIL OFL 1.1", include_str!("../assets/OFL.txt")),
        ("Lobe Icons · MIT", include_str!("../assets/marks/LICENSE")),
    ];
    ui.add_space(8.);
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 40.;
        let label = RichText::new(heading)
            .font(type_scale::label_large())
            .color(theme.muted);
        CollapsingHeader::new(label)
            .id_salt("asset-credits")
            .show(ui, |ui| {
                for &(name, body) in &licenses[..if desktop { licenses.len() } else { 4 }] {
                    ui.collapsing(name, |ui| {
                        if name.starts_with("Material Symbols") {
                            ui.label("Google LLC · Subset and static optical instances for Kepik.");
                        }
                        ui.add(
                            Label::new(RichText::new(body).font(type_scale::body_medium()))
                                .wrap()
                                .selectable(true),
                        );
                    });
                }
            });
    });
}

const HOVER_ALPHA: f32 = 0.08;
const PRESS_ALPHA: f32 = 0.10;

impl Theme {
    pub fn apply(&self, ctx: &Context) {
        let mut v = if self.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        v.panel_fill = self.surface;
        v.window_fill = self.paper;
        v.faint_bg_color = self.container;
        v.extreme_bg_color = self.paper;
        v.code_bg_color = self.container;
        v.override_text_color = Some(self.text);
        v.hyperlink_color = self.primary;
        v.selection.bg_fill = self.accent;
        v.selection.stroke = Stroke::new(1.5f32, self.on_accent);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0f32, self.outline);
        v.widgets.inactive.weak_bg_fill = self.container;
        v.widgets.hovered.weak_bg_fill = self.high;
        v.widgets.active.weak_bg_fill = self.accent;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0f32, self.primary);
        v.widgets.active.bg_stroke = Stroke::new(1.0f32, self.primary);
        v.window_corner_radius = CornerRadius::same(shape::XL);
        v.error_fg_color = self.error;
        ctx.set_visuals(v);
        ctx.style_mut(|s| {
            s.animation_time = if self.motion { 0.19 } else { 0. };
            s.spacing.item_spacing = vec2(8., 6.);
            s.spacing.button_padding = vec2(12., 8.);
            s.spacing.interact_size.y = 36.;
            s.spacing.scroll.floating = true;
        });
        typography(ctx);
    }
}
pub fn hex(s: &str) -> Color32 {
    Color32::from_hex(s).expect("known palette")
}

/// Subtle Material 3 elevation shadow tuned for light and dark surfaces.
pub fn elevation_shadow(t: Theme, level: u8, alpha: f32) -> Shadow {
    let base = if t.dark { 0.44 } else { 0.16 };
    let color = Color32::BLACK.gamma_multiply(base * alpha.clamp(0., 1.));
    match level {
        0 => Shadow::NONE,
        1 => Shadow {
            offset: [0, 2],
            blur: 6,
            spread: 0,
            color,
        },
        2 => Shadow {
            offset: [0, 4],
            blur: 12,
            spread: 0,
            color,
        },
        _ => Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color,
        },
    }
}
#[path = "design/type.rs"]
mod typefaces;
use typefaces::typography;
pub use typefaces::{bold, filled_symbol, font_definitions, fonts, medium, symbol, type_scale};
#[path = "design/icons.rs"]
pub mod icons;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Stop,
    Tonal,
    Plain,
    Soft,
}

/// One state layer per target. Press and focus supersede hover.
pub struct Interaction {
    pub hover: f32,
    pub press: f32,
    pub focused: bool,
}

impl Interaction {
    pub fn sample(r: &Response, t: Theme) -> Self {
        Self {
            hover: Spring::FastEffects.sample(&r.ctx, r.id.with("hover"), r.hovered(), t.motion),
            press: motion::press(r, t.motion),
            focused: r.has_focus(),
        }
    }

    fn opacity(&self) -> f32 {
        if self.focused {
            PRESS_ALPHA
        } else {
            (HOVER_ALPHA * self.hover).max(PRESS_ALPHA * self.press)
        }
    }

    /// Round the outside of a list as a unit. Its inner seams soften as a row
    /// gains emphasis, without moving any of the neighboring targets.
    pub fn list_radius(&self, first: bool, last: bool) -> CornerRadius {
        shape::list(
            first,
            last,
            self.hover,
            if self.focused { 1. } else { self.press },
        )
    }

    pub fn paint(
        &self,
        p: &Painter,
        rect: Rect,
        radius: CornerRadius,
        ink: Color32,
        focus: Color32,
    ) {
        let alpha = self.opacity();
        if alpha > 0. {
            p.rect_filled(rect, radius, ink.gamma_multiply(alpha));
        }
        if self.focused {
            // Inside the hit box so a narrow parent clip cannot cut off the ring.
            p.rect_stroke(
                rect.shrink(1.),
                radius - 1,
                Stroke::new(2.5_f32, focus),
                StrokeKind::Inside,
            );
        }
    }
}

/// Soft, optically centered Material 3 Expressive play polygon with filleted corners.
pub(crate) fn rounded_play_polygon(center: Pos2, radius: f32) -> Vec<Pos2> {
    use std::f32::consts::{FRAC_PI_3, TAU};
    const POINTS_PER_CORNER: usize = 7;
    let fillet = radius * 0.24;
    let orbit = (radius - 2.0 * fillet).max(0.0);
    // Align the filleted bounding box to `center`, then apply a subtle +0.07r optical nudge.
    let optical_center = center + vec2(0.5 * fillet - 0.18 * radius, 0.0);
    let mut pts = Vec::with_capacity(3 * POINTS_PER_CORNER);
    for corner in 0..3 {
        let theta = TAU * (corner as f32) / 3.0;
        let arc_center = optical_center + Vec2::angled(theta) * orbit;
        for step in 0..POINTS_PER_CORNER {
            let t = step as f32 / (POINTS_PER_CORNER - 1) as f32;
            let angle = theta + lerp(-FRAC_PI_3..=FRAC_PI_3, t);
            pts.push(arc_center + Vec2::angled(angle) * fillet);
        }
    }
    pts
}

pub fn control(
    ui: &mut Ui,
    t: Theme,
    glyph: &str,
    label: &str,
    kind: Kind,
    size: Vec2,
) -> Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    if !label.is_empty() {
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), label));
    }
    let p = ui.painter();
    let (fill, ink, focus) = match kind {
        Kind::Plain => (Color32::TRANSPARENT, t.text, t.primary),
        _ if !r.enabled() => (t.high, t.muted, t.primary),
        Kind::Primary => (t.primary, t.on_primary, t.on_primary),
        Kind::Tonal | Kind::Stop => (t.accent, t.on_accent, t.on_accent),
        Kind::Soft => (t.container, t.text, t.primary),
    };
    let state = Interaction::sample(&r, t);
    let radius = shape::button(kind, size.y, state.press);
    p.rect_filled(rect, radius, fill);
    state.paint(p, rect, radius, ink, focus);
    if label.is_empty() && glyph == "▶" {
        // Center the rounded M3E play vector, independent of font baselines and bearings.
        let radius = rect.width().min(rect.height()) * 0.24;
        p.add(Shape::convex_polygon(
            rounded_play_polygon(rect.center(), radius),
            ink,
            Stroke::NONE,
        ));
    } else if label.is_empty() {
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph,
            if kind == Kind::Stop {
                filled_symbol(28.)
            } else {
                symbol(if size.x >= 40. { 24. } else { 20. })
            },
            ink,
        );
    } else {
        let font = match kind {
            Kind::Plain => type_scale::label_large(),
            _ if size.y >= 52. => type_scale::emphasized(type_scale::title_medium()),
            _ => type_scale::emphasized(type_scale::label_large()),
        };
        let icon = if glyph.is_empty() { 0. } else { 27. };
        // Let localized actions use the space down to an 8 pt inset before
        // truncating. Keep the hit box and the type scale unchanged.
        let text = elide(p, label, font.clone(), (size.x - 16. - icon).max(0.));
        let w = p.layout_no_wrap(text.clone(), font.clone(), ink).size().x;
        let x = if kind == Kind::Plain {
            rect.left() + ((size.x - w - icon) * 0.5).clamp(8., 15.)
        } else {
            rect.center().x - (w + icon) / 2.
        };
        if icon > 0. {
            p.text(
                pos2(x + 9., rect.center().y),
                Align2::CENTER_CENTER,
                glyph,
                symbol(20.),
                ink,
            );
        }
        p.text(
            pos2(x + icon, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            font,
            ink,
        );
    }
    r.on_hover_cursor(CursorIcon::PointingHand)
}
pub fn elide(p: &Painter, s: &str, f: FontId, w: f32) -> String {
    let s: String = s
        .chars()
        .take(180)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if p.layout_no_wrap(s.clone(), f.clone(), Color32::WHITE)
        .size()
        .x
        <= w
    {
        return s;
    }
    let mut hi = s.chars().count();
    let mut lo = 0;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let text = s.chars().take(mid).collect::<String>() + "…";
        if p.layout_no_wrap(text, f.clone(), Color32::WHITE).size().x <= w {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    s.chars().take(lo).collect::<String>() + "…"
}
pub fn icon(ui: &mut Ui, t: Theme, glyph: &str, tip: &str) -> Response {
    icon_button(ui, t, glyph, tip, Kind::Plain, vec2(40., 40.))
}

pub fn icon_button(
    ui: &mut Ui,
    t: Theme,
    glyph: &str,
    tip: &str,
    kind: Kind,
    size: Vec2,
) -> Response {
    let response = control(ui, t, glyph, "", kind, size);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), tip));
    response.on_hover_text(tip)
}

pub fn toggle(ui: &mut Ui, t: Theme, on: &mut bool, label: &str) -> bool {
    let text = ui.painter().layout(
        label.to_owned(),
        type_scale::body_large(),
        t.text,
        (ui.available_width() - 72.).max(40.),
    );
    let (rect, r) = ui.allocate_exact_size(
        vec2(ui.available_width(), (text.size().y + 14.).max(48.)),
        Sense::click(),
    );
    let r = r.on_hover_cursor(CursorIcon::PointingHand);
    let click = r.clicked();
    if click {
        *on = !*on;
    }
    r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, r.enabled(), *on, label));
    let state = Interaction::sample(&r, t);
    let k = Spring::FastSpatial.sample(ui.ctx(), r.id.with("thumb"), *on, t.motion);
    let p = ui.painter();
    let y = rect.center().y;
    p.galley(pos2(rect.left(), y - text.size().y * 0.5), text, t.text);
    let track = Rect::from_center_size(pos2(rect.right() - 32., y), vec2(52., 32.));
    let (fill, stroke, thumb) = if *on {
        (t.primary, Stroke::NONE, t.on_primary)
    } else {
        (
            t.high,
            Stroke::new(2_f32, t.control_outline),
            t.control_outline,
        )
    };
    p.rect(
        track,
        shape::full(track.height()),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    if state.focused {
        p.rect_stroke(
            track.expand(5.),
            21,
            Stroke::new(2.5_f32, t.primary),
            StrokeKind::Inside,
        );
    }

    // Keep the thumb inside the outline even if a press interrupts the spring.
    let radius = lerp((8. + 4. * k.clamp(0., 1.))..=14., state.press);
    let x = (16. + 20. * k).clamp(radius + 2., track.width() - radius - 2.);
    let center = pos2(track.left() + x, y);
    p.circle_filled(center, 20., t.text.gamma_multiply(state.opacity()));
    p.circle_filled(center, radius, thumb);
    if *on {
        p.text(
            center,
            Align2::CENTER_CENTER,
            crate::design::icons::CHECK,
            symbol(16.),
            t.primary,
        );
    }
    click
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_triangle_is_centered_in_the_send_control() {
        for scale in [1.0, 1.125, 1.5, 2.0] {
            let ctx = Context::default();
            ctx.set_pixels_per_point(scale);
            let t = Theme::new(hex("#0470D1"), true, false);
            let mut center = Pos2::ZERO;
            let out = ctx.run(Default::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    center = icon_button(ui, t, "▶", "Resume", Kind::Primary, Vec2::splat(48.))
                        .rect
                        .center();
                });
            });
            let tri = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Path(p) if p.points.len() >= 12 => Some(Rect::from_points(&p.points)),
                    _ => None,
                })
                .expect("play triangle");
            let radius = 48. * 0.24;
            assert!((tri.center().y - center.y).abs() < 0.001);
            assert!((tri.center().x - (center.x + 0.07 * radius)).abs() < 0.01);
            assert!(tri.center().distance(center) < 1.2);
        }
    }

    #[test]
    fn french_folder_and_drawer_labels_fit_their_smallest_targets() {
        let ctx = Context::default();
        fonts(&ctx);
        let t = Theme::new(hex("#0470D1"), true, false);
        t.apply(&ctx);
        let buttons = [
            (
                crate::design::icons::FOLDER_OPEN,
                "Ouvrir un dossier",
                Kind::Plain,
                vec2(460. - 20. - 253., 40.),
            ),
            (
                crate::design::icons::NOTE_PENCIL,
                "Nouvelle conversation",
                Kind::Tonal,
                vec2(232., 54.),
            ),
        ];
        let out = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                for (glyph, name, kind, size) in buttons {
                    control(ui, t, glyph, name, kind, size);
                }
            });
        });
        for (_, name, _, _) in buttons {
            assert!(
                out.shapes.iter().any(|entry| matches!(&entry.shape,
                Shape::Text(text) if text.galley.job.text == name)),
                "{name}"
            );
        }
    }

    #[test]
    fn focused_send_has_a_contrasting_ring_and_a_single_named_action() {
        let ctx = Context::default();
        fonts(&ctx);
        let t = Theme::new(hex("#0470D1"), true, false);
        t.apply(&ctx);
        let draw = |ui: &mut Ui| {
            icon_button(
                ui,
                t,
                crate::design::icons::ARROW_UP,
                "Send",
                Kind::Primary,
                Vec2::splat(48.),
            )
        };
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| draw(ui).request_focus());
        });
        let input = RawInput {
            events: vec![Event::Key {
                key: Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| assert!(draw(ui).clicked()));
        });
        assert!(out
            .shapes
            .iter()
            .any(|entry| matches!(&entry.shape, Shape::Rect(r)
            if r.stroke.width >= 2. && r.stroke.color == t.on_primary)));
        let labels: Vec<_> = out
            .platform_output
            .events
            .iter()
            .map(|e| e.widget_info())
            .filter(|info| info.typ == WidgetType::Button)
            .map(|info| info.label.as_deref())
            .collect();
        assert_eq!(labels, [Some("Send")]);
    }

    #[test]
    fn switch_commits_before_the_thumb_arrives_and_respects_reduced_motion() {
        for motion in [true, false] {
            let ctx = Context::default();
            fonts(&ctx);
            let t = Theme::new(hex("#0470D1"), false, motion);
            t.apply(&ctx);
            let mut on = false;
            let mut frame = |time: f64, click: Option<Pos2>| {
                let mut input = RawInput {
                    time: Some(time),
                    ..Default::default()
                };
                if let Some(pos) = click {
                    input.events.push(Event::PointerMoved(pos));
                    for pressed in [true, false] {
                        input.events.push(Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        });
                    }
                }
                let out = ctx.run(input, |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(300.);
                        toggle(ui, t, &mut on, "Switch");
                    });
                });
                if click.is_some() {
                    assert!(on);
                    assert!(out.platform_output.events.iter().any(|event| {
                        let info = event.widget_info();
                        info.typ == WidgetType::Checkbox && info.selected == Some(true)
                    }));
                }
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Circle(c) if c.radius <= 14. => Some(c.center),
                        _ => None,
                    })
                    .expect("switch thumb")
            };
            let off = frame(0., None);
            let start = frame(0.1, Some(off));
            let mid = frame(0.15, None);
            let end = frame(1., None);
            assert_eq!(end, off + vec2(20., 0.));
            if motion {
                assert!(start.x < mid.x && mid.x < end.x);
            } else {
                assert_eq!((start, mid), (end, end));
            }
        }
    }

    fn luminance(c: Color32) -> f32 {
        let c = Rgba::from(c);
        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
    }
    #[test]
    fn text_roles_clear_aa_contrast() {
        for dark in [true, false] {
            for seed in [
                hex("#A94DC1"),
                hex("#0470D1"),
                hex("#448822"),
                hex("#AA2616"),
                Color32::BLACK,
                Color32::WHITE,
            ] {
                let t = Theme::new(seed, dark, false);
                for (fg, bg) in [
                    (t.text, t.surface),
                    (t.muted, t.base),
                    (t.muted, t.paper),
                    (t.primary, t.surface),
                    (t.on_primary, t.primary),
                    (t.on_accent, t.accent),
                    (t.success, t.surface),
                    (t.error, t.surface),
                ] {
                    let (a, b) = (luminance(fg), luminance(bg));
                    assert!(
                        (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5,
                        "{fg:?} {bg:?}"
                    );
                }
            }
        }
    }
}
