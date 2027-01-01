use super::parse::{is_safe_http_url, parse};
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

fn links(block: &Block) -> &[LinkSpan] {
    let Body::Text { links, .. } = &block.body else {
        panic!("expected a text block")
    };
    links
}

#[test]
fn hard_breaks_share_style_without_losing_link_or_inline_boundaries() {
    let answer = parse_answer("A  \nV  \nété  \n🦔");
    let job = text(&answer[0]);
    assert_eq!(job.text, "A\nV\nété\n🦔");
    assert_eq!(job.sections.len(), 1);
    assert_eq!(job.sections[0].byte_range, 0..job.text.len());

    let answer = parse_answer("**Bold**  \n[one  \ntwo](https://example.org)  \nend");
    let job = text(&answer[0]);
    assert_eq!(job.text, "Bold\none\ntwo\nend");
    assert_eq!(links(&answer[0])[0].chars, 5..12);
    assert!(job.sections.iter().any(|s| s.byte_range == (5..12)));
    assert_ne!(job.sections[0].format, job.sections[1].format);
}

#[test]
fn streamed_emoji_rows_keep_the_same_selection_and_visible_mesh() {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let source = "café and e\u{301}  🦔 👩🏿‍💻\nA short row\n".repeat(42);
    let render = |streaming| {
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(238.);
                let mut job = LayoutJob::default();
                job.append(&source, 0., TextFormat::default());
                if streaming {
                    crate::emoji::label_with(ui, job, live_layout);
                } else {
                    label(ui, job);
                }
            });
        });
        let (galley, _) = output
            .shapes
            .iter()
            .find_map(|s| find_text_shape(&s.shape))
            .unwrap();
        assert_eq!(galley.text(), source);
        let meshes = ctx
            .tessellate(output.shapes, output.pixels_per_point)
            .into_iter()
            .filter_map(|s| match s.primitive {
                egui::epaint::Primitive::Mesh(m) => Some((s.clip_rect, m)),
                _ => None,
            })
            .collect::<Vec<_>>();
        (galley, meshes)
    };
    let _ = render(false);
    let (a, meshes) = render(false);
    let (b, grouped) = render(true);
    assert_eq!(a.rows, b.rows);
    assert!(!meshes.is_empty() && meshes == grouped);
}

