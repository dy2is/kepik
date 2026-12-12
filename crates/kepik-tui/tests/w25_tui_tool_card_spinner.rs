//! Timed-card paint and projection contract. The live frame loop's cached
//! transcript integration is tracked separately in the lane handoff.

use kepik_tui::capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier};
use kepik_tui::reducer::ToolCardFrame;
use kepik_tui::render::Frame;
use kepik_tui::state::RenderLine;
use kepik_tui::{ComposerDraft, ProjectionReducer, TerminalRenderer, Theme, ViewState};
use kepik_types::WireEvent;
use serde_json::json;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

const ROWS: u16 = 24;
const CALL_ID: &str = "w25-call";
const INTENT: &str = "edit long-path/with-a-long-file-name.txt";

fn action(n: u64) -> WireEvent {
    WireEvent::live(
        "session",
        n,
        "action",
        json!({"call_id": CALL_ID, "tool": "edit", "arguments": {"path": "long-path/with-a-long-file-name.txt"}}),
    )
}

fn receipt(n: u64) -> WireEvent {
    WireEvent::live(
        "session",
        n,
        "tool_result",
        json!({"call_id": CALL_ID, "status": "succeeded", "text": "edited", "receipt_id": "r-w25"}),
    )
}

struct Cards {
    reducer: ProjectionReducer,
    view: ViewState,
    theme: Theme,
    cols: u16,
    glyph: GlyphTier,
    start: Instant,
}

impl Cards {
    fn new(cols: u16, glyph: GlyphTier) -> Self {
        let theme = Theme::load();
        let mut view = ViewState::new(cols, ROWS);
        view.set_glyph_tier(glyph, &theme);
        Self {
            reducer: ProjectionReducer::default(),
            view,
            theme,
            cols,
            glyph,
            start: Instant::now(),
        }
    }

    fn observe(&mut self, event: WireEvent, millis: u64) {
        self.reducer.reduce_at(
            &event,
            &mut self.view,
            &self.theme,
            self.start + Duration::from_millis(millis),
        );
    }

    fn card(&self, millis: u64, ambient_motion: bool, deterministic: bool) -> Vec<RenderLine> {
        self.reducer.render_timed_tool_card(
            &self.view.entries[0],
            ToolCardFrame {
                theme: &self.theme,
                glyph: self.glyph,
                width: (self.cols - 8) as usize, // Existing card width: two gutters + two cells.
                expanded: true,
                now: self.start + Duration::from_millis(millis),
                ambient_motion,
                deterministic,
            },
        )
    }

    fn chip(&self, millis: u64, ambient_motion: bool, deterministic: bool) -> String {
        self.card(millis, ambient_motion, deterministic)[0]
            .spans
            .last()
            .unwrap()
            .text
            .trim()
            .to_owned()
    }

    fn paint_header(&mut self, millis: u64, ambient_motion: bool, deterministic: bool) -> Vec<u8> {
        // Exercise the existing compositor with the sampled header and the
        // real reducer-produced rail. Production does not yet make this swap.
        let first = self
            .view
            .line_markers
            .iter()
            .position(|&m| m == Some('<'))
            .unwrap();
        self.view.wrapped_lines[first] = self.card(millis, ambient_motion, deterministic).remove(0);
        let mut bytes = Vec::new();
        TerminalRenderer::new(self.cols, ROWS)
            .render_to_writer(
                &mut bytes,
                Frame {
                    view_state: &self.view,
                    theme: &self.theme,
                    capability: &CapabilityProfile {
                        color: ColorTier::Monochrome,
                        glyph: self.glyph,
                        layout: LayoutTier::Regular, // Paint uses the live frame dimensions.
                        alternate_screen: false,
                    },
                    input_buffer: &ComposerDraft::new(),
                    connection_label: "connected",
                    notice: None,
                    cols: self.cols,
                    rows: ROWS,
                    cursor_visible: false,
                },
            )
            .unwrap();
        bytes
    }
}

#[test]
fn running_header_steps_at_2_hz_and_shows_observed_seconds() {
    let mut cards = Cards::new(80, GlyphTier::UnicodeSafe);
    cards.observe(action(1), 0);
    cards.observe(action(1), 300); // Same action delivery cannot reset the clock.
    assert_eq!(cards.chip(0, true, false), "⠋ running · 0s");
    assert_eq!(cards.chip(499, true, false), "⠋ running · 0s");
    assert_eq!(cards.chip(500, true, false), "⠙ running · 0s");
    assert_eq!(cards.chip(4_200, true, false), "⠇ running · 4s");
    assert!(!cards.chip(4_200, true, false).contains('%'));
    assert_eq!(cards.view.entries[0].label.as_deref(), Some(INTENT));
    assert_eq!(cards.view.entries[0].status.as_deref(), Some("running"));
}

