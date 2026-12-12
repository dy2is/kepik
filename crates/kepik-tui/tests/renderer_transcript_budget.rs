//! Offline renderer-only evidence. Fixture construction/reflow, the daemon,
//! terminal transport, and emulator presentation are deliberately not timed.
use std::time::Instant;

use kepik_tui::{
    capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier},
    render::Frame,
    ComposerDraft, RenderLine, StyledSpan, TerminalRenderer, Theme, ViewState,
};

#[test]
fn huge_transcript_frames_visit_the_selected_window_and_remain_byte_bounded() {
    const LINES: usize = 100_000;
    let theme = Theme::load();
    let capability = CapabilityProfile {
        color: ColorTier::TrueColor,
        glyph: GlyphTier::UnicodeSafe,
        layout: LayoutTier::Regular,
        alternate_screen: false,
    };
    let draft = ComposerDraft::new();
    for cols in [40, 80, 200] {
        let mut view = ViewState::new(cols, 24);
        // Deliberately populate already-wrapped rows, the renderer's input.
        // This is not a claim about reducer or transcript reflow performance.
        view.wrapped_lines = (0..LINES)
            .map(|index| RenderLine {
                spans: vec![StyledSpan {
                    text: format!("row-{index:06} 界e\u{301}👩\u{200d}💻"),
                    fg: theme.on_surface,
                    bg: None,
                    bold: (LINES / 3..2 * LINES / 3).contains(&index),
                    italic: index >= 2 * LINES / 3,
                    underline: false,
                    strike: false,
                }],
                is_user: false,
                bg: None,
            })
            .collect();
        view.total_lines = LINES;
        view.max_scroll_offset = LINES - view.viewport_height;
        let mut renderer = TerminalRenderer::new(cols, 24);
        let mut samples = Vec::new();
        let mut max_bytes = 0;
        for iteration in 0..32 {
            let offset = match iteration % 3 {
                0 => 0,
                1 => LINES / 2,
                _ => view.max_scroll_offset,
            };
            view.scroll_offset = offset;
            let mut bytes = Vec::new();
            let frame = || Frame {
                view_state: &view,
                theme: &theme,
                capability: &capability,
                input_buffer: &draft,
                connection_label: "connected",
                notice: None,
                cols,
                rows: 24,
                cursor_visible: true,
            };
            let start = Instant::now();
            renderer.render_to_writer(&mut bytes, frame()).unwrap();
            samples.push(start.elapsed());
            assert_eq!(renderer.last_frame_bytes(), bytes.len() as u64);
            max_bytes = max_bytes.max(bytes.len());
            // Conservative per-screen ceiling, independent of history length.
            assert!(bytes.len() < usize::from(cols) * 24 * 32 + 1024);
            // Each sampled window has a different rendition, forcing the
            // complete row label into this changed-frame diff. Without that,
            // a correct diff can emit only the digits that changed.
            let output = visible_rows(&bytes);
            assert!(
                output.contains(&format!("row-{offset:06}")),
                "missing selected row; bytes={} visible={:?}",
                bytes.len(),
                output.chars().take(400).collect::<String>()
            );
            assert!(output.contains(&format!("row-{:06}", offset + view.viewport_height - 1)));
            assert!(!output.contains(&format!("row-{:06}", offset + view.viewport_height)));
            let mut quiet = Vec::new();
            renderer.render_to_writer(&mut quiet, frame()).unwrap();
            assert!(quiet.is_empty());
            assert_eq!(renderer.last_frame_bytes(), 0);
        }
        samples.sort_unstable();
        eprintln!(
            "renderer-only debug evidence: {LINES} wrapped rows, {cols}x24, 32 changed frames; p95={:?}, max={:?}, max_bytes={max_bytes}; no wall-clock gate",
            samples[30], samples[31]
        );
    }
}

/// Reconstruct visible text across cursor-addressed runs. A row may be emitted
/// in several pieces, so searching the raw byte stream can miss an intact row.
fn visible_rows(bytes: &[u8]) -> String {
    let mut rows = vec![String::new()];
    let mut row = 0usize;
    let mut column = 0usize;
    let text = std::str::from_utf8(bytes).unwrap();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\u{1b}' && chars.next() == Some('[') {
            let mut parameters = String::new();
            let final_byte = chars
                .by_ref()
                .find(|candidate| {
                    let command = ('@'..='~').contains(candidate);
                    if !command {
                        parameters.push(*candidate);
                    }
                    command
                })
                .unwrap();
            if final_byte == 'H' {
                let mut values = parameters.split(';');
                row = values
                    .next()
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(1)
                    .saturating_sub(1);
                column = values
                    .next()
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(1)
                    .saturating_sub(1);
                while rows.len() <= row {
                    rows.push(String::new());
                }
            }
            continue;
        }
        while rows[row].chars().count() < column {
            rows[row].push(' ');
        }
        rows[row].push(character);
        column += 1;
    }
    rows.join("\n")
}
