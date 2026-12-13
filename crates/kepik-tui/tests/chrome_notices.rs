//! Public-renderer regressions for chrome rows and the single notice slot.
//! Notice expiry needs the app-owned lifecycle; clearing here is explicit.

use kepik_tui::capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier};
use kepik_tui::render::Frame;
use kepik_tui::{ComposerDraft, GenerationState, TerminalRenderer, Theme, ThemeMode, ViewState};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

// The renderer emits cursor-positioned text and SGR. Keep a small screen for
// these fixtures so assertions observe the painted row, including erasures,
// rather than finding stale strings anywhere in the byte transcript.
struct Screen {
    cells: Vec<Vec<String>>,
    row: usize,
    col: usize,
}

impl Screen {
    fn new(cols: usize, rows: usize) -> Self {
        Self {
            cells: vec![vec![" ".into(); cols]; rows],
            row: 0,
            col: 0,
        }
    }

    fn apply(&mut self, bytes: &[u8]) {
        let text = std::str::from_utf8(bytes).unwrap();
        let mut rest = text;
        while !rest.is_empty() {
            if let Some(csi) = rest.strip_prefix("\x1b[") {
                let end = csi
                    .find(|character: char| ('\u{40}'..='\u{7e}').contains(&character))
                    .expect("complete CSI");
                let parameters = &csi[..end];
                match csi.as_bytes()[end] {
                    b'H' => {
                        let (row, col) = parameters.split_once(';').unwrap();
                        self.row = row.parse::<usize>().unwrap() - 1;
                        self.col = col.parse::<usize>().unwrap() - 1;
                    }
                    b'J' if parameters == "2" => {
                        for row in &mut self.cells {
                            row.fill(" ".into());
                        }
                    }
                    _ => {}
                }
                rest = &csi[end + 1..];
            } else {
                let end = rest.find('\x1b').unwrap_or(rest.len());
                for grapheme in rest[..end].graphemes(true) {
                    let width = grapheme.width();
                    assert!(width > 0, "unexpected unanchored combining mark");
                    assert!(self.row < self.cells.len());
                    assert!(self.col + width <= self.cells[self.row].len());
                    self.cells[self.row][self.col] = grapheme.into();
                    for offset in 1..width {
                        self.cells[self.row][self.col + offset].clear();
                    }
                    self.col += width;
                }
                assert!(end > 0, "unexpected non-CSI escape");
                rest = &rest[end..];
            }
        }
    }

    fn row(&self, index: usize) -> String {
        self.cells[index].concat()
    }
}

fn render(
    renderer: &mut TerminalRenderer,
    view: &ViewState,
    theme: &Theme,
    glyph: GlyphTier,
    notice: Option<&str>,
) -> Vec<u8> {
    let capability = CapabilityProfile {
        color: ColorTier::TrueColor,
        glyph,
        layout: LayoutTier::Regular,
        alternate_screen: true,
    };
    let draft = ComposerDraft::new();
    let mut bytes = Vec::new();
    renderer
        .render_to_writer(
            &mut bytes,
            Frame {
                view_state: view,
                theme,
                capability: &capability,
                input_buffer: &draft,
                connection_label: "connected",
                notice,
                cols: view.terminal_width,
                rows: view.terminal_height,
                cursor_visible: false,
            },
        )
        .unwrap();
    bytes
}