#[test]
fn receipt_freezes_duration_without_spinning_or_changing_outcome() {
    let mut cards = Cards::new(80, GlyphTier::UnicodeSafe);
    cards.observe(action(1), 100);
    cards.observe(receipt(2), 4_300);
    assert_eq!(cards.chip(4_300, true, false), "✓ succeeded · 4s");
    cards.observe(receipt(3), 12_000);
    assert_eq!(cards.chip(50_000, true, false), "✓ succeeded · 4s");
    let entry = &cards.view.entries[0];
    assert_eq!(entry.receipt_id.as_deref(), Some("r-w25"));
    assert_eq!(entry.status.as_deref(), Some("succeeded"));
    assert_eq!(entry.raw_text, "edited");
}

#[test]
fn deterministic_captures_match_byte_for_byte_across_different_timings() {
    let capture = |running_ms, settled_ms| {
        let mut cards = Cards::new(80, GlyphTier::UnicodeSafe);
        cards.observe(action(1), 0);
        assert_eq!(cards.chip(running_ms, true, true), "◌ running");
        let running = cards.paint_header(running_ms, true, true);
        cards.observe(receipt(2), settled_ms);
        assert_eq!(cards.chip(settled_ms, true, true), "✓ succeeded");
        (running, cards.paint_header(settled_ms, true, true))
    };
    assert_eq!(capture(200, 4_200), capture(2_200, 9_500));
}

#[test]
fn reduced_motion_keeps_the_glyph_static_but_elapsed_advances() {
    let mut cards = Cards::new(80, GlyphTier::UnicodeSafe);
    cards.observe(action(1), 0);
    assert_eq!(cards.chip(500, false, false), "◌ running · 0s");
    assert_eq!(cards.chip(4_200, false, false), "◌ running · 4s");
    cards.observe(receipt(2), 5_300);
    assert_eq!(cards.chip(7_000, false, false), "✓ succeeded · 5s");
}

#[test]
fn replay_disconnect_and_other_sessions_do_not_invent_durations() {
    let mut observed = Cards::new(80, GlyphTier::Ascii);
    observed.observe(action(1), 0);
    assert_eq!(observed.chip(4_000, true, false), "* running | 4s");

    let mut replayed = Cards::new(80, GlyphTier::Ascii);
    replayed.reducer.reduce_replay(
        &[action(1), receipt(2)],
        &mut replayed.view,
        &replayed.theme,
    );
    assert_eq!(replayed.chip(4_000, true, false), "+ succeeded");
    assert_eq!(observed.chip(4_000, true, false), "* running | 4s");

    observed.reducer.set_connected(false);
    assert_eq!(observed.chip(6_000, true, false), "o running");
    observed.reducer.set_connected(true);
    observed.observe(receipt(2), 8_000);
    assert_eq!(observed.chip(8_000, true, false), "+ succeeded");
}

#[test]
fn ascii_monochrome_card_stays_within_viewport_and_on_column_zero_rail() {
    for cols in [40, 80, 120] {
        let mut cards = Cards::new(cols, GlyphTier::Ascii);
        cards.observe(action(1), 0);
        for (millis, expected) in [(4_200, "* running | 4s"), (7_000, "+ succeeded | 5s")] {
            if millis == 7_000 {
                cards.observe(receipt(2), 5_000);
            }
            assert_eq!(cards.chip(millis, true, false), expected);
            for line in cards.card(millis, true, false) {
                let row: String = line.spans.iter().map(|span| span.text.as_str()).collect();
                assert!(row.is_ascii(), "{cols}: {row:?}");
                assert!(row.width() <= (cols - 8) as usize, "{cols}: {row:?}");
            }
            let bytes = cards.paint_header(millis, true, false);
            let output = std::str::from_utf8(&bytes).unwrap();
            assert!(!output.contains("\x1b[38;"));
            assert!(!output.contains("\x1b[48;"));

            // Paint emits absolute cursor moves, followed by optional SGR and
            // then the actual run. Check the column of the rail and chip on
            // the same row; Unicode-width assertions above cover wrapping.
            let mut row = "";
            let mut col = 0;
            let mut rail = None;
            let mut chip = None;
            for run in output.split("\x1b[").skip(1) {
                let (end, command) = run
                    .char_indices()
                    .find(|(_, c)| ('@'..='~').contains(c))
                    .unwrap();
                let text = &run[end + 1..];
                if command == 'H' {
                    if let Some((r, c)) = run[..end].split_once(';') {
                        row = r;
                        col = c.parse::<usize>().unwrap();
                    }
                }
                if text.starts_with("|< ") {
                    assert_eq!(col, 1, "the rail must be at column zero");
                    rail = Some(row);
                }
                if text.starts_with("edit ") || text == "edit" {
                    assert_eq!(col, 4, "the intent must begin after the gutter");
                }
                if text.contains(expected) {
                    assert!(
                        col + text.width() <= cols as usize + 1,
                        "chip crosses viewport"
                    );
                    chip = Some(row);
                }
                col += text.width();
            }
            assert!(rail.is_some(), "missing card rail at {cols}: {output:?}");
            assert_eq!(chip, rail, "elapsed and glyph belong in the card header");
        }
    }
}
