//! Offline TUI correctness checks and opt-in M10 performance evidence.
//!
//! Normal tests assert semantics only, never wall-clock ceilings. On Linux run:
//! `cargo test --release -p kepik-tui --test perf -- manual::manual_performance_report --ignored --exact --nocapture --test-threads=1`
//! `KEPIK_TUI_PERF_SAMPLES=30` controls fresh-process samples (minimum 10).
//! `KEPIK_TUI_PERF_ENFORCE=1` fails the manual run on measured component ceilings.
//! Reports include raw samples, nearest-rank distributions, budgets, fixture
//! digest, source/binary identity and host metadata as a `TUI_PERF_REPORT=` JSON
//! line. Keep that output as evidence; do not commit machine-local captures.
//!
//! These are offline component measurements, NOT release qualification: no PTY,
//! daemon, scheduler, terminal emulator, Python baseline, or reference-host claim.
//! See TUI-LIVING-FIELD-FINAL.md section 13 and the Perfect-Gates TUI budgets.

use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    time::{Duration, Instant},
};

use kepik_tui::{
    capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier},
    ComposerDraft, ProjectionReducer, TerminalRenderer, Theme, ViewState,
};
use kepik_types::WireEvent;
use serde_json::json;

const EVENT_COUNT: usize = 10_000;
const EVENTS_PER_TURN: usize = 100;
const TURN_COUNT: usize = EVENT_COUNT / EVENTS_PER_TURN;

fn ten_thousand_offline_events() -> Vec<WireEvent> {
    let mut events = Vec::with_capacity(EVENT_COUNT);
    let session_id = "perf-offline-session";
    let mut sequence = 0_u64;
    let mut push = |event: &str, payload| {
        sequence += 1;
        events.push(WireEvent::new(session_id, sequence, event, payload));
    };

    for turn in 0..TURN_COUNT {
        let turn_id = format!("turn-{turn}");
        let call_id = format!("call-{turn}");
        let queue_revision = turn as u64 + 1;

        // Every turn has one user prompt and a mixed assistant/tool sequence.
        // Most events are assistant deltas so the 10k corpus exercises replay
        // volume without manufacturing 10k permanent rows: a stream delta
        // updates its response row. All payloads are deterministic and local;
        // this invokes neither a provider nor a network client.
        push("user", json!({"text": format!("prompt-{turn}")}));
        push("turn_start", json!({"turn_id": turn_id}));
        push(
            "thinking",
            json!({"turn_id": turn_id, "response_id": "response", "summary":true, "text": "planning"}),
        );
        push(
            "tool",
            json!({
                "turn_id": turn_id,
                "call_id": call_id,
                "tool": "read",
                "arguments": {"path": "/tmp/input"},
            }),
        );
        push(
            "tool_result",
            json!({"turn_id": turn_id, "call_id": call_id, "status": "complete", "text": "read"}),
        );
        for delta in 0..(EVENTS_PER_TURN - 8) {
            push(
                "assistant_delta",
                json!({
                    "turn_id": turn_id,
                    "response_id": "response",
                    "text": if delta == 0 { "answer" } else { " more" },
                }),
            );
        }
        push(
            "assistant_committed",
            json!({"turn_id": turn_id, "response_id": "response", "text": "answer complete"}),
        );
        push(
            "turn_end",
            json!({"turn_id": turn_id, "reply": "answer complete"}),
        );
        push(
            "queue_state",
            json!({"queue_revision": queue_revision, "queue": []}),
        );
    }

    assert_eq!(events.len(), EVENT_COUNT);
    events
}