#[test]
fn headings_body_and_inline_code_share_typography_and_surface_roles() {
    let theme = Theme::new(Color32::BLUE, true, false);
    let blocks = parse(
        "# Title\n\n## Section\n\n### Topic\n\nRead `input`.",
        theme.into(),
    );
    for (block, (font, height)) in blocks.iter().zip([
        (ty::emphasized(ty::headline_small()), 32.),
        (ty::emphasized(ty::title_large()), 28.),
        (crate::design::bold(18.), LINE),
        (ty::body_large(), LINE),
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
    let item = |block: &Block| {
        let marker = block.marker.as_ref().map_or("", |m| &m.text);
        format!("{marker} {}", text(block).text)
    };
    assert!(blocks[0].is_heading());
    assert_eq!(item(&blocks[1]), "7. one");
    assert!(text(&blocks[1]).sections.iter().any(|s| s.format.italics));
    assert_eq!(item(&blocks[2]), "\u{2611} done");
    assert_eq!(blocks[2].quotes, 1);
    assert_eq!((blocks[1].depth, blocks[2].depth), (1, 2));
    assert_eq!(blocks[2].rail, 0, "the rail stays left of the list");
    assert_eq!(item(&blocks[3]), "\u{2610} todo");
    assert!(text(&blocks[3])
        .sections
        .iter()
        .any(|s| s.format.strikethrough.width > 0.));
    assert_eq!(item(&blocks[4]), "8. next");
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
    assert_eq!(table.rows[0][0].job.text, "File");
    assert_eq!(table.rows[1][0].job.text, "a|b");
    assert_eq!(table.rows[1][1].job.text, "ok");
    let strong = &table.rows[1][1].job.sections[0].format;
    assert_eq!(strong.font_id, crate::design::bold(14.));
    assert_eq!(strong.line_height, Some(21.));
    assert_eq!(
        table.rows[0][0].job.sections[0].format.font_id,
        ty::title_small()
    );
    assert_eq!(text(&blocks[1]).text, "next");
}

#[test]
fn safe_http_links_omit_raw_url_suffix_and_non_http_schemes_stay_inert() {
    assert!(is_safe_http_url("https://example.test/path?q=1"));
    assert!(is_safe_http_url("http://localhost:8080"));
    assert!(!is_safe_http_url("file:///missing"));
    assert!(!is_safe_http_url("javascript:alert(1)"));
    assert!(!is_safe_http_url("data:text/html,hi"));
    assert!(!is_safe_http_url("https://"));

    let blocks = parse_answer(
        "[docs](https://example.test/) ![alt](file:///missing) [bad](javascript:alert(1)) <b>literal</b> <https://example.test/>",
    );
    assert_eq!(
        text(&blocks[0]).text,
        "docs alt (file:///missing) bad (javascript:alert(1)) <b>literal</b> https://example.test/"
    );
    let link_spans = links(&blocks[0]);
    assert_eq!(link_spans.len(), 2);
    assert_eq!(link_spans[0].url, "https://example.test/");
    assert_eq!(link_spans[1].url, "https://example.test/");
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

fn interact_markdown(markdown: &str, pos: egui::Pos2) -> (Vec<egui::OutputCommand>, CursorIcon) {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    let mut commands = Vec::new();
    let mut hover_cursor = CursorIcon::Default;
    // Frame 0 establishes widget rects; subsequent frames observe hover and click.
    for (step, pressed) in [None, None, Some(true), Some(false)]
        .into_iter()
        .enumerate()
    {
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
        if step == 1 {
            hover_cursor = output.platform_output.cursor_icon;
        }
        commands.extend(output.platform_output.commands);
    }
    (commands, hover_cursor)
}

#[test]
fn copy_preserves_long_lines_and_http_links_open_on_click() {
    let source = format!("    {}\n  tail  \n", "long".repeat(90));
    let (copied, _) = interact_markdown(&format!("~~~text\n{source}~~~"), egui::pos2(248., 36.));
    assert!(matches!(copied.as_slice(), [egui::OutputCommand::CopyText(text)] if *text == source));

    let (clicked, cursor) =
        interact_markdown("[example](https://example.test/)", egui::pos2(24., 20.));
    assert_eq!(cursor, CursorIcon::PointingHand);
    assert!(matches!(
        clicked.as_slice(),
        [egui::OutputCommand::OpenUrl(open)] if open.url == "https://example.test/" && open.new_tab
    ));

    let (outside, outside_cursor) = interact_markdown(
        "prefix text here [example](https://example.test/)",
        egui::pos2(20., 20.),
    );
    assert_eq!(outside_cursor, CursorIcon::Text);
    assert!(outside.is_empty());

    let (unsafe_js, js_cursor) =
        interact_markdown("[bad](javascript:alert(1))", egui::pos2(20., 20.));
    assert_eq!(js_cursor, CursorIcon::Text);
    assert!(unsafe_js.is_empty());

    let (unsafe_file, file_cursor) =
        interact_markdown("[local](file:///etc/passwd)", egui::pos2(20., 20.));
    assert_eq!(file_cursor, CursorIcon::Text);
    assert!(unsafe_file.is_empty());
}

#[test]
fn nested_quote_insets_follow_the_available_width_and_end_with_the_quote() {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    for (width, inset) in [(320., 32.), (180., 12.), (160., 0.), (320., 32.)] {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 260.))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(Frame::NONE)
                .show(ctx, |ui| {
                    assert_eq!(ui.available_width(), width);
                    markdown(ui, theme, "Before\n\n> > Inside\n\nAfter");
                });
        });
        let position = |text: &str| {
            out.shapes
                .iter()
                .filter_map(|s| find_text_shape(&s.shape))
                .find(|(galley, _)| galley.text() == text)
                .unwrap()
                .1
        };
        let (before, inside, after) = (position("Before"), position("Inside"), position("After"));
        assert_eq!(inside.x - before.x, inset);
        assert_eq!(after.x, before.x);
        assert!(before.y < inside.y && inside.y < after.y);
    }
}

#[test]
fn long_code_shows_its_scrollbar_before_hover() {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    theme.apply(&ctx);
    let markdown = format!("~~~rust\n{}\n~~~", "abc".repeat(50));
    let mut visible = false;
    for frame in 0..30 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 300.))),
            time: Some(f64::from(frame) / 30.),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                answer(ui, theme, &markdown);
            });
        });
        visible = output.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Rect(r) if r.rect.width() > 10. && r.rect.height() <= 6. && r.fill.a() > 0)
        });
    }
    assert!(visible);
}

