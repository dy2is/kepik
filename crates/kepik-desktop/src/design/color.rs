//! Material Color Utilities roles. Resolve colors once per appearance
//! change. A source swatch is never assumed to be a legible foreground.
use super::PRESS_ALPHA;
use egui::{Color32, Rgba};
use material_colors::{
    blend::harmonize,
    color::Rgb,
    contrast::ratio_of_tones,
    dynamic_color::{
        ContrastCurve, DynamicColor, DynamicScheme, Platform, Role, SpecVersion, Variant,
    },
    hct::Hct,
    palette::TonalPalette,
    scheme::{variant::SchemeCmf, Scheme},
};

#[derive(Clone, Copy)]
pub struct Theme {
    pub text: Color32,
    pub muted: Color32,
    pub primary: Color32,
    pub on_primary: Color32,
    pub primary_container: Color32,
    pub on_primary_container: Color32,
    pub secondary: Color32,
    pub on_secondary: Color32,
    /// Secondary container and its foreground, used for selection.
    pub accent: Color32,
    pub on_accent: Color32,
    pub tertiary: Color32,
    pub on_tertiary: Color32,
    pub tertiary_container: Color32,
    pub on_tertiary_container: Color32,
    pub error: Color32,
    pub on_error: Color32,
    pub error_container: Color32,
    pub on_error_container: Color32,
    pub success: Color32,
    pub surface: Color32,
    pub lowest: Color32,
    pub base: Color32,
    pub container: Color32,
    pub raised: Color32,
    pub high: Color32,
    pub paper: Color32,
    pub inverse: Color32,
    pub on_inverse: Color32,
    pub inverse_primary: Color32,
    pub outline: Color32,
    pub control_outline: Color32,
    pub scrim: Color32,
    pub tint: Color32,
    pub dark: bool,
    pub motion: bool,
}

fn rgb(c: Rgb) -> Color32 {
    Color32::from_rgb(c.red, c.green, c.blue)
}

fn source(c: Color32) -> Rgb {
    Rgb::new(c.r(), c.g(), c.b())
}

fn luminance(c: Color32) -> f32 {
    let c = Rgba::from(c);
    0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
}

fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Used only for a mark on a raw, potentially near-black or near-white swatch.
pub fn swatch_ink(fill: Color32) -> Color32 {
    if contrast(Color32::WHITE, fill) > contrast(Color32::BLACK, fill) {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

/// Search only the HCT tone axis. The result is checked after gamut mapping
/// and 8-bit quantization. Return unchanged colors without converting to HCT.
fn tone_toward(color: Color32, mut best: Color32, meets: impl Fn(Color32) -> bool) -> Color32 {
    if meets(color) {
        return color;
    }
    let hct = Hct::new(source(color));
    let mut lo = hct.get_tone();
    let mut hi = if best == Color32::WHITE { 100. } else { 0. };
    for _ in 0..8 {
        let tone = (lo + hi) * 0.5;
        let candidate = rgb(Hct::from(hct.get_hue(), hct.get_chroma(), tone).into());
        if meets(candidate) {
            best = candidate;
            hi = tone;
        } else {
            lo = tone;
        }
    }
    best
}

fn readable(ink: Color32, background: Color32, floor: f32, layer: f32) -> Color32 {
    tone_toward(ink, swatch_ink(background), |c| {
        contrast(c, background.lerp_to_gamma(c, layer)) >= floor
    })
}

fn interactive(fill: Color32, foreground: Rgb) -> (Color32, Color32) {
    let ink = readable(rgb(foreground), fill, 4.5, PRESS_ALPHA);
    // Near middle gray even black or white can fall short under a 10% wash.
    // Adjust the fill only when changing ink alone cannot meet the floor.
    let fill = tone_toward(fill, swatch_ink(ink), |c| {
        contrast(ink, c.lerp_to_gamma(ink, PRESS_ALPHA)) >= 4.5
    });
    (fill, ink)
}

// Pin the effective reference spec for each non-watch variant. CMF uses a
// dedicated two-source constructor that builds its own tertiary palette.
fn dynamic_scheme(
    seed: Color32,
    second: Option<Color32>,
    dark: bool,
    style: Variant,
    level: f64,
) -> DynamicScheme {
    let first = Hct::new(source(seed));
    let spec = match style {
        Variant::Cmf => {
            return SchemeCmf::with_sources(
                first,
                second.map(|c| Hct::new(source(c))),
                dark,
                Some(level),
                Platform::Phone,
            )
            .scheme
        }
        Variant::Expressive | Variant::TonalSpot | Variant::Vibrant | Variant::Neutral => {
            SpecVersion::Spec2025
        }
        Variant::Monochrome
        | Variant::Content
        | Variant::Fidelity
        | Variant::Rainbow
        | Variant::FruitSalad => SpecVersion::Spec2021,
    };
    DynamicScheme::from_spec(first, style, dark, Some(level), Platform::Phone, spec)
}

// MCU Java TonalPalette (e7dd2e6, tone/getHct) averages neighboring tones
// for yellow at T99. material-colors 0.5.0 solves T99 directly, making pale
// colors too saturated. Use the resolved palette hue, not the seed hue.
fn yellow_99(palette: TonalPalette) -> Rgb {
    let a = palette.tone(98);
    let b = palette.tone(100);
    let average = |x: u8, y: u8| (u16::from(x) + u16::from(y)).div_ceil(2) as u8;
    Rgb::new(
        average(a.red, b.red),
        average(a.green, b.green),
        average(a.blue, b.blue),
    )
}

fn resolve_roles(scheme: DynamicScheme) -> Scheme {
    let mut roles = Scheme::from(scheme.clone());
    let resolve = scheme.resolver();
    let neutral = scheme.neutral_palette;
    if Hct::is_yellow(neutral.hue()) && resolve.tone(Role::Surface) == 99. {
        let surface = yellow_99(neutral);
        roles.surface = surface;
        roles.background = surface;
        roles.surface_bright = surface;
    }
    if Hct::is_yellow(scheme.primary_palette.hue()) && resolve.tone(Role::InversePrimary) == 99. {
        roles.inverse_primary = yellow_99(scheme.primary_palette);
    }

    // At black a fused multiply-add can produce a slightly negative L*.
    // The port treats that as an invalid contrast input and falls back to
    // white. Clamp the input, then follow the 2021 single-background rule.
    if matches!(scheme.variant, Variant::Fidelity | Variant::Content) {
        for (role, palette, output) in [
            (
                Role::PrimaryContainer,
                scheme.primary_palette,
                &mut roles.on_primary_container,
            ),
            (
                Role::TertiaryContainer,
                scheme.tertiary_palette,
                &mut roles.on_tertiary_container,
            ),
        ] {
            if resolve.context().raw_tone(role.color()) < 0. {
                let bg = resolve.tone(role).max(0.);
                let level = scheme.contrast_level;
                let ratio = ContrastCurve::new(3., 4.5, 7., 11.).get(level);
                let mut fg = DynamicColor::foreground_tone(0., 4.5);
                if level < 0. || ratio_of_tones(bg, fg) < ratio {
                    fg = DynamicColor::foreground_tone(bg, ratio);
                }
                *output = palette.get_hct(fg).into();
            }
        }
    }
    roles
}

impl Theme {
    /// A match inside the selected row must remain distinct even when the
    /// primary and secondary containers resolve to the same tone.
    pub fn match_colors(self, selected: bool) -> (Color32, Color32) {
        let row = if selected {
            self.accent
        } else {
            self.container
        };
        if contrast(self.primary_container, row) >= 3. {
            (self.primary_container, self.on_primary_container)
        } else if selected {
            (self.on_accent, self.accent)
        } else {
            (self.primary, self.on_primary)
        }
    }

    pub fn new(seed: Color32, dark: bool, motion: bool) -> Self {
        Self::with_style(seed, dark, motion, Variant::Expressive, 0.)
    }

    pub fn with_style(seed: Color32, dark: bool, motion: bool, style: Variant, level: f64) -> Self {
        Self::with_sources(seed, None, dark, motion, style, level)
    }

    pub fn with_sources(
        seed: Color32,
        second: Option<Color32>,
        dark: bool,
        motion: bool,
        style: Variant,
        level: f64,
    ) -> Self {
        let s = resolve_roles(dynamic_scheme(seed, second, dark, style, level));
        let text = rgb(s.on_surface);
        let floor = if level >= 0.5 { 7. } else { 4.5 };
        // Some dark 2021 palettes fall just below 7 even with white ink
        // after a press. Only then adjust the top container's tone.
        let high = tone_toward(rgb(s.surface_container_highest), swatch_ink(text), |c| {
            contrast(text, c.lerp_to_gamma(text, PRESS_ALPHA)) >= floor
        });
        let lowest = rgb(s.surface_container_lowest);
        let raised = rgb(s.surface_container_high);
        let pressed = high.lerp_to_gamma(text, PRESS_ALPHA);
        let foreground = |c| readable(rgb(c), pressed, floor, 0.);
        let (primary, on_primary) = interactive(foreground(s.primary), s.on_primary);
        let (secondary, on_secondary) = interactive(foreground(s.secondary), s.on_secondary);
        let (tertiary, on_tertiary) = interactive(foreground(s.tertiary), s.on_tertiary);
        let (error, on_error) = interactive(foreground(s.error), s.on_error);
        let (primary_container, on_primary_container) =
            interactive(rgb(s.primary_container), s.on_primary_container);
        let (accent, on_accent) = interactive(rgb(s.secondary_container), s.on_secondary_container);
        let (tertiary_container, on_tertiary_container) =
            interactive(rgb(s.tertiary_container), s.on_tertiary_container);
        let (error_container, on_error_container) =
            interactive(rgb(s.error_container), s.on_error_container);
        let (inverse, on_inverse) = interactive(rgb(s.inverse_surface), s.inverse_on_surface);
        let inverse_primary = readable(rgb(s.inverse_primary), inverse, 4.5, PRESS_ALPHA);
        // Success is a Kepik extension. Monochrome retains MCU's error role
        // and communicates successful outcomes with a check and a label.
        let success = if style == Variant::Monochrome {
            text
        } else {
            let green = Hct::new(harmonize(Rgb::new(25, 100, 73), source(seed)));
            foreground(
                Hct::from(
                    green.get_hue(),
                    green.get_chroma(),
                    Hct::new(s.error).get_tone(),
                )
                .into(),
            )
        };
        Self {
            dark,
            motion,
            tint: seed,
            text,
            muted: foreground(s.on_surface_variant),
            primary,
            on_primary,
            primary_container,
            on_primary_container,
            secondary,
            on_secondary,
            accent,
            on_accent,
            tertiary,
            on_tertiary,
            tertiary_container,
            on_tertiary_container,
            error,
            on_error,
            error_container,
            on_error_container,
            success,
            surface: rgb(s.surface),
            lowest,
            base: rgb(s.surface_container_low),
            container: rgb(s.surface_container),
            raised,
            high,
            paper: if dark { raised } else { lowest },
            inverse,
            on_inverse,
            inverse_primary,
            outline: rgb(s.outline_variant),
            control_outline: readable(rgb(s.outline), high, 3., 0.),
            scrim: rgb(s.scrim),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VARIANTS: [Variant; 10] = [
        Variant::Expressive,
        Variant::TonalSpot,
        Variant::Vibrant,
        Variant::Neutral,
        Variant::Monochrome,
        Variant::Fidelity,
        Variant::Content,
        Variant::Rainbow,
        Variant::FruitSalad,
        Variant::Cmf,
    ];

    #[test]
    fn yellow_tone_99_uses_the_reference_palette_midpoint_on_light_surfaces() {
        // Java MCU e7dd2e6, SchemeVibrant, SPEC_2025, PHONE.
        let moss = Color32::from_rgb(104, 141, 57);
        for level in [0., 0.5, 1.] {
            let scheme = dynamic_scheme(moss, None, false, Variant::Vibrant, level);
            assert!(!Hct::is_yellow(scheme.source_color_hct.get_hue()));
            let roles = resolve_roles(scheme);
            assert_eq!(roles.surface, Rgb::new(252, 255, 222));
            assert_eq!(roles.surface_bright, roles.surface);
            assert_eq!(roles.background, roles.surface);
            let dark = resolve_roles(dynamic_scheme(moss, None, true, Variant::Vibrant, level));
            assert_eq!(dark.surface, Rgb::new(13, 16, 0));
            let t = Theme::with_style(moss, false, false, Variant::Vibrant, level);
            assert_eq!(t.surface, rgb(roles.surface));
        }
    }

    #[test]
    fn black_source_and_inverse_yellow_follow_java_reference_tones() {
        for style in [Variant::Content, Variant::Fidelity] {
            for (dark, level, gray) in [
                (false, 0., 132),
                (false, 0.5, 167),
                (false, 1., 208),
                (true, 0., 117),
            ] {
                let roles = resolve_roles(dynamic_scheme(Color32::BLACK, None, dark, style, level));
                assert_eq!(roles.on_primary_container, Rgb::new(gray, gray, gray));
                assert_eq!(roles.on_tertiary_container, Rgb::new(gray, gray, gray));
            }
        }
        let yellow = Color32::from_rgb(234, 255, 0);
        let scheme = dynamic_scheme(yellow, None, false, Variant::Neutral, 0.);
        assert_eq!(
            resolve_roles(scheme).inverse_primary,
            Rgb::new(254, 253, 244)
        );
    }

    #[test]
    fn every_variant_uses_its_effective_phone_spec() {
        for variant in VARIANTS {
            let scheme = dynamic_scheme(Color32::BLUE, None, false, variant, 0.);
            let expected = DynamicScheme::fallback_spec_version(SpecVersion::Spec2026, variant);
            assert_eq!(scheme.spec_version, expected);
            assert_eq!(scheme.variant, variant);
            assert_eq!(scheme.platform, Platform::Phone);
        }
    }

    #[test]
    fn cmf_second_source_controls_tertiary_without_replacing_primary() {
        let seed = Color32::from_rgb(112, 76, 185);
        let lagoon = Color32::from_rgb(0, 137, 147);
        for dark in [false, true] {
            for level in [0., 0.5, 1.] {
                let cmf =
                    |second| Theme::with_sources(seed, second, dark, false, Variant::Cmf, level);
                let single = cmf(None);
                let repeated = cmf(Some(seed));
                let distinct = cmf(Some(lagoon));
                assert_eq!(single.tertiary, repeated.tertiary);
                assert_eq!(single.tertiary_container, repeated.tertiary_container);
                assert_eq!(single.primary, distinct.primary);
                assert_eq!(single.secondary, distinct.secondary);
                assert_ne!(single.tertiary, distinct.tertiary);
                assert_ne!(single.tertiary_container, distinct.tertiary_container);
                let scheme = dynamic_scheme(seed, Some(lagoon), dark, Variant::Cmf, level);
                let source = Hct::new(source(lagoon));
                assert_eq!(scheme.tertiary_palette.hue(), source.get_hue());
                assert_eq!(scheme.tertiary_palette.chroma(), source.get_chroma());
                for (fill, ink) in [
                    (distinct.tertiary, distinct.on_tertiary),
                    (distinct.tertiary_container, distinct.on_tertiary_container),
                ] {
                    assert!(contrast(fill.lerp_to_gamma(ink, PRESS_ALPHA), ink) >= 4.5);
                }
            }
        }
    }

    #[test]
    fn generated_roles_keep_tonal_order_and_readable_pairings() {
        for seed in [
            Color32::BLACK,
            Color32::WHITE,
            Color32::BLUE,
            Color32::YELLOW,
            Color32::from_rgb(0, 137, 147),
            Color32::from_rgb(188, 60, 110),
            Color32::from_rgb(112, 76, 185),
            Color32::from_gray(119),
            Color32::RED,
            Color32::GREEN,
        ] {
            for style in VARIANTS {
                for dark in [false, true] {
                    let mut previous = 0.;
                    for level in [0., 0.5, 1.] {
                        let t = Theme::with_style(seed, dark, false, style, level);
                        let context = format!("{seed:?} {style:?} dark={dark} contrast={level}");
                        let surfaces = [t.lowest, t.base, t.container, t.raised, t.high];
                        for (selected, row) in [(true, t.accent), (false, t.container)] {
                            let (mark, label) = t.match_colors(selected);
                            assert!(
                                contrast(mark, row) >= 3.,
                                "match lost against row {context}"
                            );
                            assert!(contrast(mark, label) >= 4.5, "unreadable match {context}");
                        }
                        if style == Variant::Monochrome {
                            for c in surfaces.into_iter().chain([
                                t.primary,
                                t.secondary,
                                t.tertiary,
                                t.text,
                                t.muted,
                                t.success,
                                t.accent,
                                t.on_accent,
                                t.control_outline,
                                t.primary_container,
                                t.tertiary_container,
                            ]) {
                                assert!(c.r() == c.g() && c.g() == c.b(), "{context}: {c:?}");
                            }
                            if level == 0. {
                                assert!(t.error.r() > t.error.g(), "{context}: error lost its hue");
                            }
                        }
                        for pair in surfaces.windows(2) {
                            let (a, b) = (luminance(pair[0]), luminance(pair[1]));
                            assert!(if dark { a < b } else { a > b }, "{context}: {pair:?}");
                        }
                        for fill in surfaces.into_iter().chain([t.surface, t.paper]) {
                            for ink in [
                                t.text,
                                t.muted,
                                t.primary,
                                t.secondary,
                                t.tertiary,
                                t.error,
                                t.success,
                            ] {
                                assert!(contrast(fill, ink) >= 4.5, "{context}: {fill:?} {ink:?}");
                                let pressed = fill.lerp_to_gamma(t.text, PRESS_ALPHA);
                                let floor = if level == 0. { 4.5 } else { 7. };
                                assert!(
                                    contrast(pressed, ink) >= floor,
                                    "{context}: {pressed:?} {ink:?}"
                                );
                            }
                            assert!(contrast(fill, t.control_outline) >= 3., "{context}");
                        }
                        for (fill, ink) in [
                            (t.primary, t.on_primary),
                            (t.primary_container, t.on_primary_container),
                            (t.secondary, t.on_secondary),
                            (t.accent, t.on_accent),
                            (t.tertiary, t.on_tertiary),
                            (t.tertiary_container, t.on_tertiary_container),
                            (t.error, t.on_error),
                            (t.error_container, t.on_error_container),
                            (t.inverse, t.on_inverse),
                            (t.inverse, t.inverse_primary),
                        ] {
                            for alpha in [0., super::super::HOVER_ALPHA, PRESS_ALPHA] {
                                assert!(
                                    contrast(fill.lerp_to_gamma(ink, alpha), ink) >= 4.5,
                                    "{context}: {fill:?} {ink:?} at alpha={alpha}"
                                );
                            }
                        }
                        assert!(contrast(seed, swatch_ink(seed)) >= 4.5);
                        let body = contrast(t.text, t.surface);
                        assert!(body >= previous, "{context}: {body} < {previous}");
                        previous = body;
                    }
                }
            }
        }
    }

    #[test]
    fn state_layer_can_require_more_contrast_than_a_resting_pair() {
        let gray = Color32::from_gray(115);
        let fill = Color32::WHITE;
        let ink = readable(gray, fill, 4.5, PRESS_ALPHA);
        assert!(contrast(fill, gray) >= 4.5);
        assert_ne!(gray, ink);
        assert!(contrast(fill.lerp_to_gamma(ink, PRESS_ALPHA), ink) >= 4.5);
        let (fill, ink) = interactive(Color32::from_gray(119), Rgb::new(0, 0, 0));
        assert_ne!(fill, Color32::from_gray(119));
        assert!(contrast(fill.lerp_to_gamma(ink, PRESS_ALPHA), ink) >= 4.5);
    }
}
