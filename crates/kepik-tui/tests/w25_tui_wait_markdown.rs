//! Public-surface regressions for narrow transcript content and daemon wait outcomes.

use kepik_tui::capability::GlyphTier;
use kepik_tui::state::{EntryKind, LedgerEntry};
use kepik_tui::{
    parse_markdown, render_markdown_block, MarkdownBlock, ProjectionReducer, RenderLine, Theme,
    ThemeMode, ViewState,
};
use kepik_types::WireEvent;
use serde_json::json;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn theme() -> Theme {
    Theme::select_mode(ThemeMode::Dark).expect("dark theme")
}

fn texts(lines: &[RenderLine]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
        .collect()
}

/// The painter gives a standalone zero-width grapheme a replacement cell, so
/// the layout must reserve that cell too.
fn assert_bounded(rows: &[String], width: usize) {
    for row in rows {
        assert!(!row.chars().any(char::is_control), "{row:?}");
        let cells: usize = row.graphemes(true).map(|g| g.width().max(1)).sum();
        assert!(cells <= width, "{cells} cells in {width} columns: {row:?}");
    }
}

fn diff_entry(diff: String) -> LedgerEntry {
    LedgerEntry {
        id: "activity:edit".into(),
        raw_text: String::new(),
        label: Some("edit".into()),
        kind: EntryKind::Activity { marker: '+' },
        status: Some("succeeded".into()),
        receipt_id: None,
        diff: Some(diff),
        diff_additions: None,
        diff_deletions: None,
        output_omitted_chars: None,
    }
}

#[test]
fn nested_lists_and_quotes_keep_their_content_at_very_narrow_widths() {
    let theme = theme();
    let source = format!("- parent\n{}17. nested界👩🏽‍💻\n> quoted界👩🏽‍💻", " ".repeat(80));
    let blocks = parse_markdown(&source);
    assert!(matches!(
        blocks[1],
        MarkdownBlock::NestedListItem { depth: 40, .. }
    ));
    // A standalone indented marker is still indented code, not a list.
    assert!(matches!(
        parse_markdown("    - literal")[0],
        MarkdownBlock::CodeBlock(..)
    ));
    for width in 1..=40 {
        for (block, word) in [(&blocks[1], "nested"), (&blocks[2], "quoted")] {
            let mut lines = Vec::new();
            render_markdown_block(block, width, &theme, false, &mut lines);
            let rows = texts(&lines);
            assert_bounded(&rows, width);
            let payload: String = rows
                .iter()
                .flat_map(|row| row.chars())
                .filter(char::is_ascii_alphabetic)
                .collect();
            assert_eq!(payload, word, "width {width}: {rows:?}");
        }
    }
}

#[test]
fn open_fence_survives_streaming_and_lays_out_lossy_text_without_controls() {
    let theme = theme();
    let mut bytes = "before\r\n````rust\r\n界👩🏽‍💻\u{200b}\t\x1b[31m"
        .as_bytes()
        .to_vec();
    bytes.extend_from_slice(&[0xff, b'\r', b'\n', b'`', b'`', b'`']);
    let source = String::from_utf8_lossy(&bytes);
    let stream = kepik_tui::markdown::parse_markdown_stream(&source, false);
    assert!(matches!(
        &stream.committed[..],
        [MarkdownBlock::Paragraph(_)]
    ));
    assert!(stream.open_source.starts_with("````rust\n"));
    assert!(stream.open_source.contains("\u{fffd}[31m\u{fffd}"));
    let finalised = kepik_tui::markdown::parse_markdown_stream(&stream.open_source, true);
    let [block @ MarkdownBlock::CodeBlock(Some(lang), code)] = &finalised.committed[..] else {
        panic!("expected one code block: {finalised:?}");
    };
    assert_eq!(lang, "rust");
    assert!(code.ends_with("\n```"));
    for width in 1..=40 {
        let render = || {
            let mut lines = Vec::new();
            render_markdown_block(block, width, &theme, false, &mut lines);
            texts(&lines)
        };
        let rows = render();
        assert_bounded(&rows, width);
        assert_eq!(rows, render());
        if width >= 5 {
            assert!(
                rows.iter().any(|row| row.contains('界')),
                "{width}: {rows:?}"
            );
            assert!(
                rows.iter().any(|row| row.contains("👩🏽‍💻")),
                "{width}: {rows:?}"
            );
        }
    }
}