#[test]
fn long_code_block_scrolls_horizontally_without_wrapping() {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    let long_line = format!("let value = \"{}\";", "abcdefghij".repeat(25));
    let markdown = format!("~~~rust\n{long_line}\n~~~");
    let render = |wheel: bool| {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(320., 360.),
            )),
            ..Default::default()
        };
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(100., 80.)));
        if wheel {
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(-40., 0.),
                modifiers: Default::default(),
            });
        }
        let mut bounds = Rect::NOTHING;
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                answer(ui, theme, &markdown);
                bounds = ui.min_rect();
            });
        });
        assert!(bounds.right() <= 320.);
        let header = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "rust" => Some(t.pos),
                _ => None,
            })
            .unwrap();
        let body = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == long_line => {
                    assert_eq!(t.galley.rows.len(), 1);
                    assert!(t.galley.size().x > 320.);
                    Some(t.pos)
                }
                _ => None,
            })
            .unwrap();
        (header, body)
    };
    let initial = render(false);
    render(true);
    let scrolled = render(false);
    assert_eq!(scrolled.0, initial.0);
    assert!(scrolled.1.x < initial.1.x);
}

#[test]
fn highlight_code_tints_tokens_across_languages_and_unicode() {
    let theme = Theme::new(Color32::BLUE, false, false);

    let rust =
        "fn main<'a>(x: &'a str) { // 💡\n    let n = 42;\n    let ok = true;\n    \"hi\";\n}";
    let rust_job = highlight_code(rust, "rust", theme);
    assert_eq!(rust_job.text, rust);
    assert_eq!(rust_job.wrap.max_width, f32::INFINITY);
    let color_of = |job: &LayoutJob, needle: &str| {
        let start = job.text.find(needle).unwrap();
        job.sections
            .iter()
            .find(|s| s.byte_range.contains(&start))
            .unwrap()
            .format
            .color
    };
    assert_eq!(color_of(&rust_job, "fn"), theme.primary);
    assert_eq!(color_of(&rust_job, "let"), theme.primary);
    assert_eq!(color_of(&rust_job, "// 💡"), theme.muted);
    assert_eq!(color_of(&rust_job, "42"), theme.secondary);
    assert_eq!(color_of(&rust_job, "true"), theme.secondary);
    assert_eq!(color_of(&rust_job, "\"hi\""), theme.tertiary);
    assert_eq!(color_of(&rust_job, "str)"), theme.text);

    let json = "{\"name\": \"kepik\", \"count\": 3, \"active\": false}";
    let json_job = highlight_code(json, "json", theme);
    assert_eq!(color_of(&json_job, "\"name\""), theme.secondary);
    assert_eq!(color_of(&json_job, "\"kepik\""), theme.tertiary);
    assert_eq!(color_of(&json_job, "3"), theme.secondary);
    assert_eq!(color_of(&json_job, "false"), theme.secondary);

    let sql = "-- query\nSELECT id FROM items WHERE active = 1;";
    let sql_job = highlight_code(sql, "sql", theme);
    assert_eq!(color_of(&sql_job, "-- query"), theme.muted);
    assert_eq!(color_of(&sql_job, "SELECT"), theme.primary);
    assert_eq!(color_of(&sql_job, "1"), theme.secondary);

    let py = "# note\ndef run():\n    return 'ok'";
    let py_job = highlight_code(py, "python", theme);
    assert_eq!(color_of(&py_job, "# note"), theme.muted);
    assert_eq!(color_of(&py_job, "def"), theme.primary);
    assert_eq!(color_of(&py_job, "'ok'"), theme.tertiary);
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
                answer(ui,theme,"| first | second | third | fourth |\n| --- | --- | --- | --- |\n| uninterruptedly | uninterruptedly | uninterruptedly | uninterruptedly |\n\nbelow");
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

/// Draw one answer and return the place of each text, in reading order.
fn places(width: f32, markdown: &str) -> Vec<(Arc<Galley>, Pos2)> {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 2000.))),
        ..Default::default()
    };
    let out = ctx.run(input, |ctx| {
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = shape::GAP;
                answer(ui, theme, markdown);
            });
    });
    let mut found = Vec::new();
    fn visit(shape: &Shape, found: &mut Vec<(Arc<Galley>, Pos2)>) {
        match shape {
            Shape::Text(t) => found.push((t.galley.clone(), t.pos)),
            Shape::Vec(all) => all.iter().for_each(|s| visit(s, found)),
            _ => {}
        }
    }
    out.shapes.iter().for_each(|s| visit(&s.shape, &mut found));
    found
}

