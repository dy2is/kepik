//! w29 — the live in-card tool spinner and honest elapsed time.
//!
//! Two layers of evidence:
//!
//! 1. **Layout/compositor level (deterministic clock).** The app's real wiring
//!    (`ViewState::sync_timed_tool_cards` + the transcript paint path) is
//!    driven with an injected monotonic sample. These tests prove the card
//!    rows *inside the transcript* carry two distinct spinner phases and
//!    growing whole seconds, that a receipt freezes the settled duration, that
//!    an unchanged sample repaints nothing, that deterministic mode paints no
//!    timing at all (two different clocks produce byte-identical frames), and
//!    that reduced motion freezes the glyph while the fact keeps advancing.
//!
//! 2. **Real binary in a PTY with a delayed receipt.** The real `kepik-tui`
//!    runs against a scripted daemon; the card row is reconstructed from the
//!    raw ANSI stream. This is the proof that the wiring is LIVE, not just
//!    unit-tested: the glyph visibly steps at 2 Hz, the seconds grow, and the
//!    settled card stops spinning with a frozen duration.

#![cfg(unix)]

use futures_util::{SinkExt, StreamExt};
use kepik_tui::capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier};
use kepik_tui::render::Frame;
use kepik_tui::{ComposerDraft, ProjectionReducer, TerminalRenderer, Theme, ViewState};
use kepik_types::WireEvent;
use serde_json::{json, Value};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};
use unicode_width::UnicodeWidthChar;

const COLS: u16 = 100;
const ROWS: u16 = 30;
const CALL_ID: &str = "w29-call";
const INTENT: &str = "edit fixture-target.txt";

// ───────────────────────── layer 1: injected clock ─────────────────────────

fn action(n: u64) -> WireEvent {
    WireEvent::live(
        "session",
        n,
        "tool",
        json!({"call_id": CALL_ID, "tool": "edit", "arguments": {"path": "fixture-target.txt"}}),
    )
}

fn receipt(n: u64) -> WireEvent {
    WireEvent::live(
        "session",
        n,
        "result",
        json!({"call_id": CALL_ID, "status": "succeeded", "executed": true, "text": "edited"}),
    )
}

struct Scene {
    view: ViewState,
    reducer: ProjectionReducer,
    theme: Theme,
    start: Instant,
}

