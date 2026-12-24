//! w28-tui-chrome-stall — lane regression suite for the calm stall cue, the
//! approval-timeout caption, and the Info-tab deadline fact.
//!
//! These are REAL binary + PTY regressions: the `kepik-tui` binary is spawned
//! against a scripted WebSocket daemon, and every assertion is read off the
//! captured terminal bytes at a pinned size. The suite pins the visual rules
//! the earlier waves established and this lane must not undo:
//!
//! * the status lane paints TEXT ONLY — no tonal fill (background) and no
//!   bottom corner glyphs on the status row, at 40/80/120 columns;
//! * the stall escalation is a calm label ("no updates"), never a progress
//!   percentage and never a failure claim;
//! * deterministic capture stays byte-stable: no wall-clock fact (stall,
//!   elapsed) and no approval-deadline caption can drift into a snapshot;
//! * the approval island never invents a deadline the daemon did not report,
//!   and it stays inside its frame at every pinned width;
//! * the Info tab names the approval deadline as a read-only fact and shows
//!   `–` when the daemon has not reported one.
//!
//! The presence path of the deadline caption needs a daemon-reported value the
//! wire does not carry yet, so it is covered by the in-crate unit tests in
//! `gate_modal.rs`; here the honest end-to-end claim is that no caption is
//! invented. See `docs/LANE-STATUS.md` for the exact wiring request.

#![cfg(unix)]

use futures_util::{SinkExt, StreamExt};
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
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// No daemon frame for this long reads as stalled (mirrors `wait.rs`).
const STALL_THRESHOLD: Duration = Duration::from_secs(10);
const DEADLINE: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_millis(1200);
const SESSION: &str = "w28-stall";

type Socket = WebSocketStream<TcpStream>;

// ── Terminal capture ─────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Cell {
    text: String,
    /// The active background, `None` for the terminal default. A `Some` here
    /// on the status row means a tonal fill was painted behind the facts.
    background: Option<String>,
}

impl Cell {
    fn blank() -> Self {
        Self {
            text: " ".to_owned(),
            background: None,
        }
    }
}

/// A cursor-addressed screen that keeps the ACTIVE BACKGROUND per cell, so the
/// "no fill behind the status lane" rule is checked on the wire instead of in
/// a comment.
struct Screen {
    cells: Vec<Vec<Cell>>,
    row: usize,
    col: usize,
    background: Option<String>,
}

impl Screen {
    fn new(cols: usize, rows: usize) -> Self {
        Self {
            cells: vec![vec![Cell::blank(); cols]; rows],
            row: 0,
            col: 0,
            background: None,
        }
    }

    fn apply(&mut self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes).into_owned();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            if let Some(csi) = rest.strip_prefix("\u{1b}[") {
                let Some(end) =
                    csi.find(|character: char| ('\u{40}'..='\u{7e}').contains(&character))
                else {
                    // A chunk boundary can split a sequence; the next render
                    // repaints the same cells, so the torn tail is dropped.
                    break;
                };
                let parameters = &csi[..end];
                match csi.as_bytes()[end] {
                    b'H' => {
                        // A cursor move always carries `row;col`; any other
                        // spelling leaves the cursor where it was.
                        if let Some((row, col)) = parameters.split_once(';') {
                            if let (Ok(row), Ok(col)) = (row.parse::<usize>(), col.parse::<usize>())
                            {
                                self.row = row.saturating_sub(1);
                                self.col = col.saturating_sub(1);
                            }
                        }
                    }
                    b'J' if parameters == "2" => {
                        for row in &mut self.cells {
                            row.fill(Cell::blank());
                        }
                    }
                    b'm' => self.sgr(parameters),
                    _ => {}
                }
                rest = &csi[end + 1..];
            } else if let Some(tail) = rest.strip_prefix('\u{1b}') {
                // A private/OSC/reply sequence this suite does not model.
                let skip = tail
                    .find(|character: char| character.is_ascii_alphabetic() || character == '\\')
                    .map_or(tail.len(), |index| index + 1);
                rest = &tail[skip..];
            } else {
                let end = rest.find('\u{1b}').unwrap_or(rest.len());
                for grapheme in UnicodeSegmentation::graphemes(&rest[..end], true) {
                    if self.row >= self.cells.len() || self.col >= self.cells[self.row].len() {
                        continue;
                    }
                    let width = grapheme.width().max(1);
                    self.cells[self.row][self.col] = Cell {
                        text: grapheme.to_owned(),
                        background: self.background.clone(),
                    };
                    for offset in 1..width {
                        if self.col + offset < self.cells[self.row].len() {
                            self.cells[self.row][self.col + offset] = Cell {
                                text: String::new(),
                                background: self.background.clone(),
                            };
                        }
                    }
                    self.col += width;
                }
                rest = &rest[end..];
            }
        }
    }

    /// Track the active background. Only the background matters here: the lane
    /// rules this suite pins are "no fill" and "no corner glyphs". Extended
    /// color parameters (`38;2;r;g;b`, `48;5;n`) are consumed with their
    /// sub-parameters, so a channel value can never be mistaken for a code.
    fn sgr(&mut self, parameters: &str) {
        let params: Vec<&str> = parameters.split(';').collect();
        let mut index = 0;
        while index < params.len() {
            let Ok(code) = params[index].parse::<u16>() else {
                index += 1;
                continue;
            };
            match code {
                0 | 49 => {
                    self.background = None;
                    index += 1;
                }
                40..=47 | 100..=107 => {
                    self.background = Some(code.to_string());
                    index += 1;
                }
                38 | 48 => {
                    // `38;5;n` / `38;2;r;g;b` (and the background forms).
                    let extended = params.get(index + 1).and_then(|p| p.parse::<u16>().ok());
                    let consumed = match extended {
                        Some(5) => 3,
                        Some(2) => 5,
                        _ => 2,
                    };
                    if code == 48 {
                        self.background =
                            Some(params[index..(index + consumed).min(params.len())].join(";"));
                    }
                    index += consumed;
                }
                _ => index += 1,
            }
        }
    }

    fn row_text(&self, index: usize) -> String {
        self.cells[index]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect()
    }

    fn rows(&self) -> usize {
        self.cells.len()
    }

    /// The status lane is the last painted row that carries facts.
    fn status_row(&self) -> usize {
        self.rows() - 1
    }

    fn find_row(&self, needle: &str) -> Option<usize> {
        (0..self.rows()).find(|index| self.row_text(*index).contains(needle))
    }
}