fn find(all: &[(Arc<Galley>, Pos2)], start: &str) -> (Arc<Galley>, Pos2) {
    all.iter()
        .find(|(g, _)| g.text().starts_with(start))
        .unwrap_or_else(|| panic!("no text {start:?}"))
        .clone()
}

const LONG: &str =
    "A sentence that is long enough to wrap onto a second and a third line in this column, \
    because a real answer is rarely as short as the ones in a test, and it goes on.";

#[test]
fn wrapped_list_lines_stay_under_their_text_and_not_under_the_marker() {
    for width in [760., 420., 300.] {
        let all = places(width, &format!("- {LONG}\n- short\n  1. {LONG}\n\nafter"));
        let (bullet, dot) = find(&all, "\u{2022}");
        let (outer, first) = find(&all, "A sentence");
        assert!(outer.rows.len() > 1, "{width}");
        assert!(dot.x + bullet.size().x <= first.x - 6., "{width}");
        assert_eq!(first.x, GUTTER, "{width}");
        assert_eq!(find(&all, "short").1.x, first.x);
        let (number, one) = find(&all, "1.");
        let inner = all
            .iter()
            .rfind(|(g, _)| g.text().starts_with("A sentence"));
        let inner = inner.unwrap().1;
        assert!(inner.x > first.x && one.x + number.size().x <= inner.x - 6.);
        assert_eq!(one.y, inner.y, "a marker shares the line of its text");
        assert_eq!(find(&all, "after").1.x, 0.);
    }
}

#[test]
fn ideas_are_further_apart_than_lines_and_a_heading_belongs_to_what_follows() {
    let all = places(
        760.,
        "one\n\ntwo\n\n## Title\n\nthree\n\n- four\n- five\n\nsix",
    );
    let space = |a: &str, b: &str| {
        let (above, at) = find(&all, a);
        find(&all, b).1.y - at.y - above.size().y
    };
    assert_eq!(space("one", "two"), 14. + shape::GAP);
    assert!(space("two", "Title") > space("one", "two"));
    assert!(space("Title", "three") < space("one", "two") / 1.5);
    assert!(space("four", "five") < space("three", "four"));
    assert_eq!(space("five", "six"), space("one", "two"));
}

#[test]
fn a_short_bold_line_is_spaced_like_a_title_once_text_follows() {
    let space = |markdown: &str, a: &str, b: &str| {
        let all = places(760., markdown);
        let (above, at) = find(&all, a);
        find(&all, b).1.y - at.y - above.size().y
    };
    let markdown = "one\n\n**Title**\n\ntwo\n\nthree";
    assert!(space(markdown, "one", "Title") > space(markdown, "two", "three"));
    assert!(space(markdown, "Title", "two") < space(markdown, "two", "three") / 1.5);
    // The end of a stream, a bold start, a bold sentence and a list item.
    let headings = |markdown: &str| {
        let blocks = parse_answer(markdown);
        blocks.iter().filter(|b| b.is_heading()).count()
    };
    assert_eq!(headings("one\n\n**Title**"), 0);
    assert_eq!(headings("**Title**: more\n\ntwo"), 0);
    assert_eq!(
        headings(&format!("**{}**\n\ntwo", "word ".repeat(20).trim())),
        0
    );
    assert_eq!(headings("- **Title**\n- two\n\nthree"), 0);
}

#[test]
fn prose_keeps_a_readable_line_length_while_code_uses_the_column() {
    let all = places(
        1200.,
        &format!("{LONG} {LONG}\n\n```text\n{}\n```", "x".repeat(120)),
    );
    let (prose, _) = find(&all, "A sentence");
    assert!(prose.size().x <= MEASURE && prose.size().x > MEASURE - 90.);
    let longest = prose.rows.iter().map(|r| r.char_count_excluding_newline());
    assert!((60..=100).contains(&longest.max().unwrap()));
    assert!(find(&all, "xxx").0.size().x > MEASURE);
}