impl Scene {
    fn new() -> Self {
        let theme = Theme::load();
        let mut view = ViewState::new(COLS, ROWS);
        view.set_glyph_tier(GlyphTier::UnicodeSafe, &theme);
        Self {
            view,
            reducer: ProjectionReducer::default(),
            theme,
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

    /// The app's per-frame wiring: sample the live card at `millis`.
    fn tick(&mut self, millis: u64, ambient_motion: bool, deterministic: bool) -> bool {
        self.view.sync_timed_tool_cards(
            &self.reducer,
            &self.theme,
            self.start + Duration::from_millis(millis),
            ambient_motion,
            deterministic,
        )
    }

    /// Every transcript row as plain text, exactly as the renderer receives it.
    fn rows(&self) -> Vec<String> {
        self.view
            .wrapped_lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
            .collect()
    }

    /// The one transcript row that carries the tool card: the intent label and
    /// the status chip share it (the chip is painted into the card header,
    /// never on a separate row).
    fn card_row(&self) -> String {
        self.rows()
            .into_iter()
            .find(|row| row.contains("fixture-target.txt"))
            .expect("the tool card must be in the transcript")
    }

    fn paint(&mut self) -> Vec<u8> {
        let mut bytes = Vec::new();
        TerminalRenderer::new(COLS, ROWS)
            .render_to_writer(
                &mut bytes,
                Frame {
                    view_state: &self.view,
                    theme: &self.theme,
                    capability: &CapabilityProfile {
                        color: ColorTier::Monochrome,
                        glyph: GlyphTier::UnicodeSafe,
                        layout: LayoutTier::Regular,
                        alternate_screen: false,
                    },
                    input_buffer: &ComposerDraft::new(),
                    connection_label: "connected",
                    notice: None,
                    cols: COLS,
                    rows: ROWS,
                    cursor_visible: false,
                },
            )
            .unwrap();
        bytes
    }
}

#[test]
fn live_card_steps_two_glyph_phases_and_grows_whole_seconds_in_the_transcript() {
    let mut scene = Scene::new();
    scene.observe(action(1), 0);
    // The first sample paints phase 0 and zero observed seconds.
    assert!(scene.tick(0, true, false), "the first sample must lay out");
    let first = scene.card_row();
    assert!(first.contains(INTENT), "intent left the card: {first:?}");
    assert!(first.contains("⠋ running · 0s"), "{first:?}");

    // Re-sampling the same instant is a no-op: no churn, no repaint.
    assert!(!scene.tick(0, true, false), "an unchanged sample repainted");
    assert_eq!(scene.card_row(), first);

    // 500 ms later the discrete 2 Hz phase advanced, still 0 whole seconds.
    assert!(scene.tick(500, true, false), "the phase tick must repaint");
    let second = scene.card_row();
    assert!(second.contains("⠙ running · 0s"), "{second:?}");
    assert_ne!(
        chip_glyph(&first),
        chip_glyph(&second),
        "two distinct spinner phases must be visible"
    );

    // Within the same whole second the phase steps but the fact does not.
    assert!(
        scene.tick(1_000, true, false),
        "the phase tick must repaint"
    );
    assert!(
        scene.card_row().contains("⠹ running · 1s"),
        "{:?}",
        scene.card_row()
    );

    // Four honest client-observed seconds, still spinning.
    assert!(scene.tick(4_200, true, false));
    let fourth = scene.card_row();
    assert!(fourth.contains(" running · 4s"), "{fourth:?}");
    assert!(
        !fourth.contains('%'),
        "the card must never invent a progress percentage: {fourth:?}"
    );

    // The chip rides the card header: the marker/rail row of the ledger entry
    // is the same row, and the rail keeps its column-zero slot.
    let marker_row = scene
        .view
        .line_markers
        .iter()
        .position(|marker| *marker == Some('<'))
        .expect("the edit card keeps its kind marker");
    let rail = &scene.rows()[marker_row];
    assert!(
        rail.contains("running · 4s"),
        "chip left the card row: {rail:?}"
    );
    assert!(scene.view.line_rails[marker_row]);
}

#[test]
fn receipt_freezes_the_settled_duration_inside_the_card() {
    let mut scene = Scene::new();
    scene.observe(action(1), 100);
    assert!(scene.tick(4_300, true, false));
    assert!(scene.card_row().contains(" running · 4s"));

    // The receipt lands at 4.3 s: the observed interval freezes at 4.2 s.
    scene.observe(receipt(2), 4_300);
    assert!(
        scene.tick(4_300, true, false),
        "the receipt must replace the running card"
    );
    let settled = scene.card_row();
    assert!(settled.contains("✓ succeeded · 4s"), "{settled:?}");
    assert!(
        !settled.contains('⠋'),
        "a settled card still spins: {settled:?}"
    );

    // Twelve seconds later the frozen duration is unchanged and nothing
    // repaints: no clock advances once the receipt owns the fact.
    assert!(!scene.tick(16_300, true, false), "a settled card ticked");
    assert_eq!(scene.card_row(), settled);
    assert_eq!(
        scene.view.entries[0].receipt_id, None,
        "the fixture receipt carries no receipt id; the card must not invent one"
    );
    assert_eq!(scene.view.entries[0].status.as_deref(), Some("succeeded"));
}

#[test]
fn disconnected_link_freezes_the_card_instead_of_advancing_a_local_clock() {
    let mut scene = Scene::new();
    scene.observe(action(1), 0);
    assert!(scene.tick(4_000, true, false));
    assert!(scene.card_row().contains(" running · 4s"));

    // The transport drops: the reducer demotes the live observation, so the
    // card reverts to the static running word rather than inventing a clock.
    scene.reducer.set_connected(false);
    assert!(
        scene.tick(6_000, true, false),
        "dropping the observation must repaint the card"
    );
    let offline = scene.card_row();
    assert!(
        !offline.contains(" · "),
        "a dead link kept a duration: {offline:?}"
    );
    assert!(offline.contains(" running"), "{offline:?}");
    assert!(!scene.tick(9_000, true, false), "a frozen card ticked");
}

#[test]
fn reduced_motion_freezes_the_glyph_but_keeps_the_whole_second_fact() {
    let mut scene = Scene::new();
    scene.observe(action(1), 0);
    assert!(scene.tick(500, false, false));
    let zero = scene.card_row();
    assert!(zero.contains("◌ running · 0s"), "{zero:?}");

    // The glyph is frozen across a phase boundary; only the fact advances.
    assert!(!scene.tick(900, false, false), "a frozen glyph repainted");
    assert_eq!(scene.card_row(), zero);
    assert!(
        scene.tick(4_200, false, false),
        "the second boundary repaints"
    );
    let four = scene.card_row();
    assert!(four.contains("◌ running · 4s"), "{four:?}");
    assert_eq!(chip_glyph(&zero), chip_glyph(&four));

    scene.observe(receipt(2), 5_300);
    assert!(scene.tick(7_000, false, false));
    assert!(
        scene.card_row().contains("✓ succeeded · 5s"),
        "{:?}",
        scene.card_row()
    );
}

#[test]
fn deterministic_mode_paints_no_timing_and_two_clocks_are_byte_identical() {
    let capture = |action_ms: u64, receipt_ms: u64, sample_ms: u64| {
        let mut scene = Scene::new();
        scene.observe(action(1), action_ms);
        assert!(
            !scene.tick(sample_ms, true, true),
            "deterministic mode must not lay out a timed card"
        );
        let running_row = scene.card_row();
        assert!(
            running_row.starts_with(INTENT),
            "the card row lost its intent: {running_row:?}"
        );
        assert!(
            running_row.trim_end().ends_with("◌ running"),
            "the card row lost its frozen status chip: {running_row:?}"
        );
        assert!(
            !running_row.contains(" · "),
            "deterministic kept a clock: {running_row:?}"
        );
        let running = scene.paint();
        scene.observe(receipt(2), receipt_ms);
        assert!(!scene.tick(receipt_ms + 5_000, true, true));
        let settled_row = scene.card_row();
        assert!(settled_row.contains("✓ succeeded"), "{settled_row:?}");
        assert!(!settled_row.contains(" · "), "{settled_row:?}");
        (running, scene.paint())
    };
    let (running_a, settled_a) = capture(0, 4_200, 200);
    let (running_b, settled_b) = capture(2_200, 9_500, 7_400);
    assert_eq!(running_a, running_b, "deterministic running frames differ");
    assert_eq!(settled_a, settled_b, "deterministic settled frames differ");
    let text = String::from_utf8_lossy(&running_a);
    assert!(
        !text.contains('⠋'),
        "a spinner phase reached deterministic output"
    );
}

/// The chip glyph of the row: the character immediately before ` running`.
fn chip_glyph(row: &str) -> char {
    let index = row
        .find(" running")
        .expect("the row carries a running chip");
    row[..index].chars().last().unwrap_or(' ')
}

// ───────────────────── layer 2: real binary in a PTY ───────────────────────

const DEADLINE: Duration = Duration::from_secs(10);
const SESSION: &str = "w29-live";

type Socket = WebSocketStream<TcpStream>;

async fn send(socket: &mut Socket, message: Value) {
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

async fn request(socket: &mut Socket, method: &str) -> Value {
    let message = timeout(DEADLINE, socket.next())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {method}"))
        .expect("fixture disconnected")
        .unwrap();
    let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    assert_eq!(request["method"], method);
    request
}

struct Tui {
    child: Child,
    master: File,
    bytes: Vec<u8>,
    _home: tempfile::TempDir,
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Tui {
    fn spawn(endpoint: &str, deterministic: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (mut master, mut slave) = (-1, -1);
        let size = libc::winsize {
            ws_row: ROWS,
            ws_col: COLS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty receives writable descriptors and a valid window size.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &size,
                )
            },
            0
        );
        // SAFETY: successful openpty transfers ownership of both descriptors.
        let (master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        for fd in [&master, &slave] {
            // SAFETY: these descriptors are open and owned until process setup completes.
            assert_eq!(
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
                0
            );
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_kepik-tui"));
        command
            .env_clear()
            .env("HOME", home.path())
            .env("KEPIK_HOME", home.path())
            .env("KEPIK_DAEMON_ENDPOINT", endpoint)
            .env("LC_ALL", "C.UTF-8")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env(
                "KEPIK_TUI_DETERMINISTIC",
                if deterministic { "1" } else { "0" },
            )
            .env("KEPIK_TUI_REDUCED_MOTION", "0")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        // SAFETY: the pre-exec callback uses only async-signal-safe libc calls.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Self {
            child: command.spawn().unwrap(),
            master,
            bytes: Vec::new(),
            _home: home,
        }
    }

    fn read_until(&mut self, duration: Duration, seen: impl Fn(&str) -> bool) -> bool {
        let end = Instant::now() + duration;
        let mut replied = false;
        while Instant::now() < end {
            if seen(&String::from_utf8_lossy(&self.bytes)) {
                return true;
            }
            let mut descriptor = libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: descriptor identifies the open PTY master.
            if unsafe { libc::poll(&mut descriptor, 1, 20) } <= 0 {
                continue;
            }
            let mut chunk = [0; 8192];
            let n = self.master.read(&mut chunk).expect("read PTY");
            assert!(n > 0, "TUI closed before capture completed");
            self.bytes.extend_from_slice(&chunk[..n]);
            if !replied && self.bytes.windows(4).any(|bytes| bytes == b"\x1b[?u") {
                self.master.write_all(b"\x1b[?62c").unwrap();
                replied = true;
            }
        }
        seen(&String::from_utf8_lossy(&self.bytes))
    }

    /// Read everything the terminal paints for `duration`, feeding each new
    /// byte burst into `screen` and letting `observe` snapshot it.
    fn pump(&mut self, duration: Duration, screen: &mut Screen, mut observe: impl FnMut(&Screen)) {
        let end = Instant::now() + duration;
        let mut fed = self.bytes.len();
        while Instant::now() < end {
            let mut descriptor = libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: descriptor identifies the open PTY master.
            if unsafe { libc::poll(&mut descriptor, 1, 20) } <= 0 {
                continue;
            }
            let mut chunk = [0; 8192];
            let n = self.master.read(&mut chunk).expect("read PTY");
            assert!(n > 0, "TUI closed before capture completed");
            self.bytes.extend_from_slice(&chunk[..n]);
            screen.feed(&String::from_utf8_lossy(&self.bytes[fed..]));
            fed = self.bytes.len();
            observe(screen);
        }
    }
}

/// Minimal terminal model: cursor moves, SGR/other CSI skipped, printable
/// text written at the cursor. Enough to reconstruct the card row from the
/// renderer's changed-cell diff.
struct Screen {
    cols: usize,
    rows: usize,
    cells: Vec<Vec<char>>,
    cursor: (usize, usize),
}

impl Screen {
    fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            cells: vec![vec![' '; cols]; rows],
            cursor: (0, 0),
        }
    }

    fn feed(&mut self, text: &str) {
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '\x1b' {
                match ch {
                    '\r' => self.cursor.0 = 0,
                    '\n' => {
                        self.cursor.1 = (self.cursor.1 + 1).min(self.rows.saturating_sub(1));
                    }
                    ch if ch.is_control() => {}
                    ch => {
                        let width = UnicodeWidthChar::width(ch).unwrap_or(1).max(1);
                        if self.cursor.1 < self.rows && self.cursor.0 < self.cols {
                            self.cells[self.cursor.1][self.cursor.0] = ch;
                            for offset in 1..width {
                                if self.cursor.0 + offset < self.cols {
                                    self.cells[self.cursor.1][self.cursor.0 + offset] = ' ';
                                }
                            }
                        }
                        self.cursor.0 = (self.cursor.0 + width).min(self.cols.saturating_sub(1));
                    }
                }
                continue;
            }
            match chars.next() {
                Some('[') => {
                    let mut body = String::new();
                    for next in chars.by_ref() {
                        body.push(next);
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                    let Some(final_byte) = body.chars().last() else {
                        continue;
                    };
                    let params = &body[..body.len().saturating_sub(1)];
                    match final_byte {
                        'H' => {
                            let mut parts = params.split(';');
                            let row = parts.next().and_then(|v| v.parse::<usize>().ok());
                            let col = parts.next().and_then(|v| v.parse::<usize>().ok());
                            if let (Some(row), Some(col)) = (row, col) {
                                self.cursor = (
                                    col.saturating_sub(1).min(self.cols.saturating_sub(1)),
                                    row.saturating_sub(1).min(self.rows.saturating_sub(1)),
                                );
                            }
                        }
                        'J' if params == "2" => {
                            for row in &mut self.cells {
                                row.fill(' ');
                            }
                        }
                        _ => {}
                    }
                }
                Some(']') => {
                    // OSC: skip to BEL or ST.
                    let mut previous = '\0';
                    for next in chars.by_ref() {
                        if next == '\x07' || (previous == '\x1b' && next == '\\') {
                            break;
                        }
                        previous = next;
                    }
                }
                _ => {}
            }
        }
    }

    fn row_text(&self, row: usize) -> String {
        self.cells[row]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    /// The card row: the transcript row carrying the tool's intent label.
    fn card_row(&self) -> Option<String> {
        (0..self.rows)
            .map(|row| self.row_text(row))
            .find(|row| row.contains("fixture-target.txt"))
    }
}

/// `(glyph, seconds)` of the row's running chip, when the row has one.
fn running_chip(row: &str) -> Option<(char, Option<u64>)> {
    chip(row, " running")
}

/// `(glyph, seconds)` of the row's settled success chip, when it has one.
fn settled_chip(row: &str) -> Option<(char, Option<u64>)> {
    chip(row, " succeeded")
}

fn chip(row: &str, word: &str) -> Option<(char, Option<u64>)> {
    let index = row.find(word)?;
    let glyph = row[..index].chars().last()?;
    let rest = &row[index + word.len()..];
    let seconds = rest.find("· ").and_then(|start| {
        let digits = &rest[start + "· ".len()..];
        let end = digits.find('s')?;
        digits[..end].trim().parse::<u64>().ok()
    });
    Some((glyph, seconds))
}

async fn boot(deterministic: bool) -> (Tui, Socket) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut tui = Tui::spawn(
        &format!("ws://{}", listener.local_addr().unwrap()),
        deterministic,
    );
    assert!(
        tui.read_until(DEADLINE, |text| text.contains("\x1b[?62c")
            || text.contains("\x1b[?1006h")),
        "no terminal startup: {:?}",
        String::from_utf8_lossy(&tui.bytes)
    );
    let (stream, _) = timeout(DEADLINE, listener.accept()).await.unwrap().unwrap();
    let mut socket = timeout(DEADLINE, accept_async(stream))
        .await
        .unwrap()
        .unwrap();
    for (method, result) in [
        ("version", json!({"features": ["steer.v1"]})),
        ("sessions", json!({"sessions": []})),
        ("new", json!({"attached": SESSION})),
        (
            "attach",
            json!({"attached": SESSION, "running": false, "view_only": false}),
        ),
        ("history", json!({"total": 0, "events": []})),
    ] {
        let rpc = request(&mut socket, method).await;
        send(
            &mut socket,
            json!({"req_id": rpc["req_id"], "id": rpc["req_id"], "result": result}),
        )
        .await;
    }
    assert!(
        tui.read_until(DEADLINE, |text| text.contains("idle")),
        "no idle frame"
    );
    tui.bytes.clear();
    (tui, socket)
}

fn live_frame(event_n: u64, event: &str, payload: Value) -> Value {
    let mut frame = json!({
        "session": SESSION,
        "event": event,
        "event_id": format!("e_{SESSION}_{event_n}"),
        "event_n": event_n,
        "wire_revision": 1,
    });
    if let (Some(object), Value::Object(fields)) = (frame.as_object_mut(), payload) {
        for (key, value) in fields {
            object.insert(key, value);
        }
    }
    frame
}

#[tokio::test]
async fn live_pty_card_spins_grows_seconds_and_freezes_on_the_receipt() {
    let (mut tui, mut socket) = boot(false).await;
    let mut screen = Screen::new(COLS as usize, ROWS as usize);

    send(&mut socket, live_frame(1, "turn_start", json!({}))).await;
    send(
        &mut socket,
        live_frame(
            2,
            "tool",
            json!({"call_id": CALL_ID, "tool": "edit",
                "arguments": {"path": "fixture-target.txt"}}),
        ),
    )
    .await;

    // The receipt is deliberately delayed: the card must tick on its own.
    let mut glyphs = std::collections::BTreeSet::new();
    let mut seconds = std::collections::BTreeSet::new();
    tui.pump(Duration::from_millis(1_800), &mut screen, |screen| {
        if let Some((glyph, value)) = screen.card_row().as_deref().and_then(running_chip) {
            glyphs.insert(glyph);
            if let Some(value) = value {
                seconds.insert(value);
            }
        }
    });
    assert!(
        glyphs.len() >= 2,
        "the live card never stepped its spinner glyph: {glyphs:?}"
    );
    assert!(
        seconds.len() >= 2,
        "the live card never grew its whole seconds: {seconds:?}"
    );
    assert!(
        seconds.iter().any(|value| *value >= 1),
        "the live card never reached one honest second: {seconds:?}"
    );

    // The receipt lands: the spinner stops and the duration freezes.
    send(
        &mut socket,
        live_frame(
            3,
            "result",
            json!({"call_id": CALL_ID, "status": "succeeded", "executed": true,
                "text": "edited fixture-target.txt"}),
        ),
    )
    .await;
    let mut settled = std::collections::BTreeSet::new();
    tui.pump(Duration::from_millis(1_200), &mut screen, |screen| {
        let row = screen.card_row();
        if let Some((glyph, value)) = row.as_deref().and_then(settled_chip) {
            settled.insert((glyph, value));
            assert!(
                row.as_deref().and_then(running_chip).is_none(),
                "a settled card kept a running chip: {row:?}"
            );
        }
    });
    assert_eq!(
        settled.len(),
        1,
        "the settled card must paint exactly one frozen state: {settled:?}"
    );
    let (glyph, value) = settled.into_iter().next().unwrap();
    assert_eq!(glyph, '✓', "the settled card wears the success glyph");
    assert!(
        value.is_some(),
        "the settled card must keep the observed duration"
    );
}

#[tokio::test]
async fn deterministic_pty_card_paints_a_static_glyph_and_no_seconds() {
    let (mut tui, mut socket) = boot(true).await;
    let mut screen = Screen::new(COLS as usize, ROWS as usize);

    send(&mut socket, live_frame(1, "turn_start", json!({}))).await;
    send(
        &mut socket,
        live_frame(
            2,
            "tool",
            json!({"call_id": CALL_ID, "tool": "edit",
                "arguments": {"path": "fixture-target.txt"}}),
        ),
    )
    .await;

    let mut states = std::collections::BTreeSet::new();
    let mut rows = std::collections::BTreeSet::new();
    tui.pump(Duration::from_millis(1_200), &mut screen, |screen| {
        if let Some(row) = screen.card_row() {
            if let Some(state) = running_chip(&row) {
                states.insert(state);
                rows.insert(row);
            }
        }
    });
    assert_eq!(
        states,
        [('◌', None)].into_iter().collect(),
        "deterministic mode must paint the frozen glyph and no clock"
    );
    for row in &rows {
        assert!(
            !row.contains(" · "),
            "a clock reached deterministic output: {row:?}"
        );
    }

    send(
        &mut socket,
        live_frame(
            3,
            "result",
            json!({"call_id": CALL_ID, "status": "succeeded", "executed": true,
                "text": "edited fixture-target.txt"}),
        ),
    )
    .await;
    let mut settled = std::collections::BTreeSet::new();
    tui.pump(Duration::from_millis(900), &mut screen, |screen| {
        if let Some(row) = screen.card_row() {
            if let Some(state) = settled_chip(&row) {
                settled.insert(state);
            }
        }
    });
    assert_eq!(
        settled,
        [('✓', None)].into_iter().collect(),
        "deterministic settled cards carry no duration"
    );
}