// ── TUI process fixture ──────────────────────────────────────────────────────

struct Tui {
    child: Child,
    master: File,
    bytes: Vec<u8>,
    keyboard_reply_sent: bool,
    _home: tempfile::TempDir,
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Tui {
    fn spawn(endpoint: &str, cols: u16, rows: u16, deterministic: bool, ascii: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (mut master, mut slave) = (-1, -1);
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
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
            // SAFETY: these descriptors are open and owned until setup completes.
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
            .env("KEPIK_TUI_ASCII", if ascii { "1" } else { "0" })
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
            keyboard_reply_sent: false,
            _home: home,
        }
    }

    /// Read the PTY until `seen` holds or `duration` elapses. Answers the
    /// keyboard-capability query the TUI sends at startup.
    fn read_until(&mut self, duration: Duration, seen: impl Fn(&str) -> bool) -> bool {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            if seen(&String::from_utf8_lossy(&self.bytes)) {
                return true;
            }
            let mut descriptor = libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: the descriptor identifies the open PTY master.
            if unsafe { libc::poll(&mut descriptor, 1, 20) } <= 0 {
                continue;
            }
            let mut chunk = [0; 8192];
            let n = self.master.read(&mut chunk).expect("read PTY");
            assert!(n > 0, "TUI closed before the capture completed");
            self.bytes.extend_from_slice(&chunk[..n]);
            if !self.keyboard_reply_sent && self.bytes.windows(4).any(|bytes| bytes == b"\x1b[?u") {
                self.master.write_all(b"\x1b[?62c").unwrap();
                self.keyboard_reply_sent = true;
            }
        }
        seen(&String::from_utf8_lossy(&self.bytes))
    }

    /// Drain the PTY for a fixed window, updating the capture.
    fn drain_for(&mut self, duration: Duration) {
        self.read_until(duration, |_| false);
    }

    fn screen(&self, cols: usize, rows: usize) -> Screen {
        let mut screen = Screen::new(cols, rows);
        screen.apply(&self.bytes);
        screen
    }

    fn clear(&mut self) {
        self.bytes.clear();
    }
}

// ── Scripted daemon ──────────────────────────────────────────────────────────

async fn send(socket: &mut Socket, message: Value) {
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

async fn expect_request(socket: &mut Socket, method: &str) -> Value {
    let message = timeout(DEADLINE, socket.next())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {method}"))
        .expect("fixture disconnected")
        .unwrap();
    let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    assert_eq!(request["method"], method);
    request
}

/// Accept one client and complete the startup RPC flow, then hand the socket
/// back so the test can push live events. Returns a task that keeps serving
/// (and records unexpected methods) until the TUI exits.
async fn serve_once(listener: &TcpListener) -> Socket {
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
            json!({
                "attached": SESSION,
                "running": false,
                "view_only": false,
                "pending_gates": [],
                "queue": [],
            }),
        ),
        ("history", json!({"total": 0, "events": []})),
    ] {
        let request = expect_request(&mut socket, method).await;
        send(
            &mut socket,
            json!({"req_id": request["req_id"], "id": request["req_id"], "result": result}),
        )
        .await;
    }
    socket
}

