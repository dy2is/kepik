//! Offline clock and renderer benchmark. Copy this file unchanged into a
//! baseline checkout to compare the same public APIs and ANSI frame digest.

use kepik_tui::{
    capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier},
    render::Frame,
    ComposerDraft, ProjectionReducer, TerminalRenderer, Theme, ThemeMode, ViewState,
};
use kepik_types::WireEvent;
use serde_json::json;
#[cfg(target_os = "linux")]
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

const COLS: u16 = 120;
const ROWS: u16 = 36;

struct Scene {
    view: ViewState,
    reducer: ProjectionReducer,
    theme: Theme,
    start: Instant,
}

impl Scene {
    fn new(count: u64) -> Self {
        let theme = Theme::select_mode(ThemeMode::Dark).unwrap();
        let mut view = ViewState::new(COLS, ROWS);
        view.set_glyph_tier(GlyphTier::UnicodeSafe, &theme);
        let mut scene = Self {
            view,
            reducer: ProjectionReducer::default(),
            theme,
            start: Instant::now(),
        };
        for id in 0..count {
            scene.tool(id);
            scene.receipt(id);
            scene.start += Duration::from_secs(3);
        }
        assert_eq!(scene.view.entries.len() as u64, count);
        scene
    }

    fn tool(&mut self, id: u64) {
        let event = WireEvent::live(
            "synthetic",
            id * 2 + 1,
            "tool",
            json!({"call_id": format!("call-{id}"), "tool": "edit",
                "arguments": {"path": format!("target-{id}.rs")}}),
        );
        self.reducer
            .reduce_at(&event, &mut self.view, &self.theme, self.start);
    }

    fn receipt(&mut self, id: u64) {
        let event = WireEvent::live(
            "synthetic",
            id * 2 + 2,
            "result",
            json!({"call_id": format!("call-{id}"), "status": "succeeded",
                "executed": true, "text": "synthetic result ".repeat(96)}),
        );
        self.reducer.reduce_at(
            &event,
            &mut self.view,
            &self.theme,
            self.start + Duration::from_secs(3),
        );
    }

    fn tick(&mut self, millis: u64, ambient: bool) -> bool {
        self.view.sync_timed_tool_cards(
            &self.reducer,
            &self.theme,
            self.start + Duration::from_millis(millis),
            ambient,
            false,
        )
    }

    fn paint(&self, renderer: &mut TerminalRenderer) -> Vec<u8> {
        let mut bytes = Vec::new();
        renderer
            .render_to_writer(
                &mut bytes,
                Frame {
                    view_state: &self.view,
                    theme: &self.theme,
                    capability: &CapabilityProfile {
                        color: ColorTier::TrueColor,
                        glyph: GlyphTier::UnicodeSafe,
                        layout: LayoutTier::Regular,
                        alternate_screen: false,
                    },
                    input_buffer: &ComposerDraft::new(),
                    connection_label: "connected",
                    notice: None,
                    cols: self.view.terminal_width,
                    rows: self.view.terminal_height,
                    cursor_visible: false,
                },
            )
            .unwrap();
        bytes
    }
}

#[test]
fn cached_and_rebuilt_tool_views_have_the_same_ansi_and_scroll() {
    let mut scene = Scene::new(24);
    scene.tool(24);
    let mut reference = Scene::new(24);
    reference.tool(24);
    for (millis, width, ambient) in [
        (0, 120, true),
        (499, 120, true),
        (500, 120, true),
        (999, 55, true),
        (1_000, 55, false),
        (2_000, 120, true),
        (3_000, 120, true),
        (8_000, 120, true),
    ] {
        if millis == 3_000 {
            scene.receipt(24);
            reference.receipt(24);
        }
        if scene.view.terminal_width != width {
            scene.view.resize(width, ROWS, &scene.theme);
            reference.view.resize(width, ROWS, &reference.theme);
        }
        scene.tick(millis, ambient);
        reference.view.recompute_layout(&reference.theme);
        reference.tick(millis, ambient);
        assert_eq!(scene.view.scroll_offset, reference.view.scroll_offset);
        assert!(scene.view.wrapped_lines == reference.view.wrapped_lines);
        assert_eq!(
            scene.paint(&mut TerminalRenderer::new(width, ROWS)),
            reference.paint(&mut TerminalRenderer::new(width, ROWS)),
        );
    }
}

#[cfg(target_os = "linux")]
fn thread_cpu() -> Duration {
    let mut sample = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the OS writes to a valid, exclusively borrowed timespec.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut sample) };
    assert_eq!(result, 0);
    Duration::new(sample.tv_sec as u64, sample.tv_nsec as u32)
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "release CPU comparison, no timing threshold"]
fn offline_transcript_cpu() {
    const HISTORY: u64 = 384;
    const SAMPLES: u64 = 1000;
    let mut scene = Scene::new(HISTORY);
    let mut renderer = TerminalRenderer::new(COLS, ROWS);
    let mut digest = Sha256::new();
    assert!(scene.tick(0, true));
    digest.update(scene.paint(&mut renderer));
    for case in ["settled", "running", "phase_ticks"] {
        if case == "running" {
            scene.tool(HISTORY);
            assert!(scene.tick(0, true));
            digest.update(scene.paint(&mut renderer));
        }
        let start = thread_cpu();
        let mut painted = 0;
        for n in 0..SAMPLES {
            let millis = if case == "phase_ticks" {
                500 + n * 16
            } else {
                n / 2
            };
            if std::hint::black_box(scene.tick(millis, true)) {
                painted += 1;
                digest.update(scene.paint(&mut renderer));
            }
        }
        let cpu = thread_cpu() - start;
        println!(
            "TUI_CPU {case} samples={SAMPLES} paints={painted} thread_cpu_us={} ns_per_sample={}",
            cpu.as_micros(),
            cpu.as_nanos() / u128::from(SAMPLES)
        );
        assert_eq!(painted, if case == "phase_ticks" { 32 } else { 0 });
    }
    println!("TUI_ANSI_SHA256={:x}", digest.finalize());
}