#[test]
fn ten_thousand_event_projection_is_bounded_development_evidence_not_release_gate() {
    let events = ten_thousand_offline_events();
    let original_events = events.clone();
    let theme = Theme::load();
    let mut reducer = ProjectionReducer::default();
    let mut view = ViewState::new(120, 40);

    let started = Instant::now();
    let reduction = catch_unwind(AssertUnwindSafe(|| {
        reducer.reduce_replay(&events, &mut view, &theme);
        // Make the final layout part of the measured path even if a future
        // reducer batches layout work internally.
        view.recompute_layout(&theme);
    }));
    let elapsed = started.elapsed();

    assert!(reduction.is_ok(), "10k-event offline projection panicked");
    assert_eq!(
        events, original_events,
        "projection mutated its event source"
    );

    let unique_entry_ids = view
        .entries
        .iter()
        .map(|entry| entry.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(
        unique_entry_ids.len(),
        view.entries.len(),
        "projection produced duplicate visible entry IDs"
    );
    assert!(
        view.entries.len() <= EVENT_COUNT,
        "{} visible entries exceeded {} source events",
        view.entries.len(),
        EVENT_COUNT
    );
    assert!(
        view.turns.len() <= EVENT_COUNT,
        "{} speech rows exceeded {} source events",
        view.turns.len(),
        EVENT_COUNT
    );
    // The fixed short payloads fit the 114-column content width. This bounds
    // the number of derived rows only; it does not measure process RSS.
    assert!(
        view.wrapped_lines.len() <= EVENT_COUNT,
        "{} wrapped lines exceeded the {}-event bound",
        view.wrapped_lines.len(),
        EVENT_COUNT
    );
    assert_eq!(view.wrapped_lines.len(), view.line_markers.len());
    assert_eq!(view.wrapped_lines.len(), view.line_rails.len());

    eprintln!(
        "development evidence only (not a release gate): {} offline events -> {} entries, {} wrapped lines in {elapsed:?}",
        events.len(),
        view.entries.len(),
        view.wrapped_lines.len(),
    );
}

const HIGH_ROW_ENTRY_COUNT: usize = 1_024;
const LATE_RESPONSE_UPDATES: usize = 16;

fn high_row_history(theme: &Theme) -> ViewState {
    let mut view = ViewState::new(72, 24);
    for index in 0..HIGH_ROW_ENTRY_COUNT {
        let id = format!("history-{index}");
        match index % 4 {
            0 => view.push_turn_with_id(id, format!("prompt {index}"), true, theme),
            1 => view.push_turn_with_id(id, format!("answer {index}"), false, theme),
            2 => view.push_activity(id, '•', format!("read {index}"), "complete", theme),
            _ => view.push_gate(id, format!("approve {index}"), "accepted", theme),
        }
    }
    view.push_turn_with_id("late-response", "needle draft".into(), false, theme);
    // Keep rows after the response so its corrections must rebuild a suffix,
    // not just append or replace the final rendered row.
    view.push_activity(
        "activity:late-tool",
        '•',
        "reading".into(),
        "running",
        theme,
    );
    view.push_gate("late-gate", "allow read?".into(), "pending", theme);
    view.set_find_query("needle");
    view
}

fn assert_same_projection(optimized: &ViewState, full: &ViewState) {
    assert_eq!(optimized.entries.len(), full.entries.len());
    for (index, (actual, expected)) in optimized.entries.iter().zip(&full.entries).enumerate() {
        assert_eq!(
            (&actual.id, &actual.raw_text, actual.kind, &actual.status),
            (
                &expected.id,
                &expected.raw_text,
                expected.kind,
                &expected.status
            ),
            "ledger entry {index} differs from full reflow"
        );
    }
    assert_eq!(optimized.turns.len(), full.turns.len());
    for (index, (actual, expected)) in optimized.turns.iter().zip(&full.turns).enumerate() {
        assert_eq!(
            (&actual.text, actual.is_user),
            (&expected.text, expected.is_user),
            "speech index {index} differs from full reflow"
        );
    }
    assert_eq!(optimized.wrapped_lines.len(), full.wrapped_lines.len());
    for (index, (actual, expected)) in optimized
        .wrapped_lines
        .iter()
        .zip(&full.wrapped_lines)
        .enumerate()
    {
        assert_eq!(actual.spans, expected.spans, "styled spans at line {index}");
        assert_eq!(actual.is_user, expected.is_user, "speaker at line {index}");
        assert_eq!(actual.bg, expected.bg, "background at line {index}");
    }
    assert_eq!(optimized.line_markers, full.line_markers);
    assert_eq!(optimized.line_rails, full.line_rails);
    assert_eq!(optimized.wrapped_lines.len(), optimized.line_markers.len());
    assert_eq!(optimized.wrapped_lines.len(), optimized.line_rails.len());
    assert_eq!(optimized.total_lines, full.total_lines);
    assert_eq!(optimized.viewport_height, full.viewport_height);
    assert_eq!(optimized.max_scroll_offset, full.max_scroll_offset);
    assert_eq!(optimized.scroll_offset, full.scroll_offset);
    assert_eq!(optimized.sticky_scroll, full.sticky_scroll);
    assert_eq!(optimized.find_query(), full.find_query());
    assert_eq!(optimized.find_hit_count(), full.find_hit_count());
    assert_eq!(optimized.find_current_line(), full.find_current_line());
}

fn compare_update_to_full_reflow(
    optimized: &mut ViewState,
    full: &mut ViewState,
    theme: &Theme,
    update: impl Fn(&mut ViewState),
) -> (Duration, Duration) {
    let started = Instant::now();
    update(optimized);
    let optimized_elapsed = started.elapsed();
    let started = Instant::now();
    update(full);
    full.recompute_layout(theme);
    let full_elapsed = started.elapsed();
    assert_same_projection(optimized, full);
    (optimized_elapsed, full_elapsed)
}

#[test]
fn high_row_late_response_corrections_match_full_reflow() {
    let theme = Theme::load();
    let started = Instant::now();
    let mut optimized = high_row_history(&theme);
    let build_elapsed = started.elapsed();
    let mut full = high_row_history(&theme);
    full.recompute_layout(&theme);
    assert_same_projection(&optimized, &full);

    let original_history = optimized.entries[..HIGH_ROW_ENTRY_COUNT].to_vec();
    let mut optimized_elapsed = Duration::ZERO;
    let mut full_elapsed = Duration::ZERO;
    for update in 0..LATE_RESPONSE_UPDATES {
        let text = match update % 4 {
            0 => String::new(),
            1 => format!("needle response {update}: {}", "more words ".repeat(24)),
            2 => format!("## needle response {update}\n\n- first line\n- second line"),
            _ => format!("needle final {update}"),
        };
        let elapsed = compare_update_to_full_reflow(&mut optimized, &mut full, &theme, |view| {
            if update % 2 == 0 {
                view.jump_end();
                view.replace_last_assistant(text.clone(), &theme);
            } else {
                view.find_next();
                assert!(view.replace_speech_by_id("late-response", text.clone(), &theme));
            }
        });
        optimized_elapsed += elapsed.0;
        full_elapsed += elapsed.1;
        assert_eq!(optimized.entries[HIGH_ROW_ENTRY_COUNT].raw_text, text);
        assert_eq!(optimized.find_current_line(), None);

        let elapsed = compare_update_to_full_reflow(&mut optimized, &mut full, &theme, |view| {
            if update % 2 == 0 {
                assert!(view.update_activity_result("late-tool", "", "complete", &theme));
                view.update_gate("late-gate", "accepted", &theme);
            } else {
                assert!(view.update_activity_result(
                    "late-tool",
                    "needle tool result\nsecond result line",
                    "complete",
                    &theme,
                ));
                view.update_activity("activity:late-tool", "verified", &theme);
                view.push_gate("late-gate", "needle allow read?".into(), "accepted", &theme);
            }
        });
        optimized_elapsed += elapsed.0;
        full_elapsed += elapsed.1;
        for _ in 0..=optimized.find_hit_count() {
            assert_eq!(optimized.find_next(), full.find_next());
            assert_eq!(optimized.scroll_offset, full.scroll_offset);
            assert_eq!(optimized.sticky_scroll, full.sticky_scroll);
        }
        assert_eq!(optimized.find_previous(), full.find_previous());
    }

    // Value changes to the same theme object must invalidate cached history.
    let mut changed_theme = theme.clone();
    changed_theme.surface_container = theme.error;
    changed_theme.on_surface = theme.accent;
    let elapsed =
        compare_update_to_full_reflow(&mut optimized, &mut full, &changed_theme, |view| {
            assert!(view.replace_speech_by_id(
                "late-response",
                "needle final palette correction".into(),
                &changed_theme,
            ));
        });
    optimized_elapsed += elapsed.0;
    full_elapsed += elapsed.1;

    assert_eq!(optimized.entries.len(), HIGH_ROW_ENTRY_COUNT + 3);
    assert_eq!(optimized.turns.len(), HIGH_ROW_ENTRY_COUNT / 2 + 1);
    assert!(optimized.wrapped_lines.len() >= HIGH_ROW_ENTRY_COUNT * 2);
    let unique_ids = optimized
        .entries
        .iter()
        .map(|entry| entry.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(unique_ids.len(), optimized.entries.len());
    for (actual, original) in optimized.entries.iter().zip(&original_history) {
        assert_eq!(
            (&actual.id, &actual.raw_text, actual.kind, &actual.status),
            (
                &original.id,
                &original.raw_text,
                original.kind,
                &original.status
            ),
            "late updates changed permanent history"
        );
    }
    eprintln!(
        "high-row correctness evidence only (no time gate or RSS measurement): {HIGH_ROW_ENTRY_COUNT} permanent entries -> {} wrapped lines; API build {build_elapsed:?}; {LATE_RESPONSE_UPDATES} late response corrections plus activity/gate and palette changes {optimized_elapsed:?}; same updates plus explicit full reflow {full_elapsed:?}",
        optimized.wrapped_lines.len(),
    );

    // Public ledger edits cannot identify a dirty suffix. The explicit full
    // rebuild remains the escape hatch for replacement, reorder, and removal.
    optimized.entries[0].raw_text = "needle externally corrected prompt".into();
    optimized.entries.swap(1, HIGH_ROW_ENTRY_COUNT);
    optimized.entries.remove(2);
    full.entries = optimized.entries.clone();
    optimized.recompute_layout(&changed_theme);
    full.recompute_layout(&changed_theme);
    assert_same_projection(&optimized, &full);
    assert_eq!(optimized.entries.len(), HIGH_ROW_ENTRY_COUNT + 2);
}

const COLS: u16 = 160;
const ROWS: u16 = 50;

fn capability() -> CapabilityProfile {
    CapabilityProfile {
        color: ColorTier::TrueColor,
        glyph: GlyphTier::UnicodeSafe,
        layout: LayoutTier::Regular,
        alternate_screen: true,
    }
}

fn draw(
    renderer: &mut TerminalRenderer,
    output: &mut Vec<u8>,
    view: &ViewState,
    theme: &Theme,
    draft: &ComposerDraft,
) {
    renderer
        .render_to_writer(
            output,
            kepik_tui::render::Frame {
                view_state: view,
                theme,
                capability: &capability(),
                input_buffer: draft,
                connection_label: "connected",
                notice: None,
                cols: COLS,
                rows: ROWS,
                cursor_visible: true,
            },
        )
        .unwrap();
}

// Linux supplies process RSS and peak RSS; unsupported hosts must not silently
// report zero memory or turn missing evidence into a passing budget.
#[cfg(target_os = "linux")]
mod manual {
    use super::*;
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use std::{fs, process::Command};

    const PROCESS_WARMUP: usize = 3;
    const FRAME_WARMUP: usize = 20;
    const FRAMES: usize = 100;
    const PREFIX: &str = "TUI_PERF_SAMPLE=";

    fn milliseconds(start: Instant) -> f64 {
        start.elapsed().as_secs_f64() * 1000.0
    }

    fn memory_mib() -> Value {
        // smaps_rollup is less approximate than /proc/self/status VmRSS.
        let rss = fs::read_to_string("/proc/self/smaps_rollup")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("Rss:").map(kib))
            .unwrap();
        let peak = fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:").map(kib))
            .unwrap();
        json!({"rss": rss / 1024.0, "peak": peak.max(rss) / 1024.0})
    }

    fn kib(text: &str) -> f64 {
        text.split_whitespace().next().unwrap().parse().unwrap()
    }

    fn fixture_digest(events: &[WireEvent]) -> String {
        format!("{:x}", Sha256::digest(serde_json::to_vec(events).unwrap()))
    }

    fn empty_sample() -> Value {
        let before = memory_mib();
        let started = Instant::now();
        let theme = Theme::load();
        let view = ViewState::new(COLS, ROWS);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(COLS, ROWS);
        let mut output = Vec::new();
        draw(&mut renderer, &mut output, &view, &theme, &draft);
        let elapsed = milliseconds(started);
        assert!(!output.is_empty());
        json!({"empty_init_to_buffer_ms": elapsed, "before_mib": before,
            "after_mib": memory_mib(), "bytes": output.len()})
    }

    fn replay_sample() -> Value {
        let before = memory_mib();
        let theme = Theme::load();
        let events = ten_thousand_offline_events();
        let fixture_mib = memory_mib();
        let digest = fixture_digest(&events);
        let mut reducer = ProjectionReducer::default();
        let mut view = ViewState::new(COLS, ROWS);
        let draft = ComposerDraft::new();
        let mut renderer = TerminalRenderer::new(COLS, ROWS);
        let mut output = Vec::with_capacity(32 * 1024);
        // All typed events already resident, not a network/disk/JSON benchmark.
        // Page boundaries are explicit but do NOT prove bounded event storage.
        let started = Instant::now();
        reducer.reduce_replay(&events[..EVENTS_PER_TURN], &mut view, &theme);
        draw(&mut renderer, &mut output, &view, &theme, &draft);
        let first_page_ms = milliseconds(started);
        assert!(!output.is_empty());
        for page in events[EVENTS_PER_TURN..].chunks(EVENTS_PER_TURN) {
            reducer.reduce_replay(page, &mut view, &theme);
        }
        let reduce_ms = milliseconds(started);
        view.recompute_layout(&theme);
        output.clear();
        draw(&mut renderer, &mut output, &view, &theme, &draft);
        let total_ms = milliseconds(started);
        let after = memory_mib();
        assert_eq!(view.turns.len(), TURN_COUNT * 2);
        assert!(view.entries.len() >= TURN_COUNT * 2);
        assert_eq!(view.wrapped_lines.len(), view.line_markers.len());
        assert_eq!(digest, fixture_digest(&events));
        let result = json!({"replay_reduce_ms": reduce_ms,
            "replay_to_buffer_ms": total_ms, "first_page_to_buffer_ms": first_page_ms,
            "before_mib": before, "fixture_mib": fixture_mib, "after_mib": after,
            "fixture_sha256": digest, "entries": view.entries.len(),
            "speech_rows": view.turns.len(), "wrapped_lines": view.wrapped_lines.len()});
        // Keep source, reducer identity caches, view, renderer and output alive
        // through RSS sampling. No corpus clone or correctness oracle in memory.
        std::hint::black_box((&events, &reducer, &view, &renderer, &output));
        result
    }

    fn render_sample() -> Value {
        let theme = Theme::load();
        let events = ten_thousand_offline_events();
        let mut reducer = ProjectionReducer::default();
        let mut view = ViewState::new(COLS, ROWS);
        reducer.reduce_replay(&events, &mut view, &theme);
        let mut renderer = TerminalRenderer::new(COLS, ROWS);
        let mut draft = ComposerDraft::new();
        let mut output = Vec::with_capacity(32 * 1024);
        draw(&mut renderer, &mut output, &view, &theme, &draft);
        let mut scroll = Vec::new();
        let mut key = Vec::new();
        let mut delta = Vec::new();
        let mut changed_bytes = Vec::new();
        for index in 0..FRAME_WARMUP + FRAMES {
            // Alternate head/tail, not identical frames or a cursor-only change.
            if index % 2 == 0 {
                view.jump_home();
            } else {
                view.jump_end();
            }
            output.clear();
            let started = Instant::now();
            draw(&mut renderer, &mut output, &view, &theme, &draft);
            let elapsed = milliseconds(started);
            assert!(!output.is_empty(), "changed frame must emit cells");
            if index >= FRAME_WARMUP {
                scroll.push(elapsed);
                changed_bytes.push(output.len());
            }
            output.clear();
            draw(&mut renderer, &mut output, &view, &theme, &draft);
            assert!(output.is_empty(), "unchanged frame must emit zero bytes");

            // Local editing through emitted ANSI; excludes key decoding, event
            // loop scheduling, terminal transport and emulator presentation.
            draft.clear();
            output.clear();
            draw(&mut renderer, &mut output, &view, &theme, &draft);
            output.clear();
            let started = Instant::now();
            draft.insert_str("x");
            draw(&mut renderer, &mut output, &view, &theme, &draft);
            let elapsed = milliseconds(started);
            assert!(!output.is_empty());
            if index >= FRAME_WARMUP {
                key.push(elapsed);
            }
        }
        view.jump_end();
        reducer.reduce(
            &WireEvent::new(
                "perf-offline-session",
                10_001,
                "turn_start",
                json!({"turn_id": "live-perf"}),
            ),
            &mut view,
            &theme,
        );
        draw(&mut renderer, &mut output, &view, &theme, &draft);
        for index in 0..FRAME_WARMUP + FRAMES {
            let event = WireEvent::new(
                "perf-offline-session",
                10_002 + index as u64,
                "assistant_delta",
                json!({"turn_id": "live-perf", "response_id": "live", "text": " word"}),
            );
            output.clear();
            let started = Instant::now();
            reducer.reduce(&event, &mut view, &theme);
            draw(&mut renderer, &mut output, &view, &theme, &draft);
            let elapsed = milliseconds(started);
            assert!(!output.is_empty(), "live delta must produce visible output");
            if index >= FRAME_WARMUP {
                delta.push(elapsed);
            }
        }
        json!({"changed_frame_ms": scroll, "local_edit_to_buffer_ms": key,
            "delta_to_buffer_ms": delta, "changed_bytes": changed_bytes,
            "no_change_bytes": 0, "after_mib": memory_mib()})
    }

    #[test]
    #[ignore = "subprocess worker for manual_performance_report, not a standalone benchmark"]
    fn perf_measurement_worker() {
        let mode = std::env::var("KEPIK_TUI_PERF_WORKER").expect("run manual_performance_report");
        let sample = match mode.as_str() {
            "empty" => empty_sample(),
            "replay" => replay_sample(),
            "render" => render_sample(),
            _ => panic!("unknown performance workload"),
        };
        println!("{PREFIX}{sample}");
    }

    fn distribution(values: &[f64]) -> Value {
        assert!(!values.is_empty());
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        let rank = |p: usize| sorted[(sorted.len() * p).div_ceil(100) - 1];
        json!({"n": sorted.len(), "min": sorted[0], "median": rank(50),
            "p95": rank(95), "p99": rank(99), "max": sorted[sorted.len()-1]})
    }

    fn metric(
        samples: &[Value],
        pointer: &str,
        ceiling: Option<(f64, bool)>,
        statistic: &str,
    ) -> Value {
        let values: Vec<f64> = samples
            .iter()
            .flat_map(|sample| {
                let value = sample.pointer(pointer).unwrap();
                match value.as_array() {
                    Some(values) => values.iter().map(|v| v.as_f64().unwrap()).collect(),
                    None => vec![value.as_f64().unwrap()],
                }
            })
            .collect();
        let summary = distribution(&values);
        let evaluation = ceiling.map(|(limit, strict)| {
            let observed = summary[statistic].as_f64().unwrap();
            json!({"statistic": statistic, "limit": limit, "strict_less_than": strict,
                "component_within_ceiling": if strict {observed < limit} else {observed <= limit}})
        });
        json!({"distribution": summary, "budget": evaluation})
    }

    fn command(program: &str, args: &[&str]) -> String {
        Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_else(|| "unavailable".into())
    }

    fn metadata() -> Value {
        let cpu = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let read = |path| fs::read_to_string(path).ok().map(|s| s.trim().to_owned());
        json!({"unix_time_seconds": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(),
            "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
            "kernel": command("uname", &["-srmo"]),
            "cpu": cpu.lines().find(|line| line.starts_with("model name")),
            "logical_cpus": std::thread::available_parallelism().map(|n| n.get()).ok(),
            "affinity": status.lines().find(|line| line.starts_with("Cpus_allowed_list:")),
            "governor_cpu0": read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
            "meminfo": read("/proc/meminfo"), "loadavg": read("/proc/loadavg"),
            "rustc": command("rustc", &["-vV"]), "cargo": command("cargo", &["--version"]),
            "source_commit": command("git", &["rev-parse", "HEAD"]),
            "dirty": command("git", &["status", "--porcelain"]),
            "binary_sha256": format!("{:x}", Sha256::digest(fs::read(std::env::current_exe().unwrap()).unwrap())),
            "profile": "release requested; debug_assertions=false required",
            "rustflags": std::env::var("RUSTFLAGS").ok(),
            "cpu_sampling": "wall-clock only; idle connected CPU is unmeasured",
            "memory_sampling": "fresh child smaps_rollup RSS; VmHWM peak (at least sampled RSS); includes fixture, libtest and allocator"})
    }

    struct TemporaryHome(std::path::PathBuf);
    impl Drop for TemporaryHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    #[ignore = "manual Linux release benchmark; see module documentation"]
    fn manual_performance_report() {
        if cfg!(debug_assertions) {
            panic!("use cargo test --release for performance evidence");
        }
        let count: usize = std::env::var("KEPIK_TUI_PERF_SAMPLES")
            .map(|value| {
                value
                    .parse()
                    .expect("KEPIK_TUI_PERF_SAMPLES must be an integer")
            })
            .unwrap_or(30);
        assert!(
            count >= 10,
            "at least ten measured repetitions are required"
        );
        let home = TemporaryHome(
            std::env::temp_dir().join(format!("kepik-tui-perf-{}", std::process::id())),
        );
        fs::create_dir(&home.0).unwrap();
        let machine = metadata();
        let mut all = serde_json::Map::new();
        for workload in ["empty", "replay", "render"] {
            let mut samples = Vec::new();
            for iteration in 0..PROCESS_WARMUP + count {
                let mut child = Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "manual::perf_measurement_worker",
                        "--ignored",
                        "--nocapture",
                        "--test-threads=1",
                    ])
                    .env_clear()
                    .env("HOME", &home.0)
                    .env("LANG", "C.UTF-8")
                    .env("KEPIK_TUI_PERF_WORKER", workload);
                // Preserve only dynamic-library search needed by cargo's test
                // binary, never user config, provider credentials or journals.
                if let Some(path) = std::env::var_os("LD_LIBRARY_PATH") {
                    child.env("LD_LIBRARY_PATH", path);
                }
                let started = Instant::now();
                let result = child.output().unwrap();
                let process_ms = milliseconds(started);
                assert!(
                    result.status.success(),
                    "worker failed: {}\n{}",
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr)
                );
                let stdout = String::from_utf8(result.stdout).unwrap();
                let line = stdout
                    .lines()
                    .find_map(|line| line.find(PREFIX).map(|i| &line[i + PREFIX.len()..]))
                    .unwrap();
                let mut sample: Value = serde_json::from_str(line).unwrap();
                sample["worker_process_wall_ms"] = json!(process_ms);
                if iteration >= PROCESS_WARMUP {
                    samples.push(sample);
                }
            }
            eprintln!("measured {count} fresh-process samples: {workload}");
            all.insert(workload.into(), json!(samples));
        }
        let empty = all["empty"].as_array().unwrap();
        let replay = all["replay"].as_array().unwrap();
        let render = all["render"].as_array().unwrap();
        assert!(replay
            .iter()
            .all(|s| s["fixture_sha256"] == replay[0]["fixture_sha256"]));
        let metrics = json!({
            "changed_frame_ms": metric(render, "/changed_frame_ms", Some((8.0, true)), "p95"),
            "local_edit_to_buffer_ms": metric(render, "/local_edit_to_buffer_ms", Some((16.0, false)), "p95"),
            "delta_to_buffer_ms": metric(render, "/delta_to_buffer_ms", Some((50.0, false)), "p95"),
            "empty_init_to_buffer_ms": metric(empty, "/empty_init_to_buffer_ms", Some((150.0, false)), "p95"),
            "empty_worker_process_wall_ms": metric(empty, "/worker_process_wall_ms", None, "p95"),
            "first_page_to_buffer_ms": metric(replay, "/first_page_to_buffer_ms", Some((300.0, true)), "max"),
            "replay_reduce_ms": metric(replay, "/replay_reduce_ms", None, "p95"),
            "replay_to_buffer_ms": metric(replay, "/replay_to_buffer_ms", Some((500.0, false)), "max"),
            "replay_rss_mib": metric(replay, "/after_mib/rss", Some((100.0, true)), "max"),
            "replay_peak_mib": metric(replay, "/after_mib/peak", Some((100.0, true)), "max"),
            "changed_frame_bytes": metric(render, "/changed_bytes", None, "max")
        });
        let within = metrics.as_object().unwrap().values().all(|metric| {
            metric
                .pointer("/budget/component_within_ceiling")
                .and_then(Value::as_bool)
                .unwrap_or(true)
        });
        let report = json!({"schema": "kepik.tui.offline-perf/1", "machine": machine,
            "dimensions": [COLS, ROWS], "theme": "stock dark; empty HOME; no theme override",
            "capability": "truecolor/unicode-safe/regular; in-memory ANSI writer",
            "fixture": "100 turns x 100 typed events; 9200 deltas; preallocated full corpus; page=100",
            "process_warmup": PROCESS_WARMUP, "fresh_process_samples": count,
            "frame_warmup_per_process": FRAME_WARMUP, "frames_per_process": FRAMES,
            "cache_state": "fresh application state; warm OS/binary caches; no cache eviction",
            "percentiles": "nearest rank; frame samples pooled across fresh processes",
            "metrics": metrics, "samples": all, "measured_component_ceilings_satisfied": within,
            "release_gate": "UNQUALIFIED: component timings are not end-to-end evidence",
            "unmeasured": ["real process to usable UI with available daemon", "PTY/emulator input and stream visibility",
                "event-loop coalescing <=30ms", "idle connected CPU <1%", "resize trailing reflow ~150ms",
                "network replay page arrival and attach barrier correctness/latency", "bounded/paged storage with varied large events",
                "Python relative regressions", "reference hardware and cross-platform qualification"]});
        println!("TUI_PERF_REPORT={report}");
        if std::env::var("KEPIK_TUI_PERF_ENFORCE").as_deref() == Ok("1") {
            assert!(
                within,
                "a measured component ceiling failed; see TUI_PERF_REPORT"
            );
        }
    }

    #[test]
    fn nearest_rank_distribution_has_expected_tails() {
        let values: Vec<f64> = (1..=100).map(f64::from).collect();
        let summary = distribution(&values);
        assert_eq!(summary["median"], 50.0);
        assert_eq!(summary["p95"], 95.0);
        assert_eq!(summary["p99"], 99.0);
        assert_eq!(summary["max"], 100.0);
    }
}