/// Boot the binary against a scripted daemon and wait for the first idle frame.
async fn boot(
    cols: u16,
    rows: u16,
    deterministic: bool,
    ascii: bool,
) -> (Tui, Socket, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut tui = Tui::spawn(
        &format!("ws://{}", listener.local_addr().unwrap()),
        cols,
        rows,
        deterministic,
        ascii,
    );
    assert!(
        tui.read_until(DEADLINE, |text| text.contains("\x1b[?62c")
            || text.contains("\x1b[?1006h")),
        "no terminal startup: {:?}",
        String::from_utf8_lossy(&tui.bytes)
    );
    let socket = serve_once(&listener).await;
    assert!(
        tui.read_until(DEADLINE, |text| text.contains("idle")),
        "no idle frame: {:?}",
        String::from_utf8_lossy(&tui.bytes)
    );
    (tui, socket, listener)
}

// ── Assertion helpers ────────────────────────────────────────────────────────

/// The status lane paints text only: no tonal fill behind any cell, and no
/// bottom corner glyph.
fn assert_status_lane_is_text_only(screen: &Screen, context: &str) {
    let row = screen.status_row();
    let text = screen.row_text(row);
    for (index, cell) in screen.cells[row].iter().enumerate() {
        assert!(
            cell.background.is_none(),
            "{context}: status row cell {index} carries a fill ({:?}) in {text:?}",
            cell.background
        );
    }
    for corner in ['└', '┘', '╰', '╯', '┗', '┛'] {
        assert!(
            !text.contains(corner),
            "{context}: status row kept the corner glyph {corner}: {text:?}"
        );
    }
}

// ── 1. The calm stall escalation ─────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stall_escalation_is_a_calm_word_without_a_fill_corners_or_percentage() {
    let (mut tui, mut socket, _listener) = boot(80, 24, false, false).await;
    // A live stream makes the TURN lane a live machine wait; after this frame
    // the daemon goes quiet for longer than the stall threshold.
    send(
        &mut socket,
        json!({"event": "text", "session": SESSION, "text": "working"}),
    )
    .await;
    assert!(
        tui.read_until(DEADLINE, |text| text.contains("generating")),
        "the live stream never reached the status lane: {:?}",
        String::from_utf8_lossy(&tui.bytes)
    );

    // No daemon frame for longer than the threshold: the client-observed stall
    // clock must surface as the calm escalation label. The extra margin covers
    // the 1Hz fact tick under a loaded machine.
    tui.read_until(STALL_THRESHOLD + Duration::from_secs(12), |text| {
        text.contains("no updates")
    });
    let screen = tui.screen(80, 24);
    let lane = screen.row_text(screen.status_row());
    assert!(
        lane.contains("no updates"),
        "the stall escalation never painted: {lane:?}"
    );
    assert!(
        lane.contains("generating"),
        "the escalation replaced the real wait class: {lane:?}"
    );
    // Honest and calm: a word, no invented progress figure, and the escalation
    // is not a failure claim.
    assert!(
        !lane.contains('%'),
        "the lane invented a percentage: {lane:?}"
    );
    for forbidden in ["error", "failed", "done", "complete"] {
        assert!(
            !lane.contains(forbidden),
            "the stall escalation claimed {forbidden}: {lane:?}"
        );
    }
    assert_status_lane_is_text_only(&screen, "80 columns with a live stall");
}

// ── 2. Deterministic capture carries no wall-clock fact ──────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deterministic_capture_omits_the_stall_cue_and_never_drifts() {
    let (mut tui, mut socket, _listener) = boot(80, 24, true, false).await;
    // Baseline from a clean capture: the delta below guarantees a repaint in
    // deterministic mode (identical cells alone would not schedule one).
    tui.clear();
    send(
        &mut socket,
        json!({"event": "text", "session": SESSION, "text": "working"}),
    )
    .await;
    assert!(
        tui.read_until(DEADLINE, |text| text.contains("generating")),
        "the deterministic lane never reached its live wait: {:?}",
        String::from_utf8_lossy(&tui.bytes)
    );
    // Hold past the stall threshold. A deterministic capture must not gain a
    // single byte from the passing wall clock.
    tui.drain_for(STALL_THRESHOLD + Duration::from_secs(2));
    let first = tui.bytes.clone();
    tui.drain_for(Duration::from_secs(2));
    assert_eq!(
        first, tui.bytes,
        "deterministic capture drifted as wall-clock time passed"
    );
    let screen = tui.screen(80, 24);
    let lane = screen.row_text(screen.status_row());
    assert!(
        !lane.contains("no updates"),
        "a time fact leaked into a deterministic capture: {lane:?}"
    );
    assert!(!lane.contains("wait "), "{lane:?}");
    assert!(
        lane.contains("generating"),
        "the deterministic lane lost its wait word: {lane:?}"
    );
    assert_status_lane_is_text_only(&screen, "deterministic capture");
}

