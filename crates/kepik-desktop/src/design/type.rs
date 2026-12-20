//! Local optical instances of Google Sans Flex and Material Symbols Rounded.
//! The painter works with static faces. No fonts are requested at run time.
use egui::*;

fn named(family: &'static str, size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(family.into()))
}
pub fn bold(size: f32) -> FontId {
    named("Strong", size)
}
pub fn medium(size: f32) -> FontId {
    named("Medium", size)
}
pub fn symbol(size: f32) -> FontId {
    named(
        if size <= 20. {
            "Symbol 20"
        } else {
            "Symbol 24"
        },
        size,
    )
}
pub fn filled_symbol(size: f32) -> FontId {
    named("Symbol selected", size)
}

/// Material baseline roles. Optical size and weight are independent from
/// the user's zoom. A display face only enters at display/heading sizes.
pub mod type_scale {
    use super::*;
    pub fn display_large() -> FontId {
        FontId::proportional(57.)
    }
    pub fn display_medium() -> FontId {
        FontId::proportional(45.)
    }
    pub fn display_small() -> FontId {
        FontId::proportional(36.)
    }
    pub fn headline_large() -> FontId {
        FontId::proportional(32.)
    }
    pub fn headline_medium() -> FontId {
        FontId::proportional(28.)
    }
    pub fn headline_small() -> FontId {
        FontId::proportional(24.)
    }
    pub fn title_large() -> FontId {
        FontId::proportional(22.)
    }
    pub fn title_medium() -> FontId {
        medium(16.)
    }
    pub fn title_small() -> FontId {
        medium(14.)
    }
    pub fn body_large() -> FontId {
        FontId::proportional(16.)
    }
    pub fn body_medium() -> FontId {
        FontId::proportional(14.)
    }
    pub fn body_small() -> FontId {
        FontId::proportional(12.)
    }
    pub fn label_large() -> FontId {
        medium(14.)
    }
    pub fn label_medium() -> FontId {
        medium(12.)
    }
    pub fn label_small() -> FontId {
        medium(11.)
    }
    pub fn code_medium() -> FontId {
        FontId::monospace(14.)
    }
    pub fn code_small() -> FontId {
        FontId::monospace(12.)
    }

    pub fn emphasized(face: FontId) -> FontId {
        if face.size >= 24. {
            named("Display", face.size)
        } else if face.family == FontFamily::Proportional {
            medium(face.size)
        } else {
            bold(face.size)
        }
    }
}

pub(super) fn typography(ctx: &Context) {
    use type_scale::*;
    ctx.style_mut(|s| {
        s.text_styles.insert(TextStyle::Body, body_large());
        s.text_styles.insert(TextStyle::Small, body_small());
        s.text_styles.insert(TextStyle::Button, label_large());
        s.text_styles
            .insert(TextStyle::Heading, emphasized(headline_small()));
        s.text_styles.insert(TextStyle::Monospace, code_medium());
    });
}
pub fn fonts(ctx: &Context) {
    ctx.set_fonts(font_definitions());
}