#[test]
fn extreme_diff_headers_never_panic_or_lose_signed_rows() {
    let theme = theme();
    let max = usize::MAX;
    // The first hunk declares more lines than the payload holds, so it is
    // incomplete. The next header must still open its own numbered hunk.
    let entry = diff_entry(format!(
        "--- a/x\n+++ b/x\n@@ -{max},3 +{max},3 @@\n-界👩🏽‍💻\r\x1b[31m\n+new\n@@ -5 +5 @@\n-old\n+visible\n"
    ));
    for glyph in [GlyphTier::Ascii, GlyphTier::UnicodeSafe] {
        for width in 1..=40 {
            let rows = texts(&ViewState::render_tool_card_lines(
                &entry, width, glyph, true, &theme,
            ));
            assert_bounded(&rows, width);
            let signed = |sign| {
                rows[2..]
                    .iter()
                    .any(|row| row.trim_start().starts_with(sign))
            };
            assert!(signed('-') && signed('+'), "{width}: {rows:?}");
            if width == 40 {
                assert!(
                    rows.iter()
                        .any(|row| row.trim_start().starts_with("5 +visible")),
                    "{rows:?}"
                );
                assert!(
                    rows.iter().any(|row| row.contains("preview incomplete")),
                    "{rows:?}"
                );
            }
        }
    }
}

#[test]
fn capped_diff_keeps_header_like_content_in_its_file_totals() {
    let theme = theme();
    // The `---`/`+++` lines sit inside a counted hunk, so they are removed
    // and added CONTENT, not a second file header.
    let entry = diff_entry(format!(
        "--- a/x\n+++ b/x\n@@ -1,3998 +1,3999 @@\n{}--- removed content\n+++ added content\n+another line\n@@ -4001 +4002 @@\n-removed from same file\n+added to same file\n--- a/y\n+++ b/y\n@@ -0,0 +1 @@\n+other file\n",
        " shared\n".repeat(3997)
    ));
    let rows = texts(&ViewState::render_tool_card_lines(
        &entry,
        80,
        GlyphTier::Ascii,
        true,
        &theme,
    ));
    assert_bounded(&rows, 80);
    assert!(
        rows.iter().any(|row| row.starts_with("x  +3 -2")),
        "unexpected header: {:?}",
        rows.get(1)
    );
    assert!(rows
        .iter()
        .any(|row| row.contains("4000 of 4010 diff lines")));
    assert!(!rows.iter().any(|row| row.contains("other file")));
}

#[test]
fn daemon_timeout_clears_the_pending_approval_and_keeps_a_visible_outcome() {
    let theme = theme();
    let mut view = ViewState::new(40, 20);
    view.set_glyph_tier(GlyphTier::Ascii, &theme);
    let mut reducer = ProjectionReducer::default();
    let event = |n, kind, payload| WireEvent::live("s", n, kind, payload);
    reducer.reduce(
        &event(
            1,
            "approve_request",
            json!({"gate_id":"a", "description":"Write note"}),
        ),
        &mut view,
        &theme,
    );
    assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "a");
    reducer.reduce(
        &event(
            2,
            "approve_response",
            json!({"gate_id":"a", "decision":"timeout", "reason":"denied by timeout", "approval_timeout_s":5}),
        ),
        &mut view,
        &theme,
    );
    assert!(reducer.pending_gate.is_none());
    let entry = view
        .entries
        .iter()
        .find(|e| e.id == "gate:approval:a")
        .unwrap();
    assert_eq!(entry.status.as_deref(), Some("timeout"));
    let text = texts(&view.wrapped_lines).join("\n").to_ascii_lowercase();
    assert!(
        text.contains("timeout") || text.contains("timed out"),
        "{text}"
    );
    assert!(!text.contains("approved"), "{text}");
}
