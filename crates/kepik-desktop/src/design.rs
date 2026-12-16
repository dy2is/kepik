//! Material color roles and controls, shared by every desktop surface.
// Setup also includes this module by path, outside Desktop's module tree.
#[path = "design/motion.rs"]
pub mod motion;

use egui::*;
use motion::Spring;

#[derive(Clone, Copy)]
pub struct Theme {
    pub text: Color32,
    pub muted: Color32,
    pub primary: Color32,
    pub on_primary: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub surface: Color32,
    pub container: Color32,
    pub high: Color32,
    pub outline: Color32,
    control_outline: Color32,
    pub error: Color32,
    pub success: Color32,
    pub base: Color32,
    pub paper: Color32,
    pub tint: Color32,
    pub tertiary: Color32,
    pub dark: bool,
    pub motion: bool,
}
impl Theme {
    pub fn new(seed: Color32, dark: bool, motion: bool) -> Self {
        use material_colors::{
            color::Rgb,
            dynamic_color::{SpecVersion, Variant},
            theme::ThemeBuilder,
        };
        let source = Rgb::new(seed.r(), seed.g(), seed.b());
        // Keep the system hue while limiting chroma on large reading surfaces.
        let pair = ThemeBuilder::with_source(source)
            .spec_version(SpecVersion::Spec2025)
            .variant(Variant::TonalSpot)
            .build()
            .schemes;
        let s = if dark { pair.dark } else { pair.light };
        let emphasis = ThemeBuilder::with_source(source)
            .spec_version(SpecVersion::Spec2025)
            .variant(Variant::Vibrant)
            .build()
            .schemes;
        let emphasis = if dark { emphasis.dark } else { emphasis.light };
        let rgb = |v: Rgb| Color32::from_rgb(v.red, v.green, v.blue);
        Self {
            dark,
            motion,
            text: rgb(s.on_surface),
            muted: rgb(s.on_surface_variant),
            primary: rgb(emphasis.primary),
            on_primary: rgb(emphasis.on_primary),
            accent: rgb(s.secondary_container),
            on_accent: rgb(s.on_secondary_container),
            surface: rgb(s.surface),
            container: rgb(s.surface_container),
            high: rgb(s.surface_container_highest),
            outline: rgb(s.outline_variant),
            control_outline: rgb(s.outline),
            error: rgb(s.error),
            success: if dark { hex("#92DEBC") } else { hex("#196449") },
            base: rgb(s.surface_container_low),
            paper: if dark {
                rgb(s.surface_container_high)
            } else {
                rgb(s.surface_container_lowest)
            },
            tint: seed,
            tertiary: rgb(s.tertiary_container),
        }
    }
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
        v.window_corner_radius = CornerRadius::same(28);
        ctx.set_visuals(v);
        ctx.style_mut(|s| {
            s.animation_time = if self.motion { 0.19 } else { 0. };
            s.spacing.item_spacing = vec2(8., 6.);
            s.spacing.button_padding = vec2(12., 8.);
            s.spacing.interact_size.y = 36.;
            s.spacing.scroll.floating = true;
            s.text_styles
                .insert(TextStyle::Body, FontId::proportional(16.));
            s.text_styles.insert(TextStyle::Button, bold(14.));
            s.text_styles.insert(TextStyle::Heading, bold(24.));
        });
    }
}
pub fn hex(s: &str) -> Color32 {
    Color32::from_hex(s).expect("known palette")
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("DM Bold".into()))
}
pub fn symbol(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Kepik Icons".into()))
}
pub fn fonts(ctx: &Context) {
    ctx.set_fonts(font_definitions());
}
pub fn font_definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    for (name, bytes) in [
        (
            "DM Sans",
            &include_bytes!("../assets/DM-Sans-Regular.ttf")[..],
        ),
        ("DM Bold", &include_bytes!("../assets/DM-Sans-Bold.ttf")[..]),
    ] {
        defs.font_data
            .insert(name.into(), FontData::from_static(bytes).into());
    }
    defs.families
        .get_mut(&FontFamily::Proportional)
        .unwrap()
        .insert(0, "DM Sans".into());
    egui_phosphor::add_to_fonts(&mut defs, egui_phosphor::Variant::Regular);
    defs.families
        .insert(symbol(16.).family, vec!["phosphor".into()]);
    let mut bold = defs.families[&FontFamily::Proportional].clone();
    bold.insert(0, "DM Bold".into());
    defs.families
        .insert(FontFamily::Name("DM Bold".into()), bold);
    defs
}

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
            0.10
        } else {
            (0.08 * self.hover).max(0.10 * self.press)
        }
    }

    /// Round the outside of a list as a unit. Its inner seams soften as a row
    /// gains emphasis, without moving any of the neighboring targets.
    pub fn list_radius(&self, first: bool, last: bool) -> CornerRadius {
        let seam = if self.focused {
            16
        } else {
            lerp((4. + 8. * self.hover)..=16., self.press).round() as u8
        };
        let top = if first { 16 } else { seam };
        let bottom = if last { 16 } else { seam };
        CornerRadius {
            nw: top,
            ne: top,
            sw: bottom,
            se: bottom,
        }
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

fn button_radius(kind: Kind, height: f32, press: f32) -> CornerRadius {
    let full = height * 0.5;
    let (rest, down) = match kind {
        Kind::Stop => (16., full),
        _ if height >= 48. => (full, 12.),
        _ => (full, 8.),
    };
    CornerRadius::same(lerp(rest..=down, press).round() as u8)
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
    let radius = button_radius(kind, size.y, state.press);
    p.rect_filled(rect, radius, fill);
    state.paint(p, rect, radius, ink, focus);
    if label.is_empty() {
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph,
            symbol(if size.x >= 40. { 24. } else { 20. }),
            ink,
        );
    } else {
        let font = match kind {
            Kind::Plain => FontId::proportional(15.),
            _ if size.y >= 52. => bold(16.),
            _ => bold(14.),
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
        FontId::proportional(16.),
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
    p.rect(track, 16, fill, stroke, StrokeKind::Inside);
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
            egui_phosphor::regular::CHECK,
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
    fn french_folder_and_drawer_labels_fit_their_smallest_targets() {
        let ctx = Context::default();
        fonts(&ctx);
        let t = Theme::new(hex("#0470D1"), true, false);
        t.apply(&ctx);
        let buttons = [
            (
                egui_phosphor::regular::FOLDER_OPEN,
                "Ouvrir un dossier",
                Kind::Plain,
                vec2(460. - 20. - 253., 40.),
            ),
            (
                egui_phosphor::regular::NOTE_PENCIL,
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
                egui_phosphor::regular::ARROW_UP,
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
