//! Material color roles and controls, shared by every desktop surface.
use egui::*;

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
        v.window_corner_radius = CornerRadius::same(24);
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
    Tonal,
    Plain,
    Soft,
    Outline,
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
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), label));
    let p = ui.painter();
    let (fill, ink) = match kind {
        Kind::Primary => (t.primary, t.on_primary),
        Kind::Tonal => (t.accent, t.on_accent),
        Kind::Plain => (Color32::TRANSPARENT, t.text),
        Kind::Soft => (t.container, t.text),
        Kind::Outline => (t.surface, t.text),
    };
    let pressed = r.is_pointer_button_down_on();
    let duration = if t.motion { 0.14 } else { 0. };
    let hover = ui
        .ctx()
        .animate_bool_with_time(r.id.with("over"), r.hovered(), duration);
    let force = ui
        .ctx()
        .animate_bool_with_time(r.id.with("press"), pressed, duration);
    let radius = (size.y * 0.5 - force * 9.) as u8;
    let rect = rect.shrink(force);
    let stroke = if r.has_focus() {
        Stroke::new(2.0f32, t.primary)
    } else if kind == Kind::Outline {
        Stroke::new(1.0f32, t.outline)
    } else {
        Stroke::NONE
    };
    p.rect(rect, radius, fill, stroke, StrokeKind::Inside);
    p.rect_filled(
        rect,
        radius,
        ink.gamma_multiply(0.08 * hover + 0.07 * force),
    );
    if label.is_empty() {
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph,
            symbol(if size.x >= 46. { 24. } else { 21. }),
            ink,
        );
    } else {
        let font = if kind == Kind::Plain {
            FontId::proportional(15.)
        } else {
            bold(14.5)
        };
        let pad = if size.x < 100. { 10. } else { 15. };
        let icon = if glyph.is_empty() { 0. } else { 27. };
        let text = elide(p, label, font.clone(), (size.x - pad * 2. - icon).max(0.));
        let w = p.layout_no_wrap(text.clone(), font.clone(), ink).size().x;
        let x = if kind == Kind::Plain {
            rect.left() + pad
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
    control(ui, t, glyph, "", Kind::Plain, vec2(40., 40.)).on_hover_text(tip)
}
pub fn toggle(ui: &mut Ui, t: Theme, on: &mut bool, label: &str) -> bool {
    let text = ui.painter().layout(
        label.to_owned(),
        FontId::proportional(16.),
        t.text,
        (ui.available_width() - 66.).max(40.),
    );
    let (rect, r) = ui.allocate_exact_size(
        vec2(ui.available_width(), (text.size().y + 14.).max(48.)),
        Sense::click(),
    );
    r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, r.enabled(), *on, label));
    let r = r.on_hover_cursor(CursorIcon::PointingHand);
    let click = r.clicked();
    if click {
        *on = !*on;
    }
    let k = ui.ctx().animate_bool(r.id, *on);
    let p = ui.painter();
    let y = rect.center().y;
    p.galley(pos2(rect.left(), y - text.size().y * 0.5), text, t.text);
    let track = Rect::from_center_size(pos2(rect.right() - 27., y), vec2(52., 32.));
    let fill = if *on { t.primary } else { t.high };
    p.rect(
        track,
        16,
        fill,
        Stroke::new(1.5f32, if *on { t.primary } else { t.muted }),
        StrokeKind::Inside,
    );
    let center = pos2(track.left() + 16. + 20. * k, y);
    p.circle_filled(
        center,
        8. + 4. * k,
        if *on { t.on_primary } else { t.muted },
    );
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
