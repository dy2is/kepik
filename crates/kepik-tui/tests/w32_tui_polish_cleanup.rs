//! w32 TUI cleanup regressions: gate-exit scrollbar routing and vNext help text.

use kepik_tui::capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier};
use kepik_tui::render::Frame;
use kepik_tui::{ComposerDraft, TerminalRenderer, Theme, ViewState};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn render_help(cols: u16, glyph: GlyphTier, query: &str) -> Vec<u8> {
    let theme = Theme::load();
    let mut view = ViewState::new(cols, 60);
    view.open_help(query);
    let capability = CapabilityProfile {
        color: ColorTier::TrueColor,
        glyph,
        layout: if cols < 80 {
            LayoutTier::Compact
        } else {
            LayoutTier::Regular
        },
        alternate_screen: true,
    };
    let draft = ComposerDraft::new();
    let mut renderer = TerminalRenderer::new(cols, 60);
    let mut bytes = Vec::new();
    renderer
        .render_to_writer(
            &mut bytes,
            Frame {
                view_state: &view,
                theme: &theme,
                capability: &capability,
                input_buffer: &draft,
                connection_label: "connected",
                notice: None,
                cols,
                rows: 60,
                cursor_visible: false,
            },
        )
        .expect("help render succeeds");
    bytes
}

/// Check the cursor coordinates and every printable run emitted by the
/// renderer. This catches a real physical overflow rather than only checking
/// the source strings used by the help registry.
fn assert_ansi_fits(bytes: &[u8], cols: usize) {
    let text = std::str::from_utf8(bytes).expect("renderer emits UTF-8");
    let mut rest = text;
    let mut row = 0usize;
    let mut col = 0usize;
    while !rest.is_empty() {
        if let Some(csi) = rest.strip_prefix("\x1b[") {
            let end = csi
                .find(|ch: char| ('\u{40}'..='\u{7e}').contains(&ch))
                .expect("complete CSI sequence");
            let parameters = &csi[..end];
            match csi.as_bytes()[end] {
                b'H' | b'f' => {
                    let (r, c) = parameters
                        .split_once(';')
                        .expect("absolute cursor position");
                    row = r.parse::<usize>().expect("numeric cursor row") - 1;
                    col = c.parse::<usize>().expect("numeric cursor column") - 1;
                    assert!(col <= cols, "cursor starts beyond width at row {row}");
                }
                b'G' => {
                    col = parameters.parse::<usize>().expect("numeric cursor column") - 1;
                    assert!(col <= cols, "cursor starts beyond width at row {row}");
                }
                _ => {}
            }
            rest = &csi[end + 1..];
            continue;
        }
        let end = rest.find('\x1b').unwrap_or(rest.len());
        for grapheme in rest[..end].graphemes(true) {
            let width = grapheme.width();
            if width == 0 {
                continue;
            }
            assert!(
                col + width <= cols,
                "help output overflows {cols} columns at row {row}, col {col}: {grapheme:?}"
            );
            col += width;
        }
        rest = &rest[end..];
    }
}

#[test]
fn gate_exit_suppresses_the_scrollbar_pointer_target() {
    let mut view = ViewState::new(80, 24);
    view.total_lines = 200;
    view.viewport_height = 19;

    assert!(
        TerminalRenderer::scrollbar_painted(&view, 80, 24, false),
        "an overflowing transcript paints a scrollbar without an overlay"
    );
    assert!(
        !TerminalRenderer::scrollbar_painted(&view, 80, 24, true),
        "gate-exit ghost must make the hidden scrollbar non-clickable"
    );
}

#[test]
fn vnext_help_commands_are_visible_without_overflow_in_all_required_modes() {
    for cols in [40u16, 80, 120] {
        for glyph in [GlyphTier::Ascii, GlyphTier::UnicodeSafe] {
            for command in ["/swarm", "/reasoning", "/steer-agent", "/motion"] {
                let bytes = render_help(cols, glyph, command);
                let output = String::from_utf8_lossy(&bytes);
                assert!(
                    output.contains(command),
                    "{command} missing from {cols}-column {glyph:?} help output"
                );
                assert_ansi_fits(&bytes, usize::from(cols));
                if glyph == GlyphTier::Ascii {
                    assert!(
                        output.is_ascii(),
                        "ASCII help emitted non-ASCII bytes at {cols} columns"
                    );
                }
            }
        }
    }
}

#[test]
fn vnext_help_commands_have_plain_english_descriptions() {
    for command in ["/swarm", "/reasoning", "/steer-agent", "/motion"] {
        let bytes = render_help(120, GlyphTier::Ascii, command);
        let output = String::from_utf8_lossy(&bytes);
        assert!(
            !output.contains("unavail"),
            "{command} is marked unavailable"
        );
        assert!(
            output.contains("cockpit")
                || output.contains("DeepThink")
                || output.contains("steer")
                || output.contains("reduced motion"),
            "{command} has no readable description"
        );
    }
}