#[test]
fn inline_code_stands_on_the_line_of_its_words_inside_its_pill() {
    let ctx = egui::Context::default();
    crate::design::fonts(&ctx);
    let theme = Theme::new(Color32::BLUE, false, false);
    let check = |markdown: &str, lines: usize| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300., 800.))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                answer(ui, theme, markdown);
            });
        });
        let mut shapes = out.shapes.iter().map(|s| &s.shape);
        let (galley, origin) = shapes.clone().find_map(find_text_shape).unwrap();
        let pills = shapes.find_map(|s| match s {
            Shape::Vec(all) if !all.is_empty() => Some(all),
            _ => None,
        });
        let pills: Vec<_> = pills
            .expect("a pill")
            .iter()
            .map(|s| s.visual_bounding_rect())
            .collect();
        assert_eq!(
            (galley.rows.len(), pills.len()),
            (lines, lines),
            "{markdown}"
        );
        for (row, pill) in galley.rows.iter().zip(&pills) {
            // One baseline for both fonts.
            let y = row.glyphs[0].pos.y;
            assert!(row.glyphs.iter().all(|g| (g.pos.y - y).abs() < 1.01));
            let top = origin.y + row.pos.y;
            // A line with nothing but code has no words to line up with.
            let above = if markdown.starts_with('`') { 3. } else { 1. };
            assert!(
                pill.top() >= top - above && pill.bottom() <= top + LINE + 1.,
                "{markdown}: line at {top}, {pill:?}"
            );
            let baseline = top + y;
            assert!(baseline - pill.top() > 11. && pill.bottom() - baseline > 3.5);
        }
        assert!(pills.windows(2).all(|p| p[0].bottom() < p[1].top()));
    };
    check("Open `main.rs`, then stop.", 1);
    check("`main.rs`", 1);
    check(
        "`a long command with many words that needs a second line`",
        2,
    );
}

#[test]
fn a_french_mark_never_starts_a_line() {
    use super::parse::keep_marks;
    assert_eq!(
        keep_marks("Gain : 80 % « oui » ! Vraiment ?"),
        "Gain\u{a0}: 80\u{a0}% «\u{a0}oui\u{a0}»\u{a0}! Vraiment\u{a0}?"
    );
    // The words before it may be bold, in their own piece of text.
    assert_eq!(keep_marks(" : les photos"), "\u{a0}: les photos");
    for same in ["Gain: 80%", "see :smile: here", "[ ! -f x ]", "a  b", ""] {
        assert_eq!(keep_marks(same), same);
    }
    // Every width puts the line break at another place.
    for width in 100..330 {
        let all = places(width as f32, "Un gain attendu : environ 80 % ici");
        let (galley, _) = find(&all, "Un gain");
        assert!(width > 200 || galley.rows.len() > 1);
        for row in &galley.rows {
            let first = row.glyphs.first().map(|g| g.chr);
            assert!(!matches!(first, Some(':' | '%')), "width {width}");
        }
    }
    // Code is copied as it was written.
    find(&places(760., "`a : b`"), "a : b");
}

#[test]
fn a_compact_table_keeps_short_durations_on_one_line() {
    let all = places(332., "| Correction | Durée | Gain mesuré ou attendu |\n| --- | --- | --- |\n| Images | 1 h | Environ 5 secondes sur mobile en réduisant le poids des fichiers |\n| Polices | 5 min | 0,3 s |\n| Index | 10 min | 0,2 s par page |");
    let (value, _) = find(&all, "10 min");
    assert_eq!(value.rows.len(), 1);
}

#[test]
fn a_column_of_sentences_gets_more_room_than_a_column_of_numbers() {
    let blocks = parse_answer(&format!("| N | Why |\n| --- | --- |\n| 1 | {LONG} |\n"));
    let Body::Table(table) = &blocks[0].body else {
        panic!("missing table")
    };
    for width in [720., 400.] {
        let widths = table.widths(width);
        assert!(
            (widths.iter().sum::<f32>() - width).abs() < 1.,
            "{widths:?}"
        );
        assert!(widths[1] > 3. * widths[0], "{widths:?}");
    }
}

#[test]
fn an_item_without_text_and_an_item_that_starts_with_code_keep_their_marker() {
    let blocks = parse_answer("1. a\n2.\n3. ~~~rust\n   let a = 1;\n   ~~~\n");
    let markers: Vec<_> = blocks
        .iter()
        .map(|b| b.marker.as_ref().map(|m| m.text.as_str()))
        .collect();
    assert_eq!(markers, [Some("1."), Some("2."), Some("3.")]);
    assert!(matches!(blocks[2].body, Body::Code { .. }));
}