#[test]
fn changed_and_no_change_frame_output_at_budget_dimensions() {
    let theme = Theme::load();
    let mut view = ViewState::new(COLS, ROWS);
    view.push_turn_with_id("perf-speech", "visible history".into(), false, &theme);
    let mut renderer = TerminalRenderer::new(COLS, ROWS);
    let mut draft = ComposerDraft::new();
    let mut output = Vec::new();
    draw(&mut renderer, &mut output, &view, &theme, &draft);
    assert!(!output.is_empty());
    output.clear();
    draw(&mut renderer, &mut output, &view, &theme, &draft);
    assert!(output.is_empty());
    draft.insert_str("x");
    draw(&mut renderer, &mut output, &view, &theme, &draft);
    assert!(!output.is_empty());
    output.clear();
    draw(&mut renderer, &mut output, &view, &theme, &draft);
    assert!(output.is_empty());
}

#[test]
fn changed_frame_render_at_160x50_is_under_8ms_p95() {
    const WARMUP: usize = 10;
    const SAMPLES: usize = 60;
    let theme = Theme::load();
    let mut view = ViewState::new(COLS, ROWS);
    for turn in 0..40 {
        view.push_turn_with_id(
            format!("user-{turn}"),
            format!("Explain performance optimization step {turn} for the TUI renderer."),
            true,
            &theme,
        );
        view.push_activity(
            format!("activity:read-{turn}"),
            '•',
            format!("read crates/kepik-tui/src/render.rs (turn {turn})"),
            "complete",
            &theme,
        );
        view.push_turn_with_id(
            format!("assistant-{turn}"),
            format!(
                "## Step {turn}\n\n- Keep inline grapheme storage to avoid per-cell allocations.\n- Use `std::mem::swap` for front/back buffers.\n- Preserve all Material 3 Expressive surfaces."
            ),
            false,
            &theme,
        );
    }
    let mut renderer = TerminalRenderer::new(COLS, ROWS);
    let draft = ComposerDraft::new();
    let mut output = Vec::with_capacity(32 * 1024);
    draw(&mut renderer, &mut output, &view, &theme, &draft);

    let mut samples = Vec::with_capacity(SAMPLES);
    for index in 0..WARMUP + SAMPLES {
        if index % 2 == 0 {
            view.jump_home();
        } else {
            view.jump_end();
        }
        output.clear();
        let started = Instant::now();
        draw(&mut renderer, &mut output, &view, &theme, &draft);
        let elapsed = started.elapsed();
        assert!(!output.is_empty(), "changed frame must emit cells");
        if index >= WARMUP {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
    eprintln!(
        "changed_frame_render_at_160x50 (n={}): median={:?}, p95={:?}, max={:?}",
        samples.len(),
        samples[samples.len() / 2],
        p95,
        samples[samples.len() - 1],
    );
    let budget = if cfg!(debug_assertions) {
        Duration::from_millis(50)
    } else {
        Duration::from_millis(8)
    };
    assert!(
        p95 < budget,
        "changed frame p95 at 160x50 exceeded {budget:?} budget: {p95:?}"
    );
}

#[tokio::test]
async fn stream_delta_to_render_wake_latency_is_under_50ms_p95() {
    use futures_util::SinkExt;
    use kepik_tui::daemon_client::{ClientFrame, DaemonClient};
    use kepik_types::ServerFrame;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    const SAMPLES: usize = 25;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Channel used to coordinate each individual delta emission with the exact
    // monotonic send timestamp so we measure wake + drain + reduce + paint.
    let (trigger_tx, mut trigger_rx) = tokio::sync::mpsc::channel::<usize>(1);
    let (sent_tx, mut sent_rx) = tokio::sync::mpsc::channel::<Instant>(1);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = stream.set_nodelay(true);
        let mut ws = accept_async(stream).await.unwrap();
        let turn_start = json!({
            "type": "event",
            "event": {
                "session_id": "wake-perf",
                "event_n": 1,
                "event": "turn_start",
                "payload": {"turn_id": "t1"}
            }
        });
        ws.send(Message::Text(turn_start.to_string().into()))
            .await
            .unwrap();
        while let Some(index) = trigger_rx.recv().await {
            let delta = json!({
                "type": "event",
                "event": {
                    "session_id": "wake-perf",
                    "event_n": index + 2,
                    "event": "assistant_delta",
                    "payload": {
                        "turn_id": "t1",
                        "response_id": "r1",
                        "text": format!(" tok{index}")
                    }
                }
            });
            let sent_at = Instant::now();
            ws.send(Message::Text(delta.to_string().into()))
                .await
                .unwrap();
            let _ = sent_tx.send(sent_at).await;
        }
    });

    let mut client = DaemonClient::connect(&format!("ws://{addr}"))
        .await
        .unwrap();
    let theme = Theme::load();
    let mut reducer = ProjectionReducer::default();
    let mut view = ViewState::new(COLS, ROWS);
    let draft = ComposerDraft::new();
    let mut renderer = TerminalRenderer::new(COLS, ROWS);
    let mut output = Vec::with_capacity(32 * 1024);

    // Drain initial turn_start and paint baseline frame.
    tokio::time::timeout(Duration::from_secs(2), client.wait_for_frame())
        .await
        .expect("turn_start frame should wake client");
    for frame in client.poll_frames() {
        if let ClientFrame::Server(frame) = frame {
            if let ServerFrame::Event { event } = *frame {
                reducer.reduce(&event, &mut view, &theme);
            }
        }
    }
    draw(&mut renderer, &mut output, &view, &theme, &draft);

    let mut samples = Vec::with_capacity(SAMPLES);
    for index in 0..SAMPLES {
        // Trigger the server to send one live delta while this loop parks on
        // the exact select structure used by `app.rs` (50ms idle tick).
        trigger_tx.send(index).await.unwrap();
        let woke_on_inbox = tokio::select! {
            biased;
            () = client.wait_for_frame() => true,
            () = tokio::time::sleep(Duration::from_millis(50)) => false,
        };
        assert!(
            woke_on_inbox,
            "delta {index} must wake via DaemonClient::wait_for_frame, not the 50ms idle tick"
        );
        let sent_at = sent_rx.recv().await.unwrap();
        let mut reduced = 0usize;
        for frame in client.poll_frames() {
            if let ClientFrame::Server(frame) = frame {
                if let ServerFrame::Event { event } = *frame {
                    reducer.reduce(&event, &mut view, &theme);
                    reduced += 1;
                }
            }
        }
        assert!(reduced > 0, "wake must yield at least one stream delta");
        output.clear();
        draw(&mut renderer, &mut output, &view, &theme, &draft);
        let elapsed = sent_at.elapsed();
        assert!(!output.is_empty(), "stream delta must paint visible bytes");
        samples.push(elapsed);
    }

    drop(trigger_tx);
    server.await.unwrap();

    samples.sort_unstable();
    let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
    eprintln!(
        "stream_delta_to_render_wake_latency (n={}): median={:?}, p95={:?}, max={:?}",
        samples.len(),
        samples[samples.len() / 2],
        p95,
        samples[samples.len() - 1],
    );
    assert!(
        p95 <= Duration::from_millis(50),
        "stream-delta-to-render wake p95 exceeded 50ms budget: {p95:?}"
    );
}
