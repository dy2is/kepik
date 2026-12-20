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
    assert_eq!(table.rows[0][0].job.text, "File");
    assert_eq!(table.rows[1][0].job.text, "a|b");
    assert_eq!(table.rows[1][1].job.text, "ok");
    let strong = &table.rows[1][1].job.sections[0].format;
    assert_eq!(strong.font_id, crate::design::bold(14.));
    assert_eq!(strong.line_height, Some(20.));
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