pub fn font_definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    // Prune unused egui default fonts (Ubuntu-Light and monochrome emoji fonts)
    // while keeping Hack for Monospace so code blocks keep full ASCII coverage.
    for unused in ["Ubuntu-Light", "NotoEmoji-Regular", "emoji-icon-font"] {
        defs.font_data.remove(unused);
    }
    for order in defs.families.values_mut() {
        order.retain(|name| {
            !matches!(
                name.as_str(),
                "Ubuntu-Light" | "NotoEmoji-Regular" | "emoji-icon-font"
            )
        });
    }
    // Fill text gaps before any fallback, including code blocks.
    // Material icons use separate families below and never consult this face.
    const SYMBOLS: &str = "DejaVu Sans Symbols";
    defs.font_data.insert(
        SYMBOLS.into(),
        FontData::from_static(include_bytes!("../../assets/DejaVuSans-Symbols.ttf")).into(),
    );
    // Share one static face across text families. Keep Latin and symbols first.
    const HAN: &str = "Noto Sans SC";
    defs.font_data.insert(
        HAN.into(),
        FontData::from_static(include_bytes!("../../assets/NotoSansSC-Han.ttf")).into(),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let fonts = defs.families.entry(family).or_default();
        fonts.insert(1.min(fonts.len()), SYMBOLS.into());
        fonts.push(HAN.into());
    }
    let fallback = defs.families[&FontFamily::Proportional].clone();
    for (name, bytes, family) in [
        (
            "Google Sans Flex",
            &include_bytes!("../../assets/GoogleSansFlex-Body.ttf")[..],
            FontFamily::Proportional,
        ),
        (
            "Google Sans Flex Medium",
            &include_bytes!("../../assets/GoogleSansFlex-Medium.ttf")[..],
            medium(16.).family,
        ),
        (
            "Google Sans Flex Bold",
            &include_bytes!("../../assets/GoogleSansFlex-Bold.ttf")[..],
            bold(16.).family,
        ),
        (
            "Google Sans Flex Display",
            &include_bytes!("../../assets/GoogleSansFlex-Display.ttf")[..],
            named("Display", 36.).family,
        ),
    ] {
        defs.font_data
            .insert(name.into(), FontData::from_static(bytes).into());
        let mut order = vec![name.to_owned()];
        order.extend(fallback.iter().cloned());
        defs.families.insert(family, order);
    }
    for (name, bytes, family) in [
        (
            "Rounded 20",
            &include_bytes!("../../assets/MaterialSymbolsRounded-Small.ttf")[..],
            symbol(20.).family,
        ),
        (
            "Rounded 24",
            &include_bytes!("../../assets/MaterialSymbolsRounded-Outline.ttf")[..],
            symbol(24.).family,
        ),
        (
            "Rounded active",
            &include_bytes!("../../assets/MaterialSymbolsRounded-Filled.ttf")[..],
            filled_symbol(24.).family,
        ),
    ] {
        defs.font_data
            .insert(name.into(), FontData::from_static(bytes).into());
        defs.families.insert(family, vec![name.to_owned()]);
    }
    defs
}

#[test]
fn chinese_text_uses_distinct_glyphs_in_labels_prose_and_code() {
    use type_scale::*;
    let ctx = Context::default();
    fonts(&ctx);
    let _ = ctx.run(RawInput::default(), |ctx| {
        ctx.fonts(|fonts| {
            for face in [
                body_large(),
                label_large(),
                emphasized(label_large()),
                emphasized(display_small()),
                code_medium(),
            ] {
                assert!(
                    fonts.has_glyphs(&face, "DeepSeek V4.1 Flash 免费 · 中文模型，測試。"),
                    "{face:?}"
                );
                let pair = fonts.layout_no_wrap("中文".into(), face.clone(), Color32::WHITE);
                let glyphs = &pair.rows[0].glyphs;
                assert_ne!(glyphs[0].uv_rect.min, glyphs[1].uv_rect.min);
                let latin = fonts.layout_no_wrap("Ag".into(), face, Color32::WHITE);
                assert_eq!(pair.size().y, latin.size().y);
            }
            assert!(!fonts.has_glyph(&symbol(20.), '中'));
        });
    });
}

#[test]
fn hierarchy_uses_real_weights_and_keeps_body_readable() {
    use type_scale::*;
    let defs = font_definitions();
    let face = |f: FontId| defs.families[&f.family][0].clone();
    assert_eq!(face(body_large()), "Google Sans Flex");
    assert_eq!(face(emphasized(body_large())), "Google Sans Flex Medium");
    assert_eq!(face(emphasized(label_large())), "Google Sans Flex Bold");
    assert_eq!(
        face(emphasized(display_medium())),
        "Google Sans Flex Display"
    );
    assert_ne!(face(symbol(20.)), face(symbol(24.)));
    assert_ne!(face(symbol(24.)), face(filled_symbol(24.)));
    let ctx = Context::default();
    fonts(&ctx);
    let _ = ctx.run(RawInput::default(), |ctx| {
        ctx.fonts(|fonts| {
            assert!(
                fonts.has_glyphs(&title_small(), "Bruno  →  Cleo"),
                "missing subagent arrow"
            );
            for f in [
                body_medium(),
                title_medium(),
                emphasized(display_small()),
                emphasized(label_large()),
            ] {
                assert!(fonts.has_glyphs(&f, "Œuvre — déjà écrite à Noël…"));
                assert!(fonts.glyph_width(&f, 'é') > 1.);
            }
        });
    });
}
