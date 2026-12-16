use super::parse::parse;
use super::*;

fn parse_answer(source: &str) -> Vec<Block> {
    parse(source, Theme::new(Color32::BLUE, false, false).into())
}

fn text(block: &Block) -> &LayoutJob {
    let Body::Text { job, .. } = &block.body else {
        panic!("expected a text block")
    };
    job
}

#[test]
fn headings_body_and_inline_code_share_typography_and_surface_roles() {
    let theme = Theme::new(Color32::BLUE, true, false);
    let blocks = parse(
        "# Title\n\n## Section\n\n### Topic\n\nRead `input`.",
        theme.into(),
    );
    for (block, (font, height)) in blocks.iter().zip([
        (ty::emphasized(ty::headline_medium()), 36.),
        (ty::emphasized(ty::headline_small()), 32.),
        (ty::emphasized(ty::title_large()), 28.),
        (ty::body_large(), 24.),
    ]) {
        let format = &text(block).sections[0].format;
        assert_eq!(format.font_id, font);
        assert_eq!(format.line_height, Some(height));
    }
    let code = &text(&blocks[3]).sections[1].format;
    assert_eq!(code.font_id, FontId::monospace(15.));
    assert_eq!(code.background, theme.raised);
    assert_eq!(code.color, theme.text);
}

#[test]
fn inline_preserves_incomplete_stream_tokens_and_unicode() {
    let blocks = parse_answer("**Hello** `💡.rs` · 3*4\n\nUnclosed `one\n\n`**literal**`");
    assert_eq!(text(&blocks[0]).text, "Hello 💡.rs · 3*4");
    assert_eq!(text(&blocks[1]).text, "Unclosed `one");
    assert_eq!(text(&blocks[2]).text, "**literal**");
}

#[test]
fn fenced_code_preserves_source_even_during_streaming() {
    for suffix in ["", "\n", "\n~~~~\nAfter"] {
        let payload = "fn main() {\n    // **not bold**\n}\n```";
        let blocks = parse_answer(&format!("~~~~rust extra\n{payload}{suffix}"));
        let Body::Code { language, source } = &blocks[0].body else {
            panic!("missing code")
        };
        assert_eq!(language, "rust");
        let ending = if suffix.is_empty() { "" } else { "\n" };
        assert_eq!(source, &format!("{payload}{ending}"));
        if suffix.contains("After") {
            assert_eq!(text(&blocks[1]).text, "After");
        }
    }
}

#[test]
fn nested_lists_and_quotes_keep_markers_and_formatting() {
    let blocks = parse_answer(
        "# Title\n\n> 7. *one*\n>    - [x] **done**\n>    - [ ] ~~todo~~\n> 8. next\n\n---\n\nend",
    );
    assert!(matches!(blocks[0].body, Body::Text { heading: true, .. }));
    assert_eq!(text(&blocks[1]).text, "7. one");
    assert!(text(&blocks[1]).sections.iter().any(|s| s.format.italics));
    assert_eq!(text(&blocks[2]).text, "[x] done");
    assert_eq!(blocks[2].quotes, 1);
    assert_eq!(blocks[2].depth, 1);
    assert_eq!(text(&blocks[3]).text, "[ ] todo");
    assert!(text(&blocks[3])
        .sections
        .iter()
        .any(|s| s.format.strikethrough.width > 0.));
    assert_eq!(text(&blocks[4]).text, "8. next");
    assert!(matches!(blocks[5].body, Body::Rule));
    assert_eq!(blocks[6].quotes, 0);
}

#[test]
fn table_keeps_alignment_inline_styles_and_escaped_pipes() {
    let blocks = parse_answer(
        "| File | State | Size |\n| :-- | :-: | --: |\n| `a\\|b` | **ok** | 3 |\n\nnext",
    );
    let Body::Table(table) = &blocks[0].body else {
        panic!("missing table")
    };
    assert_eq!(
        table.columns,
        [Alignment::Left, Alignment::Center, Alignment::Right]
    );
    assert_eq!(table.rows[0][0].text, "File");
    assert_eq!(table.rows[1][0].text, "a|b");
    assert_eq!(table.rows[1][1].text, "ok");
    let strong = &table.rows[1][1].sections[0].format;
    assert_eq!(strong.font_id, crate::design::bold(14.));
    assert_eq!(strong.line_height, Some(20.));
    assert_eq!(
        table.rows[0][0].sections[0].format.font_id,
        ty::title_small()
    );
    assert_eq!(text(&blocks[1]).text, "next");
}

#[test]
fn links_images_and_html_are_plain_selectable_text() {
    let blocks = parse_answer("[docs](https://example.test/) ![alt](file:///missing) <b>literal</b> <https://example.test/>");
    assert_eq!(
        text(&blocks[0]).text,
        "docs (https://example.test/) alt (file:///missing) <b>literal</b> https://example.test/"
    );
}

#[test]
fn frame_cache_tracks_stream_and_palette_and_expires_unused_content() {
    let first = Palette::from(Theme::new(Color32::BLUE, false, false));
    let dark = Palette::from(Theme::new(Color32::BLUE, true, false));
    let mut cache = FrameCache::<Arc<Vec<Block>>, Markdown>::default();
    let a = cache.get(("**a", first));
    assert_eq!(text(&a[0]).text, "**a");
    assert!(Arc::ptr_eq(&a, &cache.get(("**a", first))));
    assert_eq!(text(&cache.get(("**a**", first))[0]).text, "a");
    assert_eq!(
        text(&cache.get(("**a", dark))[0]).sections[0].format.color,
        dark.text
    );
    cache.evict_cache();
    cache.evict_cache();
    assert!(!Arc::ptr_eq(&a, &cache.get(("**a", first))));
}

fn click_markdown(markdown: &str, pos: egui::Pos2) -> Vec<egui::OutputCommand> {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    let mut commands = Vec::new();
    for pressed in [None, Some(true), Some(false)] {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(320., 360.),
            )),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                answer(ui, theme, markdown);
            });
        });
        commands.extend(output.platform_output.commands);
    }
    commands
}

#[test]
fn copy_preserves_long_lines_and_clicking_link_has_no_side_effects() {
    let source = format!("    {}\n  tail  \n", "long".repeat(90));
    let copied = click_markdown(&format!("~~~text\n{source}~~~"), egui::pos2(248., 36.));
    assert!(matches!(copied.as_slice(), [egui::OutputCommand::CopyText(text)] if *text==source));
    let clicked = click_markdown("[example](https://example.test/)", egui::pos2(24., 20.));
    assert!(clicked.is_empty());
}

#[test]
fn wide_table_scrolls_locally_without_hover_reflow() {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    let render = |x: f32, wheel: bool| {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(320., 360.),
            )),
            ..Default::default()
        };
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(x, 26.)));
        if wheel {
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(-20., 0.),
                modifiers: Default::default(),
            });
        }
        let output=ctx.run(input,|ctx|{
            egui::CentralPanel::default().show(ctx,|ui|{
                answer(ui,theme,"| first | second | third | fourth |\n| --- | --- | --- | --- |\n| a | b | c | d |\n\nbelow");
            });
        });
        let at = |name: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == name => Some(t.pos),
                    _ => None,
                })
                .unwrap()
        };
        (at("first"), at("second"), at("below"))
    };
    let initial = render(20., false);
    assert!(initial.1.x - initial.0.x > 100.);
    assert_eq!(initial, render(210., false));
    render(210., true);
    let scrolled = render(210., false);
    assert!(scrolled.0.x < initial.0.x);
    assert_eq!(scrolled.2, initial.2);
}