// ── 3. Status-lane rules at every pinned width, ASCII included ───────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_lane_keeps_its_no_fill_no_corner_rules_at_40_80_and_120_columns() {
    for (cols, ascii) in [(40u16, false), (80, false), (120, false), (80, true)] {
        let (mut tui, _socket, _listener) = boot(cols, 24, true, ascii).await;
        tui.read_until(SETTLE, |_| false);
        let screen = tui.screen(cols as usize, 24);
        let lane = screen.row_text(screen.status_row());
        let context = format!("{cols} columns ascii={ascii}");
        assert!(
            lane.contains("idle"),
            "{context}: the idle state left the lane: {lane:?}"
        );
        assert!(
            lane.contains("ctx "),
            "{context}: the context fact left the lane: {lane:?}"
        );
        assert_status_lane_is_text_only(&screen, &context);
        if ascii {
            assert!(
                lane.is_ascii(),
                "{context}: the ASCII tier painted a non-ASCII lane: {lane:?}"
            );
            assert!(
                lane.contains("ctx -"),
                "{context}: the ASCII tier kept the typographic dash: {lane:?}"
            );
        }
        // A missing catalog window is unknown, never a fabricated percentage.
        assert!(
            !lane.contains('%'),
            "{context}: an unknown context window became a percentage: {lane:?}"
        );
    }
}

// ── 4. The approval island invents no deadline ───────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_island_never_invents_a_deadline_and_fits_every_width() {
    for cols in [40u16, 80, 120] {
        let (mut tui, mut socket, _listener) = boot(cols, 30, true, false).await;
        send(
            &mut socket,
            json!({
                "event": "approve_request",
                "session": SESSION,
                "id": 11,
                "desc": "write notes.txt",
                "diff": null,
            }),
        )
        .await;
        assert!(
            tui.read_until(DEADLINE, |text| text.contains("APPROVAL")),
            "{cols} columns: the approval island never painted: {:?}",
            String::from_utf8_lossy(&tui.bytes)
        );
        tui.read_until(SETTLE, |_| false);
        let screen = tui.screen(cols as usize, 30);
        let island: String = (0..screen.rows())
            .map(|row| screen.row_text(row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            island.contains("APPROVAL"),
            "{cols} columns: approval title missing"
        );
        assert!(
            island.contains("allow") && island.contains("deny"),
            "{cols} columns: the decision keys left the island"
        );
        // The wire carries no deadline, so no caption may be invented — and a
        // policy caption must never read as a countdown.
        for forbidden in ["Timeout policy", "remaining", "expires"] {
            assert!(
                !island.contains(forbidden),
                "{cols} columns: the island invented a deadline caption ({forbidden})"
            );
        }
        assert!(
            !island.contains('%'),
            "{cols} columns: the island invented a percentage"
        );
        // The island's own frame is legitimate; the STATUS lane still is not.
        assert_status_lane_is_text_only(&screen, &format!("{cols} columns with a gate"));
        // Nothing may be painted outside the frame: the parser drops any cell
        // written past the row width, so a full-width island row would lose
        // its last cell. Assert the island's right edge is a frame byte.
        assert!(
            island.contains('╮'),
            "{cols} columns: the island lost its frame corner"
        );
    }
}

// ── 5. The Info tab reports the deadline as a read-only fact ─────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn info_tab_shows_the_unreported_approval_deadline_as_a_dash() {
    let (mut tui, _socket, _listener) = boot(120, 30, true, false).await;
    tui.master.write_all(b"/info\r").unwrap();
    assert!(
        tui.read_until(DEADLINE, |text| text.contains("Approval timeout")),
        "the Info tab never showed the approval deadline row: {:?}",
        String::from_utf8_lossy(&tui.bytes)
    );
    tui.read_until(SETTLE, |_| false);
    let screen = tui.screen(120, 30);
    let row = screen
        .find_row("Approval timeout")
        .expect("the approval deadline row vanished");
    let text = screen.row_text(row);
    assert_eq!(
        text.split_once("Approval timeout")
            .unwrap()
            .1
            .trim_matches([' ', '│']),
        "–",
        "an unreported policy must read as a dash: {text:?}"
    );
}
