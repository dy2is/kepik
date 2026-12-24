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

const DEADLINE: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_millis(900);
const SESSION: &str = "calm-motion";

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
    fn spawn(endpoint: &str, deterministic: bool, reduced: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (mut master, mut slave) = (-1, -1);
        let size = libc::winsize {
            ws_row: 30,
            ws_col: 100,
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
            .env("KEPIK_TUI_REDUCED_MOTION", if reduced { "1" } else { "0" })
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
}

async fn boot(deterministic: bool, reduced: bool) -> (Tui, Socket) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut tui = Tui::spawn(
        &format!("ws://{}", listener.local_addr().unwrap()),
        deterministic,
        reduced,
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

// Split at ANSI controls. Cursor moves carry the row; SGR changes immediately
// after a move describe the ensuing paint run.
fn row_runs(bytes: &[u8]) -> impl Iterator<Item = (usize, &str)> {
    let text = std::str::from_utf8(bytes).expect("complete PTY capture is UTF-8");
    let mut row = 0;
    text.split("\x1b[").map(move |run| {
        if let Some((y, rest)) = run.split_once(';') {
            if let (Ok(y), Some((x, body))) = (y.parse::<usize>(), rest.split_once('H')) {
                if x.parse::<usize>().is_ok() {
                    row = y;
                    return (row, body);
                }
            }
        }
        (row, run)
    })
}

#[tokio::test]
async fn expressive_gate_approaches_the_same_position_that_static_modes_paint_first() {
    let mut rows_by_mode = Vec::new();
    for (deterministic, reduced) in [(false, false), (true, false), (false, true)] {
        let (mut tui, mut socket) = boot(deterministic, reduced).await;
        send(&mut socket, json!({"event":"approve_request", "session": SESSION, "id":11, "desc":"fixture approval", "diff":null})).await;
        tui.read_until(SETTLE, |_| false);
        let mut rows = row_runs(&tui.bytes)
            .filter_map(|(row, run)| run.contains("APPROVAL").then_some(row))
            .collect::<Vec<_>>();
        rows.dedup();
        assert!(!rows.is_empty(), "approval title never painted");
        assert!(
            rows.windows(2).all(|pair| pair[1] < pair[0]),
            "gate moved away from target: {rows:?}"
        );
        rows_by_mode.push(rows);
        tui.master.write_all(b"n").unwrap();
        let deny = request(&mut socket, "approve").await;
        assert_eq!(deny["id"], 11);
        assert_eq!(deny["allow"], false);
    }
    let [live, deterministic, reduced] = rows_by_mode.as_slice() else {
        unreachable!()
    };
    let target = *live.last().unwrap();
    assert_eq!(
        live[0],
        target + 2,
        "live gate must begin two rows from the target"
    );
    assert_eq!(
        deterministic,
        &[target],
        "deterministic mode must snap on the first frame"
    );
    assert_eq!(
        reduced,
        &[target],
        "reduced motion must snap on the first frame"
    );
}

#[tokio::test]
async fn clean_completion_pop_in_settles_without_a_second_color_transition() {
    let (mut tui, mut socket) = boot(false, false).await;
    send(
        &mut socket,
        json!({"event":"turn_start", "session": SESSION}),
    )
    .await;
    send(
        &mut socket,
        json!({"event":"turn_end", "session": SESSION, "status":"done", "stop_reason":"done"}),
    )
    .await;
    tui.read_until(SETTLE, |_| false);
    let text = String::from_utf8_lossy(&tui.bytes);
    assert!(text.contains("STOP done"), "no clean toast");

    // The clean turn paints the settled inverse band and NEVER the success
    // wash. The wash color is computed here independently of the crate, so a
    // reintroduced celebratory pulse would be caught even if it used a
    // different LUT.
    let theme = kepik_tui::Theme::load();
    let (
        crossterm::style::Color::Rgb { r, g, b },
        crossterm::style::Color::Rgb {
            r: ir,
            g: ig,
            b: ib,
        },
    ) = (theme.success, theme.inverse_surface)
    else {
        panic!("the stock palette is truecolor")
    };
    let mix = |a: u8, b: u8| ((u16::from(a) * 16 + u16::from(b) * 84) / 100) as u8;
    let wash = format!("48;2;{};{};{}m", mix(r, ir), mix(g, ig), mix(b, ib));
    let settled = format!("48;2;{ir};{ig};{ib}m");
    assert!(
        text.contains(&settled),
        "the toast never painted the settled inverse band"
    );
    assert!(
        !text.contains(&wash),
        "a celebratory success wash reached a clean completion"
    );

    // The final captured frame still contains the settled inverse band; the
    // no-wash assertion above ensures it never transitions into celebration.

    // Let the transient band expire without clearing the projected stop fact.
    tui.read_until(Duration::from_secs(4), |_| false);
    tui.bytes.clear();
    tui.master.write_all(b"/info\r").unwrap();
    assert!(
        tui.read_until(DEADLINE, |text| text.contains("STOP done")),
        "Info lost the durable STOP badge"
    );
}