#[test]
fn duplicate_notice_is_diff_quiet_latest_notice_wins_and_clear_erases_the_row() {
    let theme = Theme::select_mode(ThemeMode::Dark).unwrap();
    for cols in [40, 80] {
        let view = ViewState::new(cols, 24);
        let notice_row = 17; // composer_rect.y (18) - 1 on 24-row terminal
        let mut renderer = TerminalRenderer::new(cols, 24);
        let mut screen = Screen::new(cols as usize, 24);
        let notice = Some("first request pending");
        screen.apply(&render(
            &mut renderer,
            &view,
            &theme,
            GlyphTier::UnicodeSafe,
            notice,
        ));
        assert!(
            screen.row(0).trim().is_empty(),
            "row 0 reclaimed for transcript"
        );
        assert!(screen.row(notice_row).contains("PENDING"));
        assert!(screen.row(notice_row).contains("first request pending"));
        assert!(render(&mut renderer, &view, &theme, GlyphTier::UnicodeSafe, notice).is_empty());

        screen.apply(&render(
            &mut renderer,
            &view,
            &theme,
            GlyphTier::UnicodeSafe,
            Some("theme reloaded"),
        ));
        let row = screen.row(notice_row);
        assert!(row.contains("OK"), "{row}");
        assert!(row.contains("theme reloaded"), "{row}");
        assert!(!row.contains("pending"), "stale notice: {row}");

        // Supplying None is the existing lifecycle API. This checks erasure,
        // not automatic expiry, which requires an app-owned timestamp.
        screen.apply(&render(
            &mut renderer,
            &view,
            &theme,
            GlyphTier::UnicodeSafe,
            None,
        ));
        assert!(
            screen.row(notice_row).trim().is_empty(),
            "{}",
            screen.row(notice_row)
        );
    }
}

#[test]
fn status_row_is_text_only_and_keeps_the_directory_tail_before_the_help_hint() {
    let theme = Theme::select_mode(ThemeMode::Dark).unwrap();
    for cols in [40, 80] {
        let mut view = ViewState::new(cols, 24);
        view.generation = GenerationState::Generating;
        view.pending_new_content = 123;
        view.cwd = Some(format!(
            "{}/界/cafe\u{301}-checkout",
            "ancestor/".repeat(20)
        ));
        let mut renderer = TerminalRenderer::new(cols, 24);
        let mut screen = Screen::new(cols as usize, 24);
        screen.apply(&render(
            &mut renderer,
            &view,
            &theme,
            GlyphTier::UnicodeSafe,
            None,
        ));
        let status = screen.row(23);
        // Chrome polish: the bar paints no well fill and no corner marks.
        assert!(!status.contains('└'), "corner glyph kept: {status}");
        assert!(!status.contains('┘'), "corner glyph kept: {status}");
        assert!(status.contains("generating"), "{status}");
        assert!(status.contains("ctx –"), "{status}");
        // The help hint owns the far right end of the row.
        let trimmed = status.trim_end();
        assert!(trimmed.ends_with("help"), "hint is not rightmost: {status}");
        if cols == 80 {
            assert!(status.contains("NEW 123 · Ctrl-End latest"), "{status}");
            assert!(
                status.contains("界/cafe\u{301}-checkout"),
                "directory tail lost: {status}"
            );
        } else {
            assert!(status.contains("…+2"), "{status}");
            assert!(!status.contains("checkout"), "{status}");
        }
    }
}

#[test]
fn ascii_chrome_uses_ascii_structure_but_preserves_notice_payload() {
    let theme = Theme::select_mode(ThemeMode::Dark).unwrap();
    for cols in [40, 80] {
        let mut view = ViewState::new(cols, 24);
        view.cwd = Some("workspace/project".into());
        let mut renderer = TerminalRenderer::new(cols, 24);
        let mut screen = Screen::new(cols as usize, 24);
        screen.apply(&render(
            &mut renderer,
            &view,
            &theme,
            GlyphTier::Ascii,
            Some("note:\n café 界"),
        ));
        let notice_row = 17; // composer_rect.y (18) - 1 on 24-row terminal
        let notice = screen.row(notice_row);
        assert!(notice.contains("i INFO"), "{notice}");
        assert!(notice.contains("note: / café 界"), "{notice}");
        assert!(!notice.contains(['·', '…']), "{notice}");
        assert!(screen.row(0).trim().is_empty());
        let status = screen.row(23);
        assert!(status.is_ascii(), "{status}");
        assert!(status.contains("idle | ctx -"), "{status}");
    }
}
