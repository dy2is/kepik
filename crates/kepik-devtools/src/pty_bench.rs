//! Measure three paint milestones of the pinned Kepik preview on a Linux PTY.
//!
//! One trial stands up a loopback HTTP fixture, starts `kepik-daemon` from an
//! operator-supplied bundle, waits for its readiness line, then drives
//! `kepik-tui` on a fresh 105x25 pseudoterminal: it waits for the first visible
//! frame, types the composer marker `λ`, submits it, and watches the fixture's
//! SSE stream paint. The three milestones are
//!
//! * `startup_to_visible` — process launch to the read that first carries both
//!   `Effects off` and the fixture model id;
//! * `input_to_painted` — the instant before the `λ` bytes are written to the
//!   master to the read that first carries them back;
//! * `first_stream_chunk_to_painted` — the instant before the fixture writes
//!   the first SSE delta to the read that first carries that delta.
//!
//! Every timestamp is `CLOCK_MONOTONIC` nanoseconds, taken at exactly the point
//! the Python tool took `time.monotonic_ns()`: after the read returns, before
//! the bytes are examined, and before the socket write for the stream start.
//! Durations are reported in milliseconds.
//!
//! What this tool explicitly does NOT establish:
//!
//! * **It is a regression signal, never a gate.** One run on one machine says
//!   nothing about statistical significance, nothing about other machines, and
//!   nothing about whether a difference is real. No threshold here can approve,
//!   waive, sign or promote anything.
//! * It does not establish visual correctness. A milestone fires when a byte
//!   sequence reaches the PTY, not when a human sees a correct frame; the
//!   capture digest compares bytes, not appearance.
//! * It does not establish that the preview is the published artifact. The
//!   SHA-256 pins identify bytes, not provenance.
//! * It does not measure the operator's terminal, the operator's home, or any
//!   live session. Every child runs with a cleared environment pointing at a
//!   disposable `/var/tmp` tree, and the daemon binds a reserved loopback port.
//!
//! Ported from `bench/kepik-k9-pty.py`. Differences from that tool, each with a
//! test below:
//!
//! * The fixture server is a single-threaded, bounded `TcpListener` loop pumped
//!   from the same event loop that reads the PTY, not a `http.server` thread.
//!   Responses are HTTP/1.1 with `Connection: close` and compact JSON bodies;
//!   error responses carry an empty body and the reason is recorded in the
//!   trial's fixture-refusal log instead of an HTML page.
//! * A non-numeric `Content-Length` is refused with 400 rather than raising an
//!   unhandled `ValueError` inside the handler.
//! * The fixture refuses connections past a fixed request bound; the Python
//!   server accepted them without limit.
//! * The captured PTY bytes are hashed per sample (`pty_output_sha256`) so two
//!   runs can be compared byte-for-byte. Python hashed only the binaries.
//! * `clean_exit_pty_restoration` counts samples whose termios restoration was
//!   verified by the full `tcgetattr` comparison (every `NCCS` `c_cc` slot,
//!   named and unnamed). It is computed from the per-sample flag, never assumed
//!   from `sample_count`. Because an unverified trial returns an error before it
//!   can reach the report, the two numbers are equal on every successful run —
//!   that equality IS the invariant that no unverified trial was reported, and
//!   it is stated here so the count is not mistaken for a varying measurement.
//! * The environment block records the tool version instead of a Python
//!   version, and reads affinity from `Cpus_allowed_list` rather than
//!   `sched_getaffinity` (same CPU set, no libc dependency).
//!
//! POSIX work uses `rustix` (openpt/grantpt/unlockpt/ptsname, termios, winsize,
//! read/write, kill). `rustix` 1.x has no `fork` and no `openpty`, so the pair
//! is assembled from `openpt` + `ptsname` and children are spawned through
//! `std::process::Command` with a `setsid` pre-exec hook — the same new-session
//! without a controlling terminal that `start_new_session=True` gave Python.
//! The `event` feature (poll/select) is not enabled for this crate, so the PTY
//! is drained by one blocking reader thread that timestamps each chunk at the
//! read and hands it to the event loop over a channel; milestone resolution is
//! therefore unchanged, and the fixture loop stays single-threaded.

use crate::support::{
    ascii_decimal, pretty_json, refuse_output_inside_repo, repo_root, sha256_file, sha256_hex,
    write_new_file, ExitCode, Subcommand, ToolError, ToolResult,
};
use rustix::fs::{fcntl_getfl, fcntl_setfl, OFlags};
use rustix::io::Errno;
use rustix::process::{kill_process, Pid, Signal};
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
use rustix::termios::{
    tcgetattr, tcsetwinsize, ControlModes, InputModes, LocalModes, OutputModes, Termios, Winsize,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// The pinned preview. These constants are the identity of the build this bench
// was written against; a different build is refused, not silently measured.
// ---------------------------------------------------------------------------

const PREVIEW_TREE: &str = "076f0f6692852634dad1bc3a05a4624cc0885aca";
const PINS: [(&str, &str); 2] = [
    (
        "kepik-daemon",
        "e3a14a13773f9a0785b630594e84946d0f17f50f60043780177132fa48ac5642",
    ),
    (
        "kepik-tui",
        "ec968486d9edbfe9fb8cf7106e135ea38ce4d386fa867ccece211e4b78bae3ba",
    ),
];

const COLS: u16 = 105;
const ROWS: u16 = 25;
const MODEL: &str = "k9-fixture";
const KEY: &str = "λ";
const FIRST: &str = "K9FirstDelta";
const LAST: &str = "K9TailDelta";

/// Total PTY capture bound. A runaway child is refused, not buffered forever.
const PTY_LIMIT: usize = 512 * 1024;
/// Daemon readiness output bound.
const READINESS_LIMIT: usize = 64 * 1024;
/// Largest completion request body the fixture accepts.
const REQUEST_LIMIT: usize = 128 * 1024;
/// Largest request head the fixture reads before refusing.
const HEADER_LIMIT: usize = 16 * 1024;
/// Connections served per trial. The Python server had no bound.
const MAX_REQUESTS: usize = 64;

const READY_BUDGET: Duration = Duration::from_secs(5);
const PAINT_BUDGET: Duration = Duration::from_secs(8);
const SOCKET_TIMEOUT: Duration = Duration::from_secs(2);
const SHUTDOWN_BUDGET: Duration = Duration::from_secs(3);
const KILL_BUDGET: Duration = Duration::from_secs(2);
/// Longest single wait in the paint loop, matching Python's 0.05 s select slice.
const POLL_SLICE: Duration = Duration::from_millis(50);

const READY_LINE: &[u8] = b"kepik-daemon effects posture: off\n";
const DA_QUERY: &[u8] = b"\x1b[c";
/// Primary DA only: exercise legacy keyboard encoding without paying for an
/// unanswered keyboard capability probe.
const DA_RESPONSE: &[u8] = b"\x1b[?1;2c";

const METRICS: [&str; 3] = [
    "startup_to_visible",
    "input_to_painted",
    "first_stream_chunk_to_painted",
];

/// Enter/leave pairs that must appear, in order, in every clean trial.
const MODE_TRANSITIONS: [(&str, &[u8], &[u8]); 4] = [
    ("alternate screen", b"\x1b[?1049h", b"\x1b[?1049l"),
    ("bracketed paste", b"\x1b[?2004h", b"\x1b[?2004l"),
    ("mouse reporting", b"\x1b[?1000h", b"\x1b[?1000l"),
    ("cursor visibility", b"\x1b[?25l", b"\x1b[?25h"),
];

const NOT_A_GATE: &str = "regression signal, not a gate: one run on one machine establishes no \
                          statistical significance, no visual correctness, and no approval";

// ---------------------------------------------------------------------------
// Small byte helpers. These are PTY-stream diagnostics, not shared primitives.
// ---------------------------------------------------------------------------

/// `CLOCK_MONOTONIC` nanoseconds — the clock `time.monotonic_ns()` read.
fn monotonic_ns() -> u128 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (now.tv_sec as u128) * 1_000_000_000 + (now.tv_nsec as u128)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

fn tail_bytes(bytes: &[u8], count: usize) -> &[u8] {
    &bytes[bytes.len().saturating_sub(count)..]
}

/// A Python-`repr`-shaped rendering, so a refusal quotes the exact bytes it saw
/// instead of lossily decoding a terminal stream that is not UTF-8.
fn escape_bytes(bytes: &[u8]) -> String {
    let mut out = String::from("b\"");
    for &byte in bytes {
        match byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(byte as char),
            _ => out.push_str(&format!("\\x{byte:02x}")),
        }
    }
    out.push('"');
    out
}

fn describe_tokens(tokens: &[&[u8]]) -> String {
    let parts: Vec<String> = tokens.iter().map(|token| escape_bytes(token)).collect();
    format!("[{}]", parts.join(", "))
}

fn io_error(error: Errno) -> io::Error {
    io::Error::from(error)
}

// ---------------------------------------------------------------------------
// The fixture provider: one bounded, single-threaded loopback HTTP loop.
// ---------------------------------------------------------------------------

fn sse(frame: &Value) -> Vec<u8> {
    let body = serde_json::to_string(frame).expect("a serde_json::Value always serializes");
    let mut out = b"data: ".to_vec();
    out.extend_from_slice(body.as_bytes());
    out.extend_from_slice(b"\n\n");
    out
}

fn models_body() -> Vec<u8> {
    serde_json::to_vec(&json!({"data": [{"id": MODEL}]}))
        .expect("a serde_json::Value always serializes")
}

fn first_frame() -> Vec<u8> {
    sse(&json!({"type": "response.output_text.delta", "delta": FIRST}))
}

fn tail_frames() -> Vec<u8> {
    let mut out = sse(&json!({"type": "response.output_text.delta", "delta": format!(" {LAST}")}));
    out.extend(sse(
        &json!({"type": "response.completed", "response": {"status": "completed"}}),
    ));
    out
}

fn response_head(status: u16, reason: &str, content_type: &str, length: usize) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\n\
         Content-Length: {length}\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

struct RequestHead {
    method: String,
    path: String,
    /// `None` when the header is absent; `Err` when it is not an ASCII decimal.
    content_length: Result<Option<usize>, String>,
    /// Body bytes that arrived in the same read as the head.
    leftover: Vec<u8>,
}

fn read_head(stream: &mut TcpStream) -> ToolResult<RequestHead> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let split = loop {
        if buffer.len() > HEADER_LIMIT {
            return Err(ToolError::new(
                "fixture request head exceeded the 16 KiB bound",
            ));
        }
        if let Some(index) = find_subslice(&buffer, b"\r\n\r\n") {
            break index;
        }
        let count = stream
            .read(&mut chunk)
            .map_err(|error| ToolError::at("cannot read the fixture request head", error))?;
        if count == 0 {
            return Err(ToolError::new(
                "fixture client closed before sending a complete request head",
            ));
        }
        buffer.extend_from_slice(&chunk[..count]);
    };
    let head = String::from_utf8_lossy(&buffer[..split]).into_owned();
    let leftover = buffer[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut fields = request_line.split(' ');
    let method = fields.next().unwrap_or_default().to_owned();
    let path = fields.next().unwrap_or_default().to_owned();
    if method.is_empty() || path.is_empty() {
        return Err(ToolError::at(
            "fixture request line",
            format!("malformed: {request_line:?}"),
        ));
    }
    let mut content_length = Ok(None);
    let mut seen_content_length = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            // Python's `headers.get` returns the FIRST matching value; a
            // duplicate never overrides it. Taking the LAST let a hostile
            // request hide a small body behind a large first value (e.g.
            // `Content-Length: 200000` then `Content-Length: 30`) and slip past
            // the 128 KiB bound that the oracle's first-value 413 enforced.
            if seen_content_length {
                continue;
            }
            seen_content_length = true;
            // The oracle parsed this with `int()`, which strips Unicode
            // White_Space — exactly Rust's `str::trim` — NOT Python
            // `str.strip()`'s wider set: `int("35\x1c")` raises. So `trim` is
            // correct here and `py_strip` would wrongly accept a C0-separator-
            // padded length the oracle refuses.
            let value = value.trim();
            content_length = match ascii_decimal(value) {
                Some(length) => Ok(Some(length as usize)),
                None => Err(format!("Content-Length {value:?} is not an ASCII decimal")),
            };
        }
    }
    Ok(RequestHead {
        method,
        path,
        content_length,
        leftover,
    })
}

fn read_body(stream: &mut TcpStream, leftover: Vec<u8>, length: usize) -> ToolResult<Vec<u8>> {
    let mut body = leftover;
    let mut chunk = [0u8; 8192];
    while body.len() < length {
        let count = stream
            .read(&mut chunk)
            .map_err(|error| ToolError::at("cannot read the fixture request body", error))?;
        if count == 0 {
            return Err(ToolError::at(
                "fixture request body",
                format!("client closed after {} of {length} bytes", body.len()),
            ));
        }
        body.extend_from_slice(&chunk[..count]);
    }
    body.truncate(length);
    Ok(body)
}

/// The completion request's semantic refusals, in the order Python applied them.
fn completion_refusal(body: &[u8]) -> Option<String> {
    let request: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(error) => return Some(format!("request body is not JSON: {error}")),
    };
    if request.get("model").and_then(Value::as_str) != Some(MODEL) {
        return Some(format!(
            "request model {:?} is not the fixture model {MODEL:?}",
            request.get("model")
        ));
    }
    let input = request.get("input").cloned().unwrap_or(Value::Null);
    let rendered = serde_json::to_string(&input).expect("a serde_json::Value always serializes");
    if !rendered.contains(KEY) {
        return Some(format!(
            "request input does not contain the composer marker {KEY:?}"
        ));
    }
    None
}

/// The loopback fixture. One accept loop, no worker threads, every bound explicit.
struct Fixture {
    listener: TcpListener,
    port: u16,
    /// Monotonic ns taken immediately before the first SSE delta is written.
    first_ns: Option<u128>,
    release_tail: bool,
    pending: Option<(TcpStream, Vec<u8>)>,
    served: usize,
    refusals: Vec<String>,
}

impl Fixture {
    fn bind() -> ToolResult<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| {
            ToolError::at("cannot bind the fixture provider to 127.0.0.1:0", error)
        })?;
        let port = listener
            .local_addr()
            .map_err(|error| ToolError::at("cannot read the fixture port", error))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|error| ToolError::at("cannot set the fixture listener nonblocking", error))?;
        Ok(Self {
            listener,
            port,
            first_ns: None,
            release_tail: false,
            pending: None,
            served: 0,
            refusals: Vec::new(),
        })
    }

    /// Serve whatever is ready. Called from the paint loop and the readiness
    /// loop, so the fixture never needs a thread of its own.
    fn pump(&mut self) -> ToolResult<()> {
        if self.release_tail {
            if let Some((mut stream, tail)) = self.pending.take() {
                if let Err(error) = stream.write_all(&tail).and_then(|()| stream.flush()) {
                    self.refusals
                        .push(format!("cannot write the fixture tail: {error}"));
                }
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
        loop {
            match self.listener.accept() {
                Ok((stream, _peer)) => {
                    if let Err(error) = self.serve(stream) {
                        self.refusals.push(error.0);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => {
                    return Err(ToolError::at(
                        "cannot accept on the fixture listener",
                        error,
                    ))
                }
            }
        }
    }

    fn serve(&mut self, mut stream: TcpStream) -> ToolResult<()> {
        stream
            .set_nonblocking(false)
            .map_err(|error| ToolError::at("fixture connection", error))?;
        stream
            .set_read_timeout(Some(SOCKET_TIMEOUT))
            .map_err(|error| ToolError::at("fixture connection", error))?;
        stream
            .set_write_timeout(Some(SOCKET_TIMEOUT))
            .map_err(|error| ToolError::at("fixture connection", error))?;
        if self.served >= MAX_REQUESTS {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(ToolError::at(
                "fixture request bound",
                format!(
                    "refusing connection {}: at most {MAX_REQUESTS} per trial",
                    self.served + 1
                ),
            ));
        }
        self.served += 1;
        let head = read_head(&mut stream)?;
        match (head.method.as_str(), head.path.as_str()) {
            ("GET", "/v1/models") => {
                let body = models_body();
                respond(&mut stream, 200, "OK", "application/json", &body)?;
            }
            ("POST", "/v1/responses") => {
                if self.first_ns.is_some() {
                    respond(&mut stream, 404, "Not Found", "text/plain", b"")?;
                    return Err(ToolError::new(
                        "fixture refused a second completion: only the first POST /v1/responses is served",
                    ));
                }
                let length = match head.content_length {
                    Ok(Some(length)) if length > 0 && length <= REQUEST_LIMIT => length,
                    Ok(_) => {
                        respond(&mut stream, 413, "Payload Too Large", "text/plain", b"")?;
                        return Err(ToolError::at(
                            "fixture request body",
                            "Content-Length must be greater than 0 and at most 128 KiB",
                        ));
                    }
                    Err(reason) => {
                        respond(&mut stream, 400, "Bad Request", "text/plain", b"")?;
                        return Err(ToolError::at("fixture request header", reason));
                    }
                };
                let body = read_body(&mut stream, head.leftover, length)?;
                if let Some(reason) = completion_refusal(&body) {
                    respond(&mut stream, 400, "Bad Request", "text/plain", b"")?;
                    return Err(ToolError::at("fixture completion request", reason));
                }
                let first = first_frame();
                let tail = tail_frames();
                let head_bytes =
                    response_head(200, "OK", "text/event-stream", first.len() + tail.len());
                // Headers go out first, exactly as `send_fixture_headers` did;
                // the milestone clock starts immediately before the delta
                // write, not after it — the consumer can observe the paint
                // before this loop is rescheduled.
                stream.write_all(&head_bytes).map_err(|error| {
                    ToolError::at("cannot write the fixture response head", error)
                })?;
                self.first_ns = Some(monotonic_ns());
                stream
                    .write_all(&first)
                    .and_then(|()| stream.flush())
                    .map_err(|error| {
                        ToolError::at("cannot write the first fixture delta", error)
                    })?;
                self.pending = Some((stream, tail));
                return Ok(());
            }
            ("GET" | "POST", _) => {
                respond(&mut stream, 404, "Not Found", "text/plain", b"")?;
                return Err(ToolError::at(
                    "fixture path",
                    format!("{} {} is not served", head.method, head.path),
                ));
            }
            _ => {
                respond(&mut stream, 501, "Not Implemented", "text/plain", b"")?;
                return Err(ToolError::at(
                    "fixture method",
                    format!("{} is not supported", head.method),
                ));
            }
        }
        let _ = stream.shutdown(Shutdown::Both);
        Ok(())
    }
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> ToolResult<()> {
    let head = response_head(status, reason, content_type, body.len());
    stream
        .write_all(&head)
        .and_then(|()| stream.write_all(body))
        .and_then(|()| stream.flush())
        .map_err(|error| ToolError::at("cannot write the fixture response", error))
}

// ---------------------------------------------------------------------------
// PTY setup and termios observation.
// ---------------------------------------------------------------------------

struct Pty {
    master: OwnedFd,
    slave: OwnedFd,
}

/// `openpty`, assembled from the primitives rustix actually exposes. The slave
/// is opened `O_NOCTTY` and the child calls `setsid`, so the preview can never
/// acquire the operator's controlling terminal.
fn open_pty() -> ToolResult<Pty> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)
        .map_err(|error| ToolError::at("cannot open a PTY master", io_error(error)))?;
    grantpt(&master).map_err(|error| ToolError::at("grantpt", io_error(error)))?;
    unlockpt(&master).map_err(|error| ToolError::at("unlockpt", io_error(error)))?;
    let name =
        ptsname(&master, Vec::new()).map_err(|error| ToolError::at("ptsname", io_error(error)))?;
    let slave = rustix::fs::open(
        &name,
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(|error| {
        ToolError::at(
            &format!("cannot open the PTY slave {}", name.to_string_lossy()),
            io_error(error),
        )
    })?;
    Ok(Pty { master, slave })
}

/// The observable termios state, compared in FULL exactly as Python's
/// `tcgetattr` tuple was. `rustix::termios::Termios` derives only `Clone`, so
/// restoration is compared field by field: the four mode words and both speeds
/// structurally, and the special codes through rustix's public `Debug`
/// rendering of `SpecialCodes`.
///
/// That rendering iterates EVERY `c_cc` slot (all `NCCS` of them) with a
/// per-byte injective encoding, and it is the ONLY public window onto the
/// unnamed slots: `SpecialCodeIndex` exposes just the 17 named codes. The
/// unnamed slots are genuinely kernel-observable — userspace `tcsetattr`
/// assigns them and the kernel stores and returns them. (An earlier comment
/// here claimed "the kernel never assigns them"; that is FALSE, proven by
/// `termios_state_compares_every_observable_field`, which plants `c_cc[17]` /
/// `c_cc[18]` and reads them back.) Comparing only the 17 named codes let a
/// child restore every named field yet leave an unnamed slot dirty and still
/// pass restoration — the defect this full comparison closes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TermiosState {
    input: InputModes,
    output: OutputModes,
    control: ControlModes,
    local: LocalModes,
    input_speed: u32,
    output_speed: u32,
    /// Lossless rendering of ALL `NCCS` `c_cc` slots, named and unnamed alike.
    special_codes: String,
}

impl TermiosState {
    fn of(termios: &Termios) -> Self {
        Self {
            input: termios.input_modes,
            output: termios.output_modes,
            control: termios.control_modes,
            local: termios.local_modes,
            input_speed: termios.input_speed(),
            output_speed: termios.output_speed(),
            special_codes: format!("{:?}", termios.special_codes),
        }
    }

    /// Both `ECHO` and `ICANON` set — the state a fresh PTY must start in.
    fn cooked(&self) -> bool {
        self.local.contains(LocalModes::ECHO | LocalModes::ICANON)
    }

    /// Neither `ECHO` nor `ICANON` set — the state the TUI must enter.
    fn raw(&self) -> bool {
        !self.local.intersects(LocalModes::ECHO | LocalModes::ICANON)
    }
}

fn pty_winsize() -> Winsize {
    Winsize {
        ws_row: ROWS,
        ws_col: COLS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Pin the window size and capture the starting termios. A PTY that does not
/// start canonical+echo is refused before any child is spawned.
fn configure_pty(slave: &OwnedFd) -> ToolResult<TermiosState> {
    tcsetwinsize(slave, pty_winsize())
        .map_err(|error| ToolError::at("cannot set the PTY window size", io_error(error)))?;
    let before = tcgetattr(slave)
        .map_err(|error| ToolError::at("cannot read the PTY termios", io_error(error)))?;
    let state = TermiosState::of(&before);
    if !state.cooked() {
        return Err(ToolError::new("PTY did not start in canonical+echo mode"));
    }
    Ok(state)
}

fn read_termios(slave: &OwnedFd) -> ToolResult<TermiosState> {
    let current = tcgetattr(slave)
        .map_err(|error| ToolError::at("cannot read the PTY termios", io_error(error)))?;
    Ok(TermiosState::of(&current))
}

/// Every mode transition must be present and ordered: the first enter precedes
/// the last leave. Returns one diagnosis per failing mode.
fn mode_transition_failures(seen: &[u8]) -> Vec<String> {
    let mut failures = Vec::new();
    for (mode, enter, leave) in MODE_TRANSITIONS {
        let entered = find_subslice(seen, enter);
        let left = rfind_subslice(seen, leave);
        match (entered, left) {
            (Some(start), Some(end)) if start < end => {}
            _ => failures.push(format!("missing or unordered {mode} transition")),
        }
    }
    failures
}

// ---------------------------------------------------------------------------
// Child processes.
// ---------------------------------------------------------------------------

/// Python's `child` contextmanager: SIGKILL and reap on every exit path.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn id(&self) -> Option<u32> {
        self.0.as_ref().map(Child::id)
    }

    fn stderr_mut(&mut self) -> ToolResult<&mut ChildStderr> {
        self.0
            .as_mut()
            .and_then(|child| child.stderr.as_mut())
            .ok_or_else(|| ToolError::new("the daemon was spawned without a stderr pipe"))
    }

    /// `None` while running; a signal death is reported as `-signal`, exactly
    /// as Python's `returncode` did.
    fn try_wait(&mut self) -> ToolResult<Option<i32>> {
        let Some(child) = self.0.as_mut() else {
            return Ok(None);
        };
        let status = child
            .try_wait()
            .map_err(|error| ToolError::at("cannot poll the child process", error))?;
        Ok(status.map(exit_code))
    }

    fn kill_and_reap(&mut self) {
        let Some(child) = self.0.as_mut() else {
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = child.kill();
        let deadline = Instant::now() + KILL_BUDGET;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| -status.signal().unwrap_or(0))
}

/// A new session without a controlling terminal: the preview uses the PTY
/// streams and cannot open the operator's `/dev/tty`.
fn new_session() -> io::Result<()> {
    rustix::process::setsid().map_err(io_error)?;
    Ok(())
}

fn base_command(exe: &Path, env: &[(String, String)], cwd: &Path) -> Command {
    let mut command = Command::new(exe);
    // The environment is replaced, never inherited: no operator PATH, no
    // operator KEPIK_API_KEY, no operator KEPIK_HOME reaches the preview.
    command
        .env_clear()
        .envs(
            env.iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        )
        .current_dir(cwd);
    command
}

fn spawn_on_pty(
    exe: &Path,
    env: &[(String, String)],
    cwd: &Path,
    slave: &OwnedFd,
) -> ToolResult<Child> {
    let mut command = base_command(exe, env, cwd);
    let stdin = rustix::io::dup(slave)
        .map_err(|error| ToolError::at("cannot dup the PTY slave for stdin", io_error(error)))?;
    let stdout = rustix::io::dup(slave)
        .map_err(|error| ToolError::at("cannot dup the PTY slave for stdout", io_error(error)))?;
    let stderr = rustix::io::dup(slave)
        .map_err(|error| ToolError::at("cannot dup the PTY slave for stderr", io_error(error)))?;
    command
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    // SAFETY: `setsid` is async-signal-safe and is the only call made between
    // fork and exec; the closure allocates nothing and touches no shared state.
    unsafe {
        command.pre_exec(new_session);
    }
    command
        .spawn()
        .map_err(|error| ToolError::at(&format!("cannot spawn {}", exe.display()), error))
}

fn spawn_daemon(exe: &Path, env: &[(String, String)], cwd: &Path) -> ToolResult<Child> {
    let mut command = base_command(exe, env, cwd);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: as in `spawn_on_pty` — one async-signal-safe syscall.
    unsafe {
        command.pre_exec(new_session);
    }
    command
        .spawn()
        .map_err(|error| ToolError::at(&format!("cannot spawn {}", exe.display()), error))
}

/// The daemon readiness scan, separated from the IO loop so its refusals are
/// testable without spawning a daemon. The line must appear in full: a partial
/// match is not readiness.
struct ReadinessScan {
    seen: Vec<u8>,
}

impl ReadinessScan {
    fn new() -> Self {
        Self { seen: Vec::new() }
    }

    fn ready(&self) -> bool {
        find_subslice(&self.seen, READY_LINE).is_some()
    }

    fn absorb(&mut self, chunk: &[u8]) -> ToolResult<()> {
        self.seen.extend_from_slice(chunk);
        if self.seen.len() >= READINESS_LIMIT {
            return Err(ToolError::new("daemon readiness output exceeded bound"));
        }
        Ok(())
    }

    fn timeout(&self) -> ToolError {
        ToolError::at(
            "daemon readiness timeout",
            escape_bytes(tail_bytes(&self.seen, 1000)),
        )
    }

    fn exited(&self) -> ToolError {
        ToolError::at(
            "daemon exited before readiness",
            escape_bytes(tail_bytes(&self.seen, 1000)),
        )
    }
}

/// Wait for the daemon's own readiness line. No connection is made to a process
/// that wins the loopback port reservation race.
fn daemon_ready(daemon: &mut ChildGuard, fixture: &mut Fixture) -> ToolResult<()> {
    let stderr = daemon.stderr_mut()?;
    let flags = fcntl_getfl(stderr.as_fd())
        .map_err(|error| ToolError::at("cannot read daemon stderr flags", io_error(error)))?;
    fcntl_setfl(stderr.as_fd(), flags | OFlags::NONBLOCK)
        .map_err(|error| ToolError::at("cannot set daemon stderr nonblocking", io_error(error)))?;
    let deadline = Instant::now() + READY_BUDGET;
    let mut scan = ReadinessScan::new();
    let mut buffer = [0u8; 4096];
    loop {
        fixture.pump()?;
        if scan.ready() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(scan.timeout());
        }
        match rustix::io::read(stderr.as_fd(), &mut buffer[..]) {
            Ok(0) => return Err(scan.exited()),
            Ok(count) => scan.absorb(&buffer[..count])?,
            Err(Errno::AGAIN) => std::thread::sleep(Duration::from_millis(1)),
            Err(Errno::INTR) => {}
            Err(error) => return Err(ToolError::at("cannot read daemon stderr", io_error(error))),
        }
    }
}

// ---------------------------------------------------------------------------
// The paint watcher. One implementation, driven either by a real PTY or by a
// scripted stream in the tests.
// ---------------------------------------------------------------------------

/// What the paint loop needs from its terminal: a monotonic clock, input
/// injection, timestamped output chunks, the child's exit state, the fixture's
/// stream timestamp, and the PTY's termios. The real terminal and the scripted
/// test terminal drive the *same* phase sequence.
trait PaintTerminal {
    fn now_ns(&self) -> u128;
    /// Write operator input, returning the monotonic ns the write started at.
    fn inject(&mut self, data: &[u8]) -> ToolResult<u128>;
    /// Wait at most `timeout` for output. `None` when nothing arrived.
    fn read_chunk(&mut self, timeout: Duration) -> ToolResult<Option<(u128, Vec<u8>)>>;
    /// `None` while the child runs, else its exit code.
    fn child_exit_code(&mut self) -> ToolResult<Option<i32>>;
    /// The fixture's first-delta write timestamp, once it happened.
    fn stream_start_ns(&self) -> Option<u128>;
    /// Let the fixture write the tail it is withholding.
    fn release_tail(&mut self);
    /// The PTY's current termios state.
    fn termios_state(&self) -> ToolResult<TermiosState>;
    /// Service anything else the trial owns (the fixture loop).
    fn service(&mut self) -> ToolResult<()> {
        Ok(())
    }
    /// True once the output side is finished, so a wait can fail fast instead
    /// of spinning to its deadline.
    fn is_closed(&self) -> bool {
        false
    }
}

struct Paints<T: PaintTerminal> {
    terminal: T,
    deadline_ns: u128,
    seen: Vec<u8>,
    answered_da: bool,
}

impl<T: PaintTerminal> Paints<T> {
    fn new(terminal: T) -> Self {
        let deadline_ns = terminal.now_ns() + PAINT_BUDGET.as_nanos();
        Self {
            terminal,
            deadline_ns,
            seen: Vec::new(),
            answered_da: false,
        }
    }

    fn inject(&mut self, data: &[u8]) -> ToolResult<u128> {
        self.terminal.inject(data)
    }

    fn contains(&self, token: &[u8]) -> bool {
        find_subslice(&self.seen, token).is_some()
    }

    fn contains_all(&self, tokens: &[&[u8]]) -> bool {
        tokens.iter().all(|token| self.contains(token))
    }

    /// One read: absorb the chunk, enforce the capture bound, and answer the
    /// primary DA query once. Returns the chunk's own timestamp.
    fn read(&mut self, timeout: Duration) -> ToolResult<Option<u128>> {
        self.terminal.service()?;
        let Some((now, chunk)) = self.terminal.read_chunk(timeout)? else {
            return Ok(None);
        };
        self.seen.extend_from_slice(&chunk);
        if self.seen.len() > PTY_LIMIT {
            return Err(ToolError::at(
                "PTY output exceeded bound",
                format!("{} bytes captured, limit {PTY_LIMIT}", self.seen.len()),
            ));
        }
        if !self.answered_da && self.contains(DA_QUERY) {
            self.inject(DA_RESPONSE)?;
            self.answered_da = true;
        }
        Ok(Some(now))
    }

    /// Wait until every token is present in the accumulated capture, and return
    /// the timestamp of the read that completed the set — not the time the wait
    /// loop noticed it.
    fn wait(&mut self, tokens: &[&[u8]]) -> ToolResult<u128> {
        if self.contains_all(tokens) {
            return Err(ToolError::at(
                "paint markers already present before phase",
                describe_tokens(tokens),
            ));
        }
        loop {
            let now = self.terminal.now_ns();
            if now >= self.deadline_ns {
                break;
            }
            let remaining = Duration::from_nanos((self.deadline_ns - now) as u64);
            if let Some(stamp) = self.read(remaining.min(POLL_SLICE))? {
                if self.contains_all(tokens) {
                    return Ok(stamp);
                }
            } else if self.terminal.is_closed() {
                break;
            }
        }
        Err(ToolError::at(
            &format!("missing PTY markers {}", describe_tokens(tokens)),
            format!(
                "closed={}; tail={}",
                self.terminal.is_closed(),
                escape_bytes(tail_bytes(&self.seen, 900))
            ),
        ))
    }

    /// Ctrl-D was injected: the child must exit 0 before the deadline, and the
    /// remaining output is drained so the capture is complete.
    fn finish(&mut self) -> ToolResult<()> {
        loop {
            if self.terminal.child_exit_code()?.is_some() {
                break;
            }
            if self.terminal.now_ns() >= self.deadline_ns {
                break;
            }
            if self.read(POLL_SLICE)?.is_none() {
                // A closed source returns immediately; yield instead of spinning
                // to the deadline while the child is still on its way out.
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let code = self.terminal.child_exit_code()?;
        if code != Some(0) {
            return Err(ToolError::at(
                "Ctrl-D did not exit the TUI cleanly",
                match code {
                    Some(code) => format!("exit {code}"),
                    None => "still running at the paint deadline".to_owned(),
                },
            ));
        }
        // Drain the final buffered output. A full poll slice (not a zero
        // timeout) is used so the reader thread has time to deliver the last
        // bytes the child wrote before it exited; a zero-timeout recv could
        // return empty before those bytes reach the channel.
        while self.read(POLL_SLICE)?.is_some() {}
        Ok(())
    }
}

/// The three durations, in milliseconds, from the six timestamps Python used.
fn milestones(
    launch: u128,
    visible: u128,
    key_start: u128,
    key_paint: u128,
    stream_start: Option<u128>,
    stream_paint: u128,
) -> ToolResult<[f64; 3]> {
    let Some(stream_start) = stream_start else {
        return Err(ToolError::new(
            "first chunk timestamp was absent or out of order: the fixture never recorded a write",
        ));
    };
    if stream_start > stream_paint {
        return Err(ToolError::at(
            "first chunk timestamp was absent or out of order",
            format!(
                "fixture wrote at {stream_start} ns but the paint was read at {stream_paint} ns"
            ),
        ));
    }
    let ms = |end: u128, start: u128| (end as i128 - start as i128) as f64 / 1e6;
    Ok([
        ms(visible, launch),
        ms(key_paint, key_start),
        ms(stream_paint, stream_start),
    ])
}

// ---------------------------------------------------------------------------
// The real terminal: a blocking reader thread plus the single-threaded fixture.
// ---------------------------------------------------------------------------

enum Chunk {
    Bytes(u128, Vec<u8>),
    End,
    OverLimit,
    Failed(String),
}

/// Blocking reads, timestamped at the read. The event loop receives them over a
/// channel, so no polling granularity is added to a paint measurement.
fn read_master(master: OwnedFd, sender: Sender<Chunk>) {
    let mut buffer = [0u8; 16384];
    let mut total = 0usize;
    loop {
        match rustix::io::read(&master, &mut buffer[..]) {
            Ok(0) => {
                let _ = sender.send(Chunk::End);
                return;
            }
            Ok(count) => {
                let now = monotonic_ns();
                total += count;
                if total > PTY_LIMIT {
                    let _ = sender.send(Chunk::OverLimit);
                    return;
                }
                if sender
                    .send(Chunk::Bytes(now, buffer[..count].to_vec()))
                    .is_err()
                {
                    return;
                }
            }
            Err(Errno::INTR) => continue,
            // EIO is how Linux reports that every slave side has closed.
            Err(Errno::IO) => {
                let _ = sender.send(Chunk::End);
                return;
            }
            Err(error) => {
                let _ = sender.send(Chunk::Failed(format!(
                    "PTY master read failed: {}",
                    io_error(error)
                )));
                return;
            }
        }
    }
}

struct PtyTerminal {
    master: OwnedFd,
    slave: Option<OwnedFd>,
    chunks: Receiver<Chunk>,
    reader: Option<JoinHandle<()>>,
    child: ChildGuard,
    fixture: Fixture,
    closed: bool,
}

impl PtyTerminal {
    /// Returns the terminal and the launch timestamp, taken immediately before
    /// the spawn — Python's `launch = time.monotonic_ns()` preceded `Popen`, so
    /// process creation cost is inside `startup_to_visible`, not outside it.
    fn start(
        master: OwnedFd,
        slave: OwnedFd,
        exe: &Path,
        env: &[(String, String)],
        cwd: &Path,
        fixture: Fixture,
    ) -> ToolResult<(Self, u128)> {
        let dup = rustix::io::dup(&master)
            .map_err(|error| ToolError::at("cannot dup the PTY master", io_error(error)))?;
        let (sender, chunks) = mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("pty-bench-reader".to_owned())
            .spawn(move || read_master(dup, sender))
            .map_err(|error| ToolError::at("cannot start the PTY reader", error))?;
        let launch = monotonic_ns();
        let child = spawn_on_pty(exe, env, cwd, &slave)?;
        Ok((
            Self {
                master,
                slave: Some(slave),
                chunks,
                reader: Some(reader),
                child: ChildGuard::new(child),
                fixture,
                closed: false,
            },
            launch,
        ))
    }

    /// Kill the child if it is still alive, drop the parent's slave copy, then
    /// close the reader down. Dropping the slave is what makes the master read
    /// return EIO and the reader thread exit; without it the reader would block
    /// forever on a PTY whose child is already dead.
    fn shutdown(&mut self) {
        self.child.kill_and_reap();
        drop(self.slave.take());
        let mut ended = false;
        let deadline = Instant::now() + KILL_BUDGET;
        while Instant::now() < deadline {
            match self.chunks.recv_timeout(Duration::from_millis(20)) {
                Ok(Chunk::End) | Err(RecvTimeoutError::Disconnected) => {
                    ended = true;
                    break;
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => continue,
            }
        }
        if let Some(reader) = self.reader.take() {
            if ended {
                let _ = reader.join();
            }
            // Otherwise the handle is dropped and the thread detaches: forever
            // is a possible wait here, and a bounded teardown is the point.
        }
    }
}

impl PaintTerminal for PtyTerminal {
    fn now_ns(&self) -> u128 {
        monotonic_ns()
    }

    fn inject(&mut self, data: &[u8]) -> ToolResult<u128> {
        let started = monotonic_ns();
        write_all_fd(&self.master, data)?;
        Ok(started)
    }

    fn read_chunk(&mut self, timeout: Duration) -> ToolResult<Option<(u128, Vec<u8>)>> {
        if self.closed {
            return Ok(None);
        }
        match self.chunks.recv_timeout(timeout) {
            Ok(Chunk::Bytes(now, bytes)) => Ok(Some((now, bytes))),
            Ok(Chunk::End) => {
                self.closed = true;
                Ok(None)
            }
            Ok(Chunk::OverLimit) => Err(ToolError::at(
                "PTY output exceeded bound",
                format!("the reader passed {PTY_LIMIT} bytes"),
            )),
            Ok(Chunk::Failed(reason)) => Err(ToolError::new(reason)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                self.closed = true;
                Ok(None)
            }
        }
    }

    fn child_exit_code(&mut self) -> ToolResult<Option<i32>> {
        self.child.try_wait()
    }

    fn stream_start_ns(&self) -> Option<u128> {
        self.fixture.first_ns
    }

    fn release_tail(&mut self) {
        self.fixture.release_tail = true;
    }

    fn termios_state(&self) -> ToolResult<TermiosState> {
        let slave = self
            .slave
            .as_ref()
            .ok_or_else(|| ToolError::new("the PTY slave was already closed"))?;
        read_termios(slave)
    }

    fn service(&mut self) -> ToolResult<()> {
        self.fixture.pump()
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

/// Complete a write to a raw descriptor. A partial write is completed rather
/// than refused; a zero-byte write or an error still names the failure.
fn write_all_fd(fd: &OwnedFd, data: &[u8]) -> ToolResult<()> {
    write_all_with(data, |slice| rustix::io::write(fd, slice))
}

/// The write-completion loop, parameterized by the writer so every branch
/// (zero-byte short write, partial write, `EINTR` retry, hard error) is testable
/// without a descriptor that happens to produce it.
fn write_all_with(
    data: &[u8],
    mut write: impl FnMut(&[u8]) -> Result<usize, Errno>,
) -> ToolResult<()> {
    let mut written = 0;
    while written < data.len() {
        match write(&data[written..]) {
            Ok(0) => {
                return Err(ToolError::at(
                    "short PTY input write",
                    format!("wrote {written} of {} bytes", data.len()),
                ))
            }
            Ok(count) => written += count,
            Err(Errno::INTR) => continue,
            Err(error) => {
                return Err(ToolError::at(
                    "cannot write to the PTY master",
                    io_error(error),
                ))
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// One trial.
// ---------------------------------------------------------------------------

struct Measurement {
    metrics: [f64; 3],
    capture_sha256: String,
    capture_bytes: usize,
    restoration_verified: bool,
    fixture_refusals: Vec<String>,
}

/// The interactive phase sequence, in Python's order. Every refusal names the
/// phase it belongs to. Generic over the terminal so the scripted test terminal
/// drives the exact same sequence.
fn paint_phases<T: PaintTerminal>(
    paints: &mut Paints<T>,
    before: &TermiosState,
    launch: u128,
) -> ToolResult<([f64; 3], bool)> {
    let visible = paints.wait(&[b"Effects off".as_slice(), MODEL.as_bytes()])?;
    if !paints.answered_da {
        return Err(ToolError::new("did not observe primary DA query"));
    }
    if !paints.terminal.termios_state()?.raw() {
        return Err(ToolError::new("PTY did not enter raw mode"));
    }
    if paints.contains(KEY.as_bytes()) {
        return Err(ToolError::new("composer marker appeared before injection"));
    }
    let key_start = paints.inject(KEY.as_bytes())?;
    let key_paint = paints.wait(&[KEY.as_bytes()])?;
    paints.inject(b"\r")?;
    let stream = (|| -> ToolResult<(u128, u128)> {
        let stream_paint = paints.wait(&[FIRST.as_bytes()])?;
        let stream_start = paints.terminal.stream_start_ns();
        if stream_start.is_none_or(|start| start > stream_paint) {
            return Err(ToolError::at(
                "first chunk timestamp was absent or out of order",
                format!("fixture={stream_start:?}, paint={stream_paint}"),
            ));
        }
        if paints.contains(LAST.as_bytes()) {
            return Err(ToolError::new("tail painted before release"));
        }
        Ok((stream_paint, stream_start.expect("checked above")))
    })();
    // The `finally`: the tail is released even when the phase failed, so the
    // fixture connection cannot be left holding the stream open.
    paints.terminal.release_tail();
    let (stream_paint, stream_start) = stream?;
    paints.wait(&[LAST.as_bytes()])?;
    paints.inject(b"\x04")?;
    paints.finish()?;
    // The restoration comparison IS the verification: a trial reaches the report
    // only after its termios was read back and compared in full, so the flag is
    // derived from that comparison, never hardcoded. A mismatch refuses below.
    let restoration_verified = paints.terminal.termios_state()? == *before;
    if !restoration_verified {
        return Err(ToolError::new("PTY termios attributes were not restored"));
    }
    let failures = mode_transition_failures(&paints.seen);
    if !failures.is_empty() {
        return Err(ToolError::at("PTY mode transitions", failures.join("; ")));
    }
    let metrics = milestones(
        launch,
        visible,
        key_start,
        key_paint,
        Some(stream_start),
        stream_paint,
    )?;
    Ok((metrics, restoration_verified))
}

fn measure_tui(
    exe: &Path,
    env: &[(String, String)],
    cwd: &Path,
    fixture: Fixture,
) -> ToolResult<Measurement> {
    let Pty { master, slave } = open_pty()?;
    let before = configure_pty(&slave)?;
    let (terminal, launch) = PtyTerminal::start(master, slave, exe, env, cwd, fixture)?;
    let mut paints = Paints::new(terminal);
    let outcome = paint_phases(&mut paints, &before, launch);
    // Teardown order matters: the child dies, then the parent's slave copy
    // closes, which is what lets the reader thread see EIO and exit.
    paints.terminal.shutdown();
    let capture = std::mem::take(&mut paints.seen);
    let fixture_refusals = std::mem::take(&mut paints.terminal.fixture.refusals);
    let (metrics, restoration_verified) = outcome?;
    Ok(measurement(
        metrics,
        &capture,
        restoration_verified,
        fixture_refusals,
    ))
}

/// Assemble one sample's evidence from the captured PTY bytes. The digest is
/// over the EXACT accumulated capture (`paints.seen`), so two runs painting the
/// same bytes share it and a one-byte difference changes it — a byte identity,
/// not a visual verdict. Extracted from `measure_tui` so the capture -> digest
/// wiring is testable without the pinned preview.
fn measurement(
    metrics: [f64; 3],
    capture: &[u8],
    restoration_verified: bool,
    fixture_refusals: Vec<String>,
) -> Measurement {
    Measurement {
        metrics,
        capture_sha256: sha256_hex(capture),
        capture_bytes: capture.len(),
        restoration_verified,
        fixture_refusals,
    }
}

/// A disposable `/var/tmp` tree. `create_dir` (not `create_dir_all`) refuses an
/// existing path, so a trial can never adopt somebody else's state.
struct WorkTree {
    root: PathBuf,
}

impl WorkTree {
    fn create() -> ToolResult<Self> {
        let root = PathBuf::from(format!(
            "/var/tmp/kepik-w146-pty-{}-{}",
            std::process::id(),
            monotonic_ns()
        ));
        Self::create_at(root)
    }

    /// Exclusive-create the trial tree at `root`. `create_dir` (not
    /// `create_dir_all`) refuses an existing path, so a trial can never adopt
    /// somebody else's state. Split out from `create` so the refusal is testable
    /// against a pre-created path.
    fn create_at(root: PathBuf) -> ToolResult<Self> {
        fs::create_dir(&root).map_err(|error| {
            ToolError::at(
                &root.display().to_string(),
                format!("cannot create the trial workspace: {error}"),
            )
        })?;
        for name in ["home", "state", "workspace", "tmp"] {
            let path = root.join(name);
            fs::create_dir(&path).map_err(|error| {
                ToolError::at(
                    &path.display().to_string(),
                    format!("cannot create the trial directory: {error}"),
                )
            })?;
        }
        Ok(Self { root })
    }
}

impl Drop for WorkTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Reserve a loopback port for the daemon by binding and releasing it. The race
/// is the same one Python accepted: readiness is judged by the daemon's own
/// printed line, never by connecting to whoever won the port.
fn reserve_port() -> ToolResult<u16> {
    let reservation = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|error| ToolError::at("cannot reserve a loopback port", error))?;
    let port = reservation
        .local_addr()
        .map_err(|error| ToolError::at("cannot read the reserved port", error))?
        .port();
    drop(reservation);
    Ok(port)
}

fn trial_env(work: &WorkTree, fixture_port: u16, daemon_port: u16) -> Vec<(String, String)> {
    let bind = format!("127.0.0.1:{daemon_port}");
    vec![
        (
            "HOME".to_owned(),
            work.root.join("home").display().to_string(),
        ),
        (
            "KEPIK_HOME".to_owned(),
            work.root.join("state").display().to_string(),
        ),
        (
            "TMPDIR".to_owned(),
            work.root.join("tmp").display().to_string(),
        ),
        ("TERM".to_owned(), "xterm-256color".to_owned()),
        ("COLORTERM".to_owned(), "truecolor".to_owned()),
        ("LC_ALL".to_owned(), "C.UTF-8".to_owned()),
        ("KEPIK_TUI_SYNC_OUTPUT".to_owned(), "0".to_owned()),
        ("KEPIK_DAEMON_BIND".to_owned(), bind.clone()),
        ("KEPIK_DAEMON_ENDPOINT".to_owned(), format!("ws://{bind}")),
        (
            "KEPIK_BASE_URL".to_owned(),
            format!("http://127.0.0.1:{fixture_port}"),
        ),
        // Dummy value, never inherited.
        ("KEPIK_API_KEY".to_owned(), "local-fixture".to_owned()),
        ("KEPIK_MODEL".to_owned(), MODEL.to_owned()),
        ("KEPIK_PROTOCOL".to_owned(), "responses".to_owned()),
        ("KEPIK_EFFECTS".to_owned(), "off".to_owned()),
        ("KEPIK_READ_ONLY_SLICE".to_owned(), "0".to_owned()),
        ("KEPIK_DEEPTHINK".to_owned(), "0".to_owned()),
    ]
}

fn trial(bundle: &Path) -> ToolResult<Measurement> {
    let work = WorkTree::create()?;
    let mut fixture = Fixture::bind()?;
    let daemon_port = reserve_port()?;
    let env = trial_env(&work, fixture.port, daemon_port);
    let cwd = work.root.join("workspace");
    let mut daemon = ChildGuard::new(spawn_daemon(&bundle.join("kepik-daemon"), &env, &cwd)?);
    daemon_ready(&mut daemon, &mut fixture)?;
    let measurement = measure_tui(&bundle.join("kepik-tui"), &env, &cwd, fixture)?;
    let pid = daemon
        .id()
        .and_then(|id| Pid::from_raw(id as i32))
        .ok_or_else(|| ToolError::new("the daemon has no pid to signal"))?;
    kill_process(pid, Signal::INT)
        .map_err(|error| ToolError::at("cannot send SIGINT to the daemon", io_error(error)))?;
    let deadline = Instant::now() + SHUTDOWN_BUDGET;
    let code = loop {
        if let Some(code) = daemon.try_wait()? {
            break Some(code);
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    match code {
        None => Err(ToolError::new("daemon did not exit on SIGINT")),
        Some(0) => Ok(measurement),
        Some(code) => Err(ToolError::at("daemon exited with", code)),
    }
}

// ---------------------------------------------------------------------------
// Environment metadata.
// ---------------------------------------------------------------------------

fn read_proc(path: &str) -> Option<String> {
    fs::read_to_string(path).ok()
}

/// Expand a `Cpus_allowed_list` value such as `0-11` or `0,2,4-7` into a count.
fn parse_cpu_list(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut total = 0u64;
    for part in text.split(',') {
        let (start, end) = match part.split_once('-') {
            Some((start, end)) => (start, end),
            None => (part, part),
        };
        let start = ascii_decimal(start)?;
        let end = ascii_decimal(end)?;
        if end < start {
            return None;
        }
        total = total.checked_add(end - start + 1)?;
    }
    Some(total)
}

fn affinity_cpus() -> Option<u64> {
    let status = read_proc("/proc/self/status")?;
    let line = status
        .lines()
        .find(|line| line.starts_with("Cpus_allowed_list:"))?;
    parse_cpu_list(line.split_once(':')?.1)
}

fn parse_loadavg(text: &str) -> Option<[f64; 3]> {
    let mut fields = text.split_whitespace();
    let first = fields.next()?.parse::<f64>().ok()?;
    let second = fields.next()?.parse::<f64>().ok()?;
    let third = fields.next()?.parse::<f64>().ok()?;
    if [first, second, third]
        .iter()
        .any(|value| !value.is_finite() || *value < 0.0)
    {
        return None;
    }
    Some([first, second, third])
}

fn loadavg_before() -> Option<[f64; 3]> {
    parse_loadavg(&read_proc("/proc/loadavg")?)
}

fn environment_json() -> Value {
    json!({
        "kernel": read_proc("/proc/sys/kernel/osrelease").map(|text| text.trim().to_owned()),
        "machine": std::env::consts::ARCH,
        "tool": {"name": "kepik-devtools pty-bench", "version": env!("CARGO_PKG_VERSION")},
        "affinity_cpus": affinity_cpus(),
        "loadavg_before": loadavg_before(),
        "pty": {
            "cols": COLS, "rows": ROWS, "term": "xterm-256color", "colorterm": "truecolor",
            "locale": "C.UTF-8", "keyboard": "primary DA only", "sync_output": false
        },
    })
}

// ---------------------------------------------------------------------------
// Reporting.
// ---------------------------------------------------------------------------

/// The middle value, averaging the two middle values for an even count — the
/// same definition `statistics.median` used. `None` for an empty sample set.
fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|left, right| left.total_cmp(right));
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) / 2.0
    })
}

fn sample_json(sample: &Measurement) -> Value {
    let mut object = serde_json::Map::new();
    for (metric, value) in METRICS.iter().zip(sample.metrics) {
        object.insert((*metric).to_owned(), json!(value));
    }
    object.insert("pty_output_sha256".to_owned(), json!(sample.capture_sha256));
    object.insert("pty_output_bytes".to_owned(), json!(sample.capture_bytes));
    object.insert(
        "pty_restoration_verified".to_owned(),
        json!(sample.restoration_verified),
    );
    Value::Object(object)
}

fn build_report(digests: &BTreeMap<String, String>, samples: &[Measurement]) -> Value {
    let mut summary = serde_json::Map::new();
    for (index, metric) in METRICS.iter().enumerate() {
        let mut values: Vec<f64> = samples.iter().map(|sample| sample.metrics[index]).collect();
        summary.insert(
            (*metric).to_owned(),
            json!({
                "min": values.iter().copied().reduce(f64::min),
                "median": median(&mut values),
                "max": values.iter().copied().reduce(f64::max),
            }),
        );
    }
    json!({
        "sample_count": samples.len(),
        "binary_sha256": digests,
        "preview_tree": PREVIEW_TREE,
        "environment": environment_json(),
        "samples_ms": samples.iter().map(sample_json).collect::<Vec<_>>(),
        "summary_ms": Value::Object(summary),
        "clean_exit_pty_restoration": samples.iter().filter(|s| s.restoration_verified).count(),
        "measurement_scope": NOT_A_GATE,
    })
}

// ---------------------------------------------------------------------------
// CLI surface.
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Args {
    bundle: PathBuf,
    samples: usize,
    output: Option<PathBuf>,
}

fn parse_args(argv: &[String]) -> ToolResult<Args> {
    let mut bundle: Option<PathBuf> = None;
    let mut samples: Option<usize> = None;
    let mut output: Option<PathBuf> = None;
    let mut index = 0;
    while index < argv.len() {
        let arg = &argv[index];
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        let take_value = |index: &mut usize| -> ToolResult<String> {
            if let Some(value) = inline.clone() {
                return Ok(value);
            }
            *index += 1;
            let value = argv.get(*index).ok_or_else(|| {
                ToolError::at(name, "expected one argument, got end of command line")
            })?;
            if value.starts_with('-') && value.len() > 1 {
                return Err(ToolError::at(
                    name,
                    format!("expected one argument, got {value:?}"),
                ));
            }
            Ok(value.clone())
        };
        match name {
            "--bundle" => bundle = Some(PathBuf::from(take_value(&mut index)?)),
            "--samples" => {
                let raw = take_value(&mut index)?;
                let count = ascii_decimal(&raw).ok_or_else(|| {
                    ToolError::at(
                        "--samples",
                        format!("{raw:?} is not an ASCII decimal; supply 1..15"),
                    )
                })?;
                if !(1..=15).contains(&count) {
                    return Err(ToolError::at(
                        "--samples",
                        format!("{count} is out of range; supply 1..15"),
                    ));
                }
                samples = Some(count as usize);
            }
            "--output" => output = Some(PathBuf::from(take_value(&mut index)?)),
            _ => {
                return Err(ToolError::at(
                    arg,
                    "unexpected argument; supply --bundle DIR [--samples 1..15] [--output FILE]",
                ))
            }
        }
        index += 1;
    }
    let bundle = bundle.ok_or_else(|| {
        ToolError::new(
            "missing --bundle: supply the directory holding the pinned kepik-daemon and kepik-tui \
             binaries; this tool never searches PATH or a home directory",
        )
    })?;
    Ok(Args {
        bundle,
        samples: samples.unwrap_or(1),
        output,
    })
}

fn check_pin(name: &str, expected: &str, actual: &str) -> ToolResult<()> {
    if expected != actual {
        return Err(ToolError::at(
            &format!("SHA-256 mismatch: {name}"),
            format!("expected {expected}, measured {actual}"),
        ));
    }
    Ok(())
}

/// Verify the bundle in place. The binaries are only ever looked up inside the
/// operator-supplied directory. Presence is checked for both names before any
/// hashing, so a missing binary is reported as missing rather than as a digest
/// mismatch on whichever name happened to come first.
fn verify_bundle(bundle: &Path) -> ToolResult<BTreeMap<String, String>> {
    if !bundle.is_dir() {
        return Err(ToolError::at(
            &bundle.display().to_string(),
            "preview bundle is not a directory",
        ));
    }
    for (name, _) in PINS {
        let path = bundle.join(name);
        if !path.is_file() {
            return Err(ToolError::at(
                &path.display().to_string(),
                format!(
                    "preview bundle is missing {name}; build it and pass its directory with --bundle"
                ),
            ));
        }
    }
    let mut digests = BTreeMap::new();
    for (name, expected) in PINS {
        let path = bundle.join(name);
        let actual = sha256_file(&path)
            .map_err(|error| ToolError::at(&format!("cannot hash {}", path.display()), error))?;
        check_pin(name, expected, &actual)?;
        digests.insert(name.to_owned(), actual);
    }
    Ok(digests)
}

/// Evidence is written once, outside the repository.
fn write_evidence(output: &Path, bytes: &[u8]) -> ToolResult<()> {
    refuse_output_inside_repo(&repo_root(), output)?;
    write_new_file(output, bytes)
}

fn require_linux(os: &str) -> ToolResult<()> {
    if os != "linux" {
        return Err(ToolError::at(
            "pty-bench",
            format!("Linux PTY required; this host is {os}"),
        ));
    }
    Ok(())
}

fn usage() -> String {
    "Usage: kepik-devtools pty-bench --bundle DIR [--samples 1..15] [--output FILE]\n\
     Measure three paint milestones of the pinned Kepik preview on a Linux PTY.\n\
     DIR must hold the pinned kepik-daemon and kepik-tui binaries; their SHA-256 is\n\
     verified against the recorded pins and a mismatch is refused. The binaries are\n\
     never searched for on PATH or in a home directory. Each trial runs in a fresh\n\
     /var/tmp tree with a cleared environment and a loopback fixture provider.\n\
     --output writes the JSON evidence outside the repository, once.\n\
     A paint-milestone measurement is a regression signal, never a gate: one run on\n\
     one machine says nothing about statistical significance."
        .to_owned()
}

fn run(argv: &[String]) -> ToolResult<ExitCode> {
    if argv.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{}", usage());
        return Ok(ExitCode::Ok);
    }
    let args = parse_args(argv)?;
    require_linux(std::env::consts::OS)?;
    let bundle = args.bundle.canonicalize().map_err(|error| {
        ToolError::at(
            &args.bundle.display().to_string(),
            format!("cannot resolve the preview bundle: {error}"),
        )
    })?;
    let digests = verify_bundle(&bundle)?;
    let mut samples = Vec::new();
    for index in 0..args.samples {
        let sample = trial(&bundle).map_err(|error| {
            ToolError::at(&format!("sample {}/{}", index + 1, args.samples), error)
        })?;
        for refusal in &sample.fixture_refusals {
            eprintln!("fixture: {refusal}");
        }
        samples.push(sample);
    }
    let report = build_report(&digests, &samples);
    let bytes = pretty_json(&report);
    if let Some(output) = &args.output {
        write_evidence(output, &bytes)?;
    }
    io::stdout()
        .write_all(&bytes)
        .map_err(|error| ToolError::at("cannot write the measurement summary", error))?;
    eprintln!(
        "Measured {} sample(s) of preview tree {PREVIEW_TREE}. {NOT_A_GATE}.",
        samples.len()
    );
    Ok(ExitCode::Ok)
}

/// The subcommands this module contributes to the `kepik-devtools` binary.
pub fn subcommands() -> Vec<Subcommand> {
    vec![("pty-bench", run)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::termios::SpecialCodeIndex;
    use std::collections::VecDeque;
    use std::os::unix::net::UnixStream;

    // -- helpers -------------------------------------------------------------

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// A real canonical+echo kernel snapshot, so the scripted phase tests use
    /// genuine termios values (including the full `c_cc` rendering) rather than
    /// a synthetic stand-in. Fresh Linux PTYs start canonical+echo.
    fn cooked_state() -> TermiosState {
        let pty = open_pty().expect("openpty");
        let termios = tcgetattr(&pty.slave).expect("tcgetattr");
        TermiosState::of(&termios)
    }

    fn raw_state() -> TermiosState {
        let mut state = cooked_state();
        state.local = LocalModes::empty();
        state
    }

    /// Plant an UNNAMED kernel `c_cc` slot (e.g. 17/18) and read it back, proving
    /// the kernel stores and returns slots the named `SpecialCodeIndex` API
    /// cannot reach. Test-only: `SpecialCodes` is `repr(transparent)` over
    /// `[u8; NCCS]`, so writing one in-bounds byte is exactly what userspace
    /// `tcsetattr` does.
    fn plant_unnamed(slave: &OwnedFd, slot: usize, value: u8) {
        assert!(
            std::mem::size_of::<rustix::termios::SpecialCodes>() > slot,
            "slot {slot} must be within NCCS"
        );
        let mut termios = tcgetattr(slave).expect("tcgetattr");
        // SAFETY: SpecialCodes is repr(transparent) over [u8; NCCS]; the slot is
        // bounds-checked above, and the write stays inside the c_cc array.
        unsafe {
            let ptr = &mut termios.special_codes as *mut rustix::termios::SpecialCodes as *mut u8;
            ptr.add(slot).write(value);
        }
        rustix::termios::tcsetattr(slave, rustix::termios::OptionalActions::Now, &termios)
            .expect("tcsetattr");
    }

    /// A terminal that replays a byte stream whose timestamps are known exactly.
    /// This is what makes milestone *classification* and timing arithmetic
    /// testable without a real preview: no real paint latency is measured here.
    struct ScriptedTerminal {
        clock: u128,
        script: VecDeque<(u128, Vec<u8>)>,
        writes: Vec<Vec<u8>>,
        exit: Option<i32>,
        closed: bool,
        running: TermiosState,
        restored: TermiosState,
        stream_start: Option<u128>,
        released: bool,
    }

    impl ScriptedTerminal {
        fn new(events: &[(u128, &[u8])]) -> Self {
            Self {
                clock: 0,
                script: events
                    .iter()
                    .map(|(ns, bytes)| (*ns, bytes.to_vec()))
                    .collect(),
                writes: Vec::new(),
                exit: Some(0),
                closed: false,
                running: raw_state(),
                restored: cooked_state(),
                stream_start: Some(6_000_000),
                released: false,
            }
        }

        fn script_empty(&self) -> bool {
            self.script.is_empty()
        }
    }

    impl PaintTerminal for ScriptedTerminal {
        fn now_ns(&self) -> u128 {
            self.clock
        }

        fn inject(&mut self, data: &[u8]) -> ToolResult<u128> {
            let started = self.clock;
            self.writes.push(data.to_vec());
            Ok(started)
        }

        fn read_chunk(&mut self, timeout: Duration) -> ToolResult<Option<(u128, Vec<u8>)>> {
            match self.script.pop_front() {
                Some((ns, bytes)) => {
                    self.clock = ns;
                    Ok(Some((ns, bytes)))
                }
                None => {
                    self.closed = true;
                    self.clock += timeout.as_nanos().max(1);
                    Ok(None)
                }
            }
        }

        fn child_exit_code(&mut self) -> ToolResult<Option<i32>> {
            Ok(if self.script_empty() { self.exit } else { None })
        }

        fn stream_start_ns(&self) -> Option<u128> {
            self.stream_start
        }

        fn release_tail(&mut self) {
            self.released = true;
        }

        fn termios_state(&self) -> ToolResult<TermiosState> {
            Ok(if self.script_empty() {
                self.restored.clone()
            } else {
                self.running.clone()
            })
        }

        fn is_closed(&self) -> bool {
            self.closed
        }
    }

    /// The full happy-path byte stream: mode enters + DA query, the two visible
    /// markers, the composer echo, the first delta, the tail, then mode leaves.
    fn happy_script() -> Vec<(u128, Vec<u8>)> {
        vec![
            (
                1_000_000,
                b"\x1b[?1049h\x1b[?2004h\x1b[?1000h\x1b[?25l\x1b[c".to_vec(),
            ),
            (2_000_000, b"Effects off".to_vec()),
            (3_000_000, MODEL.as_bytes().to_vec()),
            (5_000_000, KEY.as_bytes().to_vec()),
            (7_000_000, FIRST.as_bytes().to_vec()),
            (9_000_000, format!(" {LAST}").into_bytes()),
            (
                10_000_000,
                b"\x1b[?1049l\x1b[?2004l\x1b[?1000l\x1b[?25h".to_vec(),
            ),
        ]
    }

    fn happy_events() -> Vec<(u128, Vec<u8>)> {
        happy_script()
    }

    fn as_refs(events: &[(u128, Vec<u8>)]) -> Vec<(u128, &[u8])> {
        events
            .iter()
            .map(|(ns, bytes)| (*ns, bytes.as_slice()))
            .collect()
    }

    // -- fixture server response bytes (deterministic) -----------------------

    fn fixture_request(fixture: &mut Fixture, request: &[u8]) -> Vec<u8> {
        let mut client = TcpStream::connect(("127.0.0.1", fixture.port)).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        client.write_all(request).expect("write request");
        fixture.pump().expect("pump");
        let mut response = Vec::new();
        client.read_to_end(&mut response).expect("read response");
        response
    }

    #[test]
    fn fixture_response_bytes_are_exact_live_preview_rendering_is_not_covered() {
        let mut fixture = Fixture::bind().expect("bind");
        let response = fixture_request(&mut fixture, b"GET /v1/models HTTP/1.1\r\n\r\n");
        let body = models_body();
        let expected = [
            response_head(200, "OK", "application/json", body.len()),
            body,
        ]
        .concat();
        assert_eq!(response, expected);
        assert_eq!(models_body(), br#"{"data":[{"id":"k9-fixture"}]}"#.to_vec());
    }

    #[test]
    fn sse_frame_bytes_are_exact() {
        assert_eq!(
            first_frame(),
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"K9FirstDelta\"}\n\n"
                .to_vec()
        );
        let tail = tail_frames();
        assert!(tail.starts_with(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\" K9TailDelta\"}\n\n"
        ));
        assert!(tail.ends_with(
            b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        ));
    }

    #[test]
    fn get_unknown_path_is_refused_with_404() {
        let mut fixture = Fixture::bind().expect("bind");
        let response = fixture_request(&mut fixture, b"GET /nope HTTP/1.1\r\n\r\n");
        assert_eq!(response, response_head(404, "Not Found", "text/plain", 0));
        assert!(fixture.refusals.iter().any(|r| r.contains("/nope")));
    }

    #[test]
    fn unsupported_method_is_refused_with_501() {
        let mut fixture = Fixture::bind().expect("bind");
        let response = fixture_request(&mut fixture, b"DELETE /v1/models HTTP/1.1\r\n\r\n");
        assert_eq!(
            response,
            response_head(501, "Not Implemented", "text/plain", 0)
        );
    }

    #[test]
    fn second_completion_post_is_refused_with_404() {
        let mut fixture = Fixture::bind().expect("bind");
        fixture.first_ns = Some(monotonic_ns());
        let body = r#"{"model":"k9-fixture","input":"λ"}"#.as_bytes();
        let request = format!(
            "POST /v1/responses HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let mut request = request.into_bytes();
        request.extend_from_slice(body);
        let response = fixture_request(&mut fixture, &request);
        assert_eq!(response, response_head(404, "Not Found", "text/plain", 0));
        assert!(fixture
            .refusals
            .iter()
            .any(|r| r.contains("second completion")));
    }

    fn post_with_body(body: &[u8]) -> Vec<u8> {
        let mut request = format!(
            "POST /v1/responses HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend_from_slice(body);
        request
    }

    #[test]
    fn oversized_content_length_is_refused_with_413() {
        let mut fixture = Fixture::bind().expect("bind");
        let request = b"POST /v1/responses HTTP/1.1\r\nContent-Length: 200000\r\n\r\n";
        let response = fixture_request(&mut fixture, request);
        assert_eq!(
            response,
            response_head(413, "Payload Too Large", "text/plain", 0)
        );
    }

    #[test]
    fn zero_content_length_is_refused_with_413() {
        let mut fixture = Fixture::bind().expect("bind");
        let request = b"POST /v1/responses HTTP/1.1\r\nContent-Length: 0\r\n\r\n";
        let response = fixture_request(&mut fixture, request);
        assert_eq!(
            response,
            response_head(413, "Payload Too Large", "text/plain", 0)
        );
    }

    #[test]
    fn non_numeric_content_length_is_refused_with_400() {
        let mut fixture = Fixture::bind().expect("bind");
        let request = b"POST /v1/responses HTTP/1.1\r\nContent-Length: abc\r\n\r\n";
        let response = fixture_request(&mut fixture, request);
        assert_eq!(response, response_head(400, "Bad Request", "text/plain", 0));
        assert!(fixture.refusals.iter().any(|r| r.contains("ASCII decimal")));
    }

    /// Send a completion request and read the FULL response, releasing the tail
    /// so the SSE stream completes (the fixture withholds it until release).
    fn completion_response(fixture: &mut Fixture, request: &[u8]) -> Vec<u8> {
        fixture.release_tail = true;
        let mut client = TcpStream::connect(("127.0.0.1", fixture.port)).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        client.write_all(request).expect("write");
        fixture.pump().expect("pump serve");
        fixture.pump().expect("pump tail");
        let mut response = Vec::new();
        client.read_to_end(&mut response).expect("read response");
        response
    }

    fn duplicate_cl_request(first: &str, second: &str, body: &[u8]) -> Vec<u8> {
        let mut request = format!(
            "POST /v1/responses HTTP/1.1\r\nContent-Length: {first}\r\nContent-Length: {second}\r\n\r\n"
        )
        .into_bytes();
        request.extend_from_slice(body);
        request
    }

    #[test]
    fn duplicate_content_length_first_large_is_refused_with_413() {
        // CONFIRMED 2: the oracle's `headers.get` takes the FIRST value (200000),
        // so the hostile request is refused even though a later duplicate (the
        // real body length) would fit. The last-wins bug served it and recorded
        // a stream start.
        let mut fixture = Fixture::bind().expect("bind");
        let body = r#"{"model":"k9-fixture","input":"λ"}"#.as_bytes();
        let request = duplicate_cl_request("200000", &body.len().to_string(), body);
        let response = completion_response(&mut fixture, &request);
        assert_eq!(
            response,
            response_head(413, "Payload Too Large", "text/plain", 0)
        );
        assert!(fixture.first_ns.is_none(), "must NOT record a stream start");
        assert!(
            fixture.refusals.iter().any(|r| r.contains("128 KiB")),
            "{:?}",
            fixture.refusals
        );
    }

    #[test]
    fn duplicate_content_length_first_valid_wins_and_is_served() {
        // The oracle does NOT refuse duplicates outright: when the FIRST value
        // is valid it serves, ignoring the later duplicate. First-wins, not
        // refuse-all-duplicates.
        let mut fixture = Fixture::bind().expect("bind");
        let body = r#"{"model":"k9-fixture","input":"λ"}"#.as_bytes();
        let request = duplicate_cl_request(&body.len().to_string(), "200000", body);
        let response = completion_response(&mut fixture, &request);
        let head = response_head(
            200,
            "OK",
            "text/event-stream",
            first_frame().len() + tail_frames().len(),
        );
        assert!(
            response.starts_with(&head),
            "first valid value must be served: {:?}",
            String::from_utf8_lossy(&response[..response.len().min(40)])
        );
        assert!(fixture.first_ns.is_some());
    }

    #[test]
    fn duplicate_content_length_first_malformed_is_refused_with_400() {
        // First-wins includes a malformed first value: the later valid duplicate
        // does not rescue it.
        let mut fixture = Fixture::bind().expect("bind");
        let body = r#"{"model":"k9-fixture","input":"λ"}"#.as_bytes();
        let request = duplicate_cl_request("abc", &body.len().to_string(), body);
        let response = completion_response(&mut fixture, &request);
        assert_eq!(response, response_head(400, "Bad Request", "text/plain", 0));
        assert!(fixture.first_ns.is_none());
    }

    #[test]
    fn request_body_client_early_close_is_refused_with_byte_count() {
        let mut fixture = Fixture::bind().expect("bind");
        let mut client = TcpStream::connect(("127.0.0.1", fixture.port)).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        // Claim 100 bytes, send only 10, then close the write side.
        let mut request = b"POST /v1/responses HTTP/1.1\r\nContent-Length: 100\r\n\r\n".to_vec();
        request.extend_from_slice(b"0123456789");
        client.write_all(&request).expect("write");
        client.shutdown(Shutdown::Write).expect("shutdown write");
        fixture.pump().expect("pump");
        assert!(
            fixture
                .refusals
                .iter()
                .any(|r| r.contains("client closed after 10 of 100 bytes")),
            "{:?}",
            fixture.refusals
        );
        assert!(fixture.first_ns.is_none());
    }

    #[test]
    fn malformed_request_line_is_refused() {
        // A request line with no path.
        let mut fixture = Fixture::bind().expect("bind");
        let response = fixture_request(&mut fixture, b"GET\r\n\r\n");
        assert!(response.is_empty());
        assert!(
            fixture.refusals.iter().any(|r| r.contains("malformed")),
            "{:?}",
            fixture.refusals
        );
        // An entirely empty request line.
        let mut fixture = Fixture::bind().expect("bind");
        let response = fixture_request(&mut fixture, b"\r\n\r\n");
        assert!(response.is_empty());
        assert!(fixture.refusals.iter().any(|r| r.contains("malformed")));
    }

    #[test]
    fn wrong_model_is_refused_with_400() {
        let mut fixture = Fixture::bind().expect("bind");
        let body = r#"{"model":"other","input":"λ"}"#.as_bytes();
        let response = fixture_request(&mut fixture, &post_with_body(body));
        assert_eq!(response, response_head(400, "Bad Request", "text/plain", 0));
    }

    #[test]
    fn input_without_the_composer_marker_is_refused_with_400() {
        let mut fixture = Fixture::bind().expect("bind");
        let body = br#"{"model":"k9-fixture","input":"hello"}"#;
        let response = fixture_request(&mut fixture, &post_with_body(body));
        assert_eq!(response, response_head(400, "Bad Request", "text/plain", 0));
    }

    #[test]
    fn malformed_json_body_is_refused_with_400() {
        let mut fixture = Fixture::bind().expect("bind");
        let response = fixture_request(&mut fixture, &post_with_body(b"{not json"));
        assert_eq!(response, response_head(400, "Bad Request", "text/plain", 0));
    }

    #[test]
    fn request_head_over_the_bound_is_refused() {
        let mut fixture = Fixture::bind().expect("bind");
        let mut request = b"GET /v1/models HTTP/1.1\r\nX-Pad: ".to_vec();
        request.extend(std::iter::repeat_n(b'a', HEADER_LIMIT + 1024));
        let response = fixture_request(&mut fixture, &request);
        assert!(response.is_empty());
        assert!(fixture.refusals.iter().any(|r| r.contains("16 KiB bound")));
    }

    #[test]
    fn request_bound_refuses_further_connections() {
        let mut fixture = Fixture::bind().expect("bind");
        fixture.served = MAX_REQUESTS;
        let response = fixture_request(&mut fixture, b"GET /v1/models HTTP/1.1\r\n\r\n");
        assert!(response.is_empty());
        assert!(fixture.refusals.iter().any(|r| r.contains("request bound")));
    }

    #[test]
    fn first_delta_is_written_and_timestamped_before_the_tail_is_released() {
        let mut fixture = Fixture::bind().expect("bind");
        let body = r#"{"model":"k9-fixture","input":"λ"}"#.as_bytes();
        let mut client = TcpStream::connect(("127.0.0.1", fixture.port)).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        client.write_all(&post_with_body(body)).expect("write");
        let before = monotonic_ns();
        fixture.pump().expect("pump");
        let after = monotonic_ns();

        let first = first_frame();
        let tail = tail_frames();
        let head = response_head(200, "OK", "text/event-stream", first.len() + tail.len());
        let mut buf = vec![0u8; head.len() + first.len()];
        client.read_exact(&mut buf).expect("read first");
        assert_eq!(&buf[..head.len()], &head[..]);
        assert_eq!(&buf[head.len()..], &first[..]);

        // The timestamp was taken before the write, between the two clock reads.
        let stamp = fixture.first_ns.expect("first_ns recorded");
        assert!(stamp >= before && stamp <= after);

        // The tail is withheld: a short read must time out, not return bytes.
        client
            .set_read_timeout(Some(Duration::from_millis(100)))
            .expect("timeout");
        let mut probe = [0u8; 1];
        assert!(
            client.read(&mut probe).is_err(),
            "tail must not arrive early"
        );

        fixture.release_tail = true;
        fixture.pump().expect("pump tail");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let mut tail_buf = vec![0u8; tail.len()];
        client.read_exact(&mut tail_buf).expect("read tail");
        assert_eq!(tail_buf, tail);
    }

    #[test]
    fn completion_refusal_names_the_missing_field() {
        assert!(completion_refusal(r#"{"model":"k9-fixture","input":"λ"}"#.as_bytes()).is_none());
        let wrong_model =
            completion_refusal(r#"{"model":"x","input":"λ"}"#.as_bytes()).expect("refused");
        assert!(wrong_model.contains("model"));
        let no_key =
            completion_refusal(br#"{"model":"k9-fixture","input":"plain"}"#).expect("refused");
        assert!(no_key.contains("composer marker"));
        let not_json = completion_refusal(b"nope").expect("refused");
        assert!(not_json.contains("not JSON"));
    }

    // -- milestone classification and timing (scripted, no real latency) -----

    #[test]
    fn visible_milestone_is_the_read_that_completes_both_markers() {
        let events = happy_events();
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let stamp = paints
            .wait(&[b"Effects off".as_slice(), MODEL.as_bytes()])
            .expect("visible");
        // "Effects off" arrives at 2 ms, the model id at 3 ms: the milestone is
        // the read that completed the set, not the first partial marker.
        assert_eq!(stamp, 3_000_000);
    }

    #[test]
    fn markers_split_across_chunks_are_matched_on_the_accumulated_capture() {
        let events: Vec<(u128, Vec<u8>)> = vec![
            (1_000_000, b"Effects o".to_vec()),
            (2_000_000, b"ff k9-fix".to_vec()),
            (3_000_000, b"ture".to_vec()),
        ];
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let stamp = paints
            .wait(&[b"Effects off".as_slice(), MODEL.as_bytes()])
            .expect("visible");
        assert_eq!(stamp, 3_000_000);
    }

    #[test]
    fn input_milestone_starts_at_the_injection_write() {
        let events = happy_events();
        let mut terminal = ScriptedTerminal::new(&as_refs(&events));
        terminal.clock = 4_000_000;
        let mut paints = Paints::new(terminal);
        let start = paints.inject(KEY.as_bytes()).expect("inject");
        assert_eq!(start, 4_000_000);
        let paint = paints.wait(&[KEY.as_bytes()]).expect("key paint");
        assert_eq!(paint, 5_000_000);
        assert_eq!(paint - start, 1_000_000);
    }

    #[test]
    fn markers_already_present_before_the_phase_are_refused() {
        let events = happy_events();
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        paints
            .wait(&[b"Effects off".as_slice(), MODEL.as_bytes()])
            .expect("first wait");
        let error = paints
            .wait(&[b"Effects off".as_slice(), MODEL.as_bytes()])
            .expect_err("must refuse a repeated phase");
        assert!(error.0.contains("already present before phase"), "{error}");
    }

    #[test]
    fn missing_markers_are_refused_with_the_capture_tail() {
        let events: Vec<(u128, Vec<u8>)> = vec![(1_000_000, b"nothing relevant here".to_vec())];
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let error = paints
            .wait(&[FIRST.as_bytes()])
            .expect_err("must refuse missing markers");
        assert!(error.0.contains("missing PTY markers"), "{error}");
        assert!(error.0.contains("nothing relevant here"), "{error}");
    }

    #[test]
    fn capture_over_the_pty_bound_is_refused() {
        let big = vec![b'x'; PTY_LIMIT + 1];
        let events: Vec<(u128, Vec<u8>)> = vec![(1_000_000, big)];
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let error = paints
            .read(POLL_SLICE)
            .expect_err("must refuse an over-bound capture");
        assert!(error.0.contains("PTY output exceeded bound"), "{error}");
    }

    #[test]
    fn primary_da_query_is_answered_exactly_once_with_the_legacy_encoding() {
        let events: Vec<(u128, Vec<u8>)> = vec![
            (1_000_000, b"\x1b[c".to_vec()),
            (2_000_000, b"\x1b[c".to_vec()),
        ];
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        paints.read(POLL_SLICE).expect("read 1");
        paints.read(POLL_SLICE).expect("read 2");
        assert!(paints.answered_da);
        assert_eq!(paints.terminal.writes, vec![DA_RESPONSE.to_vec()]);
    }

    #[test]
    fn a_stream_without_the_primary_da_query_is_never_answered() {
        let events: Vec<(u128, Vec<u8>)> = vec![(1_000_000, b"\x1b[?c".to_vec())];
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        paints.read(POLL_SLICE).expect("read");
        assert!(!paints.answered_da);
        assert!(paints.terminal.writes.is_empty());
    }

    #[test]
    fn full_phase_sequence_yields_the_three_milestones() {
        let events = happy_events();
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let before = cooked_state();
        let (metrics, restoration_verified) =
            paint_phases(&mut paints, &before, 0).expect("phases");
        // launch 0, visible 3 ms, key inject 3 ms -> paint 5 ms, stream 6 -> 7 ms.
        assert_eq!(metrics, [3.0, 2.0, 1.0]);
        // The flag is derived from the actual full termios comparison, not a literal.
        assert!(restoration_verified);
        assert!(paints.terminal.released);
        assert_eq!(
            paints.terminal.writes,
            vec![
                DA_RESPONSE.to_vec(),
                KEY.as_bytes().to_vec(),
                b"\r".to_vec(),
                b"\x04".to_vec(),
            ]
        );
    }

    #[test]
    fn composer_marker_before_injection_is_refused() {
        let mut events = happy_events();
        // The model chunk already carries the composer marker before injection.
        events[2].1 = format!("{}{}", MODEL, KEY).into_bytes();
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(
            error
                .0
                .contains("composer marker appeared before injection"),
            "{error}"
        );
    }

    #[test]
    fn tail_painted_before_release_is_refused() {
        let mut events = happy_events();
        // The first-delta chunk also carries the tail before release.
        events[4].1 = format!("{FIRST} {LAST}").into_bytes();
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(error.0.contains("tail painted before release"), "{error}");
        // The tail is still released on the failure path.
        assert!(paints.terminal.released);
    }

    #[test]
    fn absent_primary_da_query_is_refused() {
        let mut events = happy_events();
        events[0].1 = b"\x1b[?1049h\x1b[?2004h\x1b[?1000h\x1b[?25l".to_vec();
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(
            error.0.contains("did not observe primary DA query"),
            "{error}"
        );
    }

    #[test]
    fn pty_that_never_enters_raw_mode_is_refused() {
        let events = happy_events();
        let mut terminal = ScriptedTerminal::new(&as_refs(&events));
        terminal.running = cooked_state();
        let mut paints = Paints::new(terminal);
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(error.0.contains("PTY did not enter raw mode"), "{error}");
    }

    #[test]
    fn termios_not_restored_is_refused() {
        let events = happy_events();
        let mut terminal = ScriptedTerminal::new(&as_refs(&events));
        terminal.restored = raw_state();
        let mut paints = Paints::new(terminal);
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(
            error.0.contains("termios attributes were not restored"),
            "{error}"
        );
    }

    #[test]
    fn missing_mode_leave_is_refused() {
        let mut events = happy_events();
        // Drop the alternate-screen leave from the final chunk.
        events[6].1 = b"\x1b[?2004l\x1b[?1000l\x1b[?25h".to_vec();
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(error.0.contains("alternate screen transition"), "{error}");
    }

    #[test]
    fn absent_stream_timestamp_is_refused() {
        let events = happy_events();
        let mut terminal = ScriptedTerminal::new(&as_refs(&events));
        terminal.stream_start = None;
        let mut paints = Paints::new(terminal);
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(
            error.0.contains("first chunk timestamp was absent"),
            "{error}"
        );
    }

    #[test]
    fn out_of_order_stream_timestamp_is_refused() {
        let events = happy_events();
        let mut terminal = ScriptedTerminal::new(&as_refs(&events));
        terminal.stream_start = Some(8_000_000); // after the 7 ms paint
        let mut paints = Paints::new(terminal);
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(error.0.contains("out of order"), "{error}");
    }

    #[test]
    fn ctrl_d_exit_nonzero_is_refused() {
        let events = happy_events();
        let mut terminal = ScriptedTerminal::new(&as_refs(&events));
        terminal.exit = Some(1);
        let mut paints = Paints::new(terminal);
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(
            error.0.contains("Ctrl-D did not exit the TUI cleanly"),
            "{error}"
        );
        assert!(error.0.contains("exit 1"), "{error}");
    }

    #[test]
    fn ctrl_d_child_still_running_is_refused() {
        let events = happy_events();
        let mut terminal = ScriptedTerminal::new(&as_refs(&events));
        terminal.exit = None;
        let mut paints = Paints::new(terminal);
        let error = paint_phases(&mut paints, &cooked_state(), 0).expect_err("refused");
        assert!(
            error.0.contains("still running at the paint deadline"),
            "{error}"
        );
    }

    #[test]
    fn milestone_arithmetic_is_exact_but_real_paint_latency_is_not_covered() {
        let values = milestones(
            0,
            3_000_000,
            3_000_000,
            5_000_000,
            Some(6_000_000),
            7_000_000,
        )
        .expect("milestones");
        assert_eq!(values, [3.0, 2.0, 1.0]);
        assert!(milestones(0, 1, 0, 1, None, 1).is_err());
        assert!(milestones(0, 1, 0, 1, Some(2), 1).is_err());
    }

    #[test]
    fn mode_transitions_must_be_present_and_ordered() {
        let ordered = b"\x1b[?1049h\x1b[?2004h\x1b[?1000h\x1b[?25l\
                        \x1b[?1049l\x1b[?2004l\x1b[?1000l\x1b[?25h";
        assert!(mode_transition_failures(ordered).is_empty());
        let missing_leave = b"\x1b[?1049h\x1b[?2004h\x1b[?1000h\x1b[?25l\
                              \x1b[?2004l\x1b[?1000l\x1b[?25h";
        let failures = mode_transition_failures(missing_leave);
        assert_eq!(
            failures,
            vec!["missing or unordered alternate screen transition"]
        );
        let leave_before_enter = b"\x1b[?1049l\x1b[?1049h";
        assert!(!mode_transition_failures(leave_before_enter).is_empty());
    }

    // -- termios construction (real kernel, deterministic) -------------------

    #[test]
    fn pty_opens_canonical_echo_at_the_pinned_window_size() {
        let pty = open_pty().expect("openpty");
        let state = configure_pty(&pty.slave).expect("configure");
        assert!(state.cooked());
        assert!(!state.raw());
        let size = rustix::termios::tcgetwinsize(&pty.slave).expect("winsize");
        assert_eq!((size.ws_row, size.ws_col), (ROWS, COLS));
        assert_eq!((size.ws_xpixel, size.ws_ypixel), (0, 0));
    }

    #[test]
    fn configure_pty_refuses_a_non_canonical_start() {
        let pty = open_pty().expect("openpty");
        let mut termios = tcgetattr(&pty.slave).expect("tcgetattr");
        termios.make_raw();
        rustix::termios::tcsetattr(&pty.slave, rustix::termios::OptionalActions::Now, &termios)
            .expect("tcsetattr");
        let error = configure_pty(&pty.slave).expect_err("must refuse a raw start");
        assert!(error.0.contains("canonical+echo"), "{error}");
    }

    #[test]
    fn child_spawned_on_the_pty_writes_through_the_master() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("probe.sh");
        fs::write(&script, b"#!/bin/sh\nprintf K9SpawnProbe\n").expect("write");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        let pty = open_pty().expect("openpty");
        configure_pty(&pty.slave).expect("configure");
        let env = vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
        let mut child =
            ChildGuard::new(spawn_on_pty(&script, &env, dir.path(), &pty.slave).expect("spawn"));
        let dup = rustix::io::dup(&pty.master).expect("dup");
        let (sender, receiver) = mpsc::channel();
        let reader = std::thread::spawn(move || read_master(dup, sender));
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && find_subslice(&seen, b"K9SpawnProbe").is_none() {
            if let Ok(Chunk::Bytes(_, bytes)) = receiver.recv_timeout(Duration::from_millis(50)) {
                seen.extend_from_slice(&bytes);
            }
        }
        assert!(
            find_subslice(&seen, b"K9SpawnProbe").is_some(),
            "child output must reach the master: {}",
            escape_bytes(&seen)
        );
        child.kill_and_reap();
        drop(pty.slave);
        let _ = reader.join();
    }

    #[test]
    fn termios_state_compares_every_observable_field() {
        let pty = open_pty().expect("openpty");
        let original = tcgetattr(&pty.slave).expect("tcgetattr");
        let state = TermiosState::of(&original);
        assert_eq!(state, TermiosState::of(&original.clone()));

        // Each of the four mode words is observable.
        let mut input = original.clone();
        input.input_modes ^= InputModes::ISTRIP;
        assert_ne!(
            TermiosState::of(&input),
            state,
            "input_modes must be compared"
        );
        let mut output = original.clone();
        output.output_modes ^= OutputModes::OPOST;
        assert_ne!(
            TermiosState::of(&output),
            state,
            "output_modes must be compared"
        );
        let mut control = original.clone();
        control.control_modes ^= ControlModes::CSIZE;
        assert_ne!(
            TermiosState::of(&control),
            state,
            "control_modes must be compared"
        );
        let mut local = original.clone();
        local.local_modes.remove(LocalModes::ECHO);
        assert_ne!(
            TermiosState::of(&local),
            state,
            "local_modes must be compared"
        );

        // Both speeds are observable. `set_*_speed` also rewrites the CBAUD /
        // CIBAUD bits of control_modes, so undo that here and leave ONLY the
        // speed field different — otherwise control_modes alone would mask a
        // comparison that ignored the speed.
        let mut ispeed = original.clone();
        ispeed.set_input_speed(19200).expect("set input speed");
        ispeed.control_modes = original.control_modes;
        assert_ne!(
            TermiosState::of(&ispeed),
            state,
            "input_speed must be compared"
        );
        let mut ospeed = original.clone();
        ospeed.set_output_speed(19200).expect("set output speed");
        ospeed.control_modes = original.control_modes;
        assert_ne!(
            TermiosState::of(&ospeed),
            state,
            "output_speed must be compared"
        );

        // A NAMED special code is observable.
        let mut codes = original.clone();
        codes.special_codes[SpecialCodeIndex::VEOF] = b'Z';
        assert_ne!(
            TermiosState::of(&codes),
            state,
            "a named c_cc slot must be compared"
        );

        // The UNNAMED kernel c_cc slots are observable too: the kernel stores
        // and returns them, so the full comparison must see them. This is the
        // exact bypass the named-only check missed (CONFIRMED 1).
        let nccs = std::mem::size_of::<rustix::termios::SpecialCodes>();
        assert!(
            nccs > 18,
            "expected unnamed slots beyond the 17 named codes"
        );
        for slot in [17, 18] {
            plant_unnamed(&pty.slave, slot, 0xFF);
            let planted = tcgetattr(&pty.slave).expect("tcgetattr");
            assert_ne!(
                TermiosState::of(&planted),
                state,
                "unnamed c_cc[{slot}] must be compared"
            );
            // The kernel really stored it: the public Debug rendering carries it.
            assert!(
                format!("{:?}", planted.special_codes).contains("M-^?"),
                "kernel must return the planted byte: {:?}",
                planted.special_codes
            );
            // Restore the slot to its fresh-PTY value (unnamed slots start undef
            // = 0) so the next iteration isolates its own slot.
            plant_unnamed(&pty.slave, slot, 0);
        }

        // raw()/cooked() classification.
        let mut raw = original.clone();
        raw.local_modes
            .remove(LocalModes::ECHO | LocalModes::ICANON);
        assert!(TermiosState::of(&raw).raw());
        // Removing only ECHO leaves ICANON, so it is not yet raw.
        assert!(!TermiosState::of(&local).raw());
    }

    #[test]
    fn termios_restoration_refuses_unnamed_cc_padding() {
        // CONFIRMED 1, end to end through the phase sequence: a child restores
        // every named field but leaves an unnamed kernel c_cc slot dirty. The
        // full comparison must refuse, where the named-only check passed.
        let pty = open_pty().expect("openpty");
        let before = TermiosState::of(&tcgetattr(&pty.slave).expect("tcgetattr"));
        plant_unnamed(&pty.slave, 17, 0xFF);
        let restored = TermiosState::of(&tcgetattr(&pty.slave).expect("tcgetattr"));
        assert_ne!(
            restored, before,
            "the dirty unnamed slot must be observable"
        );

        let events = happy_events();
        let mut terminal = ScriptedTerminal::new(&as_refs(&events));
        terminal.restored = restored;
        let mut paints = Paints::new(terminal);
        let error = paint_phases(&mut paints, &before, 0).expect_err("must refuse dirty padding");
        assert!(
            error.0.contains("termios attributes were not restored"),
            "{error}"
        );
    }

    // -- bundle and pin refusals ---------------------------------------------

    #[test]
    fn absent_bundle_is_refused_by_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("no-such-bundle");
        let error = run(&argv(&["--bundle", &missing.display().to_string()]))
            .expect_err("must refuse an absent bundle");
        assert!(
            error.0.contains("cannot resolve the preview bundle"),
            "{error}"
        );
        assert!(error.0.contains(&missing.display().to_string()), "{error}");
    }

    #[test]
    fn bundle_that_is_not_a_directory_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a-file");
        fs::write(&file, b"x").expect("write");
        let error = verify_bundle(&file).expect_err("must refuse a non-directory");
        assert!(error.0.contains("not a directory"), "{error}");
    }

    #[test]
    fn bundle_missing_a_pinned_binary_is_refused_and_never_searches_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("kepik-daemon"), b"placeholder").expect("write");
        let error = verify_bundle(dir.path()).expect_err("must refuse the missing binary");
        let missing = dir.path().join("kepik-tui");
        assert!(error.0.contains("missing kepik-tui"), "{error}");
        assert!(error.0.contains(&missing.display().to_string()), "{error}");
    }

    #[test]
    fn pin_mismatch_is_refused_with_both_digests() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("kepik-daemon"), b"not the pinned build").expect("write");
        fs::write(dir.path().join("kepik-tui"), b"also not pinned").expect("write");
        let error = verify_bundle(dir.path()).expect_err("must refuse a mismatch");
        assert!(
            error.0.contains("SHA-256 mismatch: kepik-daemon"),
            "{error}"
        );
        assert!(error.0.contains(PINS[0].1), "{error}");
        let actual = sha256_file(&dir.path().join("kepik-daemon")).expect("hash");
        assert!(error.0.contains(&actual), "{error}");
    }

    #[test]
    fn matching_pin_is_accepted() {
        assert!(check_pin("kepik-daemon", PINS[0].1, PINS[0].1).is_ok());
        assert!(check_pin("kepik-daemon", "a", "b").is_err());
    }

    // -- argument refusals ---------------------------------------------------

    #[test]
    fn missing_bundle_argument_is_refused() {
        let error = parse_args(&argv(&["--samples", "3"])).expect_err("must refuse");
        assert!(error.0.contains("missing --bundle"), "{error}");
    }

    #[test]
    fn sample_count_outside_1_to_15_is_refused() {
        for count in ["0", "16", "100"] {
            let error = parse_args(&argv(&["--bundle", "/x", "--samples", count]))
                .expect_err("must refuse out-of-range samples");
            assert!(error.0.contains("out of range"), "{error}");
        }
    }

    #[test]
    fn non_ascii_or_signed_sample_count_is_refused() {
        for count in ["abc", "+2", "٣", "1.5", ""] {
            let error = parse_args(&argv(&["--bundle", "/x", "--samples", count]))
                .expect_err("must refuse a non-decimal sample count");
            assert!(error.0.contains("ASCII decimal"), "{error}");
        }
        // A leading dash is caught by the argument guard before the decimal
        // check; it is still a refusal, never a silently parsed negative.
        let error = parse_args(&argv(&["--bundle", "/x", "--samples", "-1"]))
            .expect_err("must refuse a signed sample count");
        assert!(error.0.contains("expected one argument"), "{error}");
    }

    #[test]
    fn valid_sample_bounds_are_accepted() {
        for count in ["1", "15"] {
            let args =
                parse_args(&argv(&["--bundle", "/x", "--samples", count])).expect("valid samples");
            assert_eq!(args.samples, count.parse::<usize>().expect("parse"));
        }
    }

    #[test]
    fn unknown_flag_is_refused() {
        let error = parse_args(&argv(&["--bundle", "/x", "--bogus"])).expect_err("refused");
        assert!(error.0.contains("unexpected argument"), "{error}");
    }

    #[test]
    fn inline_argument_form_is_parsed() {
        let args = parse_args(&argv(&[
            "--bundle=/x",
            "--samples=4",
            "--output=/var/tmp/o.json",
        ]))
        .expect("inline form");
        assert_eq!(args.bundle, PathBuf::from("/x"));
        assert_eq!(args.samples, 4);
        assert_eq!(args.output, Some(PathBuf::from("/var/tmp/o.json")));
    }

    #[test]
    fn non_linux_platform_is_refused() {
        assert!(require_linux("linux").is_ok());
        let error = require_linux("macos").expect_err("must refuse non-Linux");
        assert!(error.0.contains("Linux PTY required"), "{error}");
    }

    // -- evidence output refusals --------------------------------------------

    #[test]
    fn evidence_output_inside_the_repository_is_refused() {
        let inside = repo_root()
            .join("target")
            .join("pty-bench-should-not-exist.json");
        let error = write_evidence(&inside, b"{}").expect_err("must refuse an in-repo output");
        assert!(error.0.contains("outside the repository"), "{error}");
        assert!(!inside.exists());
    }

    #[test]
    fn second_evidence_write_is_refused_and_first_bytes_survive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let output = dir.path().join("evidence.json");
        write_evidence(&output, b"first\n").expect("first write");
        let error = write_evidence(&output, b"second\n").expect_err("must refuse a rewrite");
        assert!(error.0.contains("already exists"), "{error}");
        assert_eq!(fs::read(&output).expect("read"), b"first\n");
    }

    // -- daemon readiness refusals -------------------------------------------

    #[test]
    fn readiness_requires_the_whole_line_not_a_partial_match() {
        let mut scan = ReadinessScan::new();
        scan.absorb(b"kepik-daemon effects posture: off")
            .expect("absorb");
        assert!(!scan.ready(), "no newline yet: not ready");
        scan.absorb(b"\n").expect("absorb");
        assert!(scan.ready());
    }

    #[test]
    fn readiness_line_split_across_reads_is_still_matched() {
        let mut scan = ReadinessScan::new();
        scan.absorb(b"kepik-daemon effects ").expect("absorb");
        assert!(!scan.ready());
        scan.absorb(b"posture: off\n").expect("absorb");
        assert!(scan.ready());
    }

    #[test]
    fn readiness_output_over_the_bound_is_refused() {
        let mut scan = ReadinessScan::new();
        let error = scan
            .absorb(&vec![b'x'; READINESS_LIMIT])
            .expect_err("must refuse unbounded readiness output");
        assert!(
            error.0.contains("readiness output exceeded bound"),
            "{error}"
        );
    }

    #[test]
    fn readiness_timeout_and_early_exit_quote_the_output_seen() {
        let mut scan = ReadinessScan::new();
        scan.absorb(b"bind failed\x1b[0m").expect("absorb");
        let timeout = scan.timeout();
        assert!(timeout.0.contains("daemon readiness timeout"), "{timeout}");
        assert!(timeout.0.contains("bind failed"), "{timeout}");
        let exited = scan.exited();
        assert!(
            exited.0.contains("daemon exited before readiness"),
            "{exited}"
        );
        assert!(exited.0.contains("\\x1b"), "{exited}");
    }

    // -- statistics and metadata parsers -------------------------------------

    #[test]
    fn report_summary_and_scope_do_not_claim_significance() {
        let sample = |values: [f64; 3], verified: bool| Measurement {
            metrics: values,
            capture_sha256: sha256_hex(b"capture"),
            capture_bytes: 7,
            restoration_verified: verified,
            fixture_refusals: Vec::new(),
        };
        let digests = BTreeMap::from([
            ("kepik-daemon".to_owned(), PINS[0].1.to_owned()),
            ("kepik-tui".to_owned(), PINS[1].1.to_owned()),
        ]);
        // One sample's restoration was NOT verified: the count must reflect the
        // flag (1), not the sample count (2). Hardcoding it to samples.len()
        // would overclaim verified restorations.
        let report = build_report(
            &digests,
            &[
                sample([1.0, 2.0, 3.0], true),
                sample([3.0, 4.0, 5.0], false),
            ],
        );
        assert_eq!(report["sample_count"], json!(2));
        assert_eq!(report["preview_tree"], json!(PREVIEW_TREE));
        assert_eq!(report["clean_exit_pty_restoration"], json!(1));
        assert_eq!(
            report["samples_ms"][1]["pty_restoration_verified"],
            json!(false)
        );
        let summary = &report["summary_ms"]["startup_to_visible"];
        assert_eq!(summary["min"], json!(1.0));
        assert_eq!(summary["median"], json!(2.0));
        assert_eq!(summary["max"], json!(3.0));
        assert_eq!(report["samples_ms"][0]["pty_output_bytes"], json!(7));
        // The scope line is in the output, not merely a comment: a reader of the
        // JSON cannot mistake this for a gate result.
        let scope = report["measurement_scope"].as_str().expect("scope string");
        assert!(scope.contains("not a gate"), "{scope}");
        assert!(scope.contains("no statistical significance"), "{scope}");
    }

    #[test]
    fn capture_digest_depends_on_every_accumulated_pty_byte() {
        // Drive the SAME phase sequence measure_tui uses, then hash the capture
        // exactly as measure_tui does (via `measurement`). Deleting the capture
        // hashing, or hashing a constant, breaks this — a literal-bytes sha256
        // test would not.
        //
        // SCOPE: this proves the digest is a function of every accumulated byte.
        // It does NOT prove that `measure_tui` passes its accumulated capture to
        // `measurement`: a re-verifier replaced that argument with `b""` and all
        // 81 tests stayed green. The call site needs a runnable child, so it is
        // covered only by an operator-run bench, and that gap is stated rather
        // than papered over by this test's name.
        let events = happy_events();
        let mut paints = Paints::new(ScriptedTerminal::new(&as_refs(&events)));
        let before = cooked_state();
        let (metrics, verified) = paint_phases(&mut paints, &before, 0).expect("phases");
        let capture = std::mem::take(&mut paints.seen);
        // The capture is the concatenation of every scripted chunk.
        let expected: Vec<u8> = events
            .iter()
            .flat_map(|(_, bytes)| bytes.iter().copied())
            .collect();
        assert_eq!(capture, expected);
        let sample = measurement(metrics, &capture, verified, Vec::new());
        assert_eq!(sample.capture_sha256, sha256_hex(&expected));
        assert_eq!(sample.capture_bytes, expected.len());
        // ...and the report field carries that exact digest, not a constant.
        let json = sample_json(&sample);
        assert_eq!(json["pty_output_sha256"], json!(sha256_hex(&expected)));
        assert_eq!(json["pty_output_bytes"], json!(expected.len()));
        // A one-byte change to the capture changes the digest: byte identity,
        // not appearance.
        let mut altered = expected.clone();
        altered[0] ^= 0xFF;
        let altered_sample = measurement(metrics, &altered, verified, Vec::new());
        assert_ne!(altered_sample.capture_sha256, sample.capture_sha256);
    }

    #[test]
    fn median_averages_the_two_middle_values_for_an_even_count() {
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&mut []), None);
    }

    #[test]
    fn cpu_list_parser_expands_ranges_and_refuses_garbage() {
        assert_eq!(parse_cpu_list("0-11"), Some(12));
        assert_eq!(parse_cpu_list("0,2,4-7"), Some(6));
        assert_eq!(parse_cpu_list("5"), Some(1));
        assert_eq!(parse_cpu_list("7-3"), None);
        assert_eq!(parse_cpu_list(""), None);
        assert_eq!(parse_cpu_list("0-٣"), None);
    }

    #[test]
    fn loadavg_parser_reads_three_nonnegative_fields() {
        assert_eq!(
            parse_loadavg("0.74 0.64 0.65 2/1448 3495870"),
            Some([0.74, 0.64, 0.65])
        );
        assert_eq!(parse_loadavg("0.1 0.2"), None);
        assert_eq!(parse_loadavg("-1 0 0"), None);
        assert_eq!(parse_loadavg("a b c"), None);
    }

    // -- byte helpers --------------------------------------------------------

    #[test]
    fn write_to_a_closed_peer_is_refused_by_context() {
        let (left, right) = UnixStream::pair().expect("pair");
        drop(right);
        let fd: OwnedFd = left.into();
        let error = write_all_fd(&fd, b"payload").expect_err("must refuse a closed peer");
        assert!(
            error.0.contains("cannot write to the PTY master"),
            "{error}"
        );
    }

    #[test]
    fn write_all_fd_zero_byte_write_is_refused_as_short_input() {
        // The Ok(0) branch: a writer that makes no progress must be refused as a
        // short PTY input write, naming the byte count, not loop forever.
        let error = write_all_with(b"payload", |_| Ok(0)).expect_err("must refuse a zero write");
        assert!(error.0.contains("short PTY input write"), "{error}");
        assert!(error.0.contains("wrote 0 of 7 bytes"), "{error}");
    }

    #[test]
    fn write_all_fd_completes_partial_writes_and_retries_intr() {
        // Two partial writes are completed in order, not refused; EINTR is
        // retried without consuming bytes.
        let mut sent = Vec::new();
        let mut step = 0;
        write_all_with(b"abcdef", |slice| {
            step += 1;
            if step == 2 {
                return Err(Errno::INTR);
            }
            let n = slice.len().min(2);
            sent.extend_from_slice(&slice[..n]);
            Ok(n)
        })
        .expect("complete");
        assert_eq!(sent, b"abcdef");
        assert_eq!(step, 4); // 3 partial writes + 1 EINTR retry
    }

    #[test]
    fn write_all_fd_hard_error_names_the_context() {
        let error = write_all_with(b"x", |_| Err(Errno::IO)).expect_err("must refuse a hard error");
        assert!(
            error.0.contains("cannot write to the PTY master"),
            "{error}"
        );
    }

    // -- WorkTree exclusive-create -------------------------------------------

    #[test]
    fn worktree_refuses_a_preexisting_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("trial");
        fs::create_dir(&root).expect("pre-create");
        // A marker proving the existing tree is not adopted or overwritten.
        fs::write(root.join("someone-elses-state"), b"keep").expect("marker");
        let error = WorkTree::create_at(root.clone())
            .err()
            .expect("must refuse an existing path");
        assert!(
            error.0.contains("cannot create the trial workspace"),
            "{error}"
        );
        assert!(error.0.contains(&root.display().to_string()), "{error}");
        assert_eq!(
            fs::read(root.join("someone-elses-state")).expect("read"),
            b"keep",
            "the pre-existing tree must survive untouched"
        );
    }

    #[test]
    fn worktree_creates_the_four_trial_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("trial");
        let work = WorkTree::create_at(root.clone()).expect("create");
        for name in ["home", "state", "workspace", "tmp"] {
            assert!(root.join(name).is_dir(), "{name} must exist");
        }
        assert_eq!(work.root, root);
        // Drop cleans up the tree it created.
        drop(work);
        assert!(!root.exists());
    }

    // -- daemon readiness loop (scripted child, no pinned binaries) ------------

    /// Spawn a scripted child whose stderr is a pipe, wrapped as a daemon guard.
    fn scripted_daemon(script: &str) -> ChildGuard {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        ChildGuard::new(command.spawn().expect("spawn scripted daemon"))
    }

    #[test]
    fn daemon_ready_accepts_the_readiness_line_split_across_reads() {
        // The NONBLOCK/EAGAIN loop: the child emits the line in two pieces with
        // a gap, so the readiness loop must spin on EAGAIN and reassemble it.
        let mut daemon = scripted_daemon(
            "printf 'kepik-daemon effects ' >&2; sleep 0.05; printf 'posture: off\\n' >&2; sleep 0.3",
        );
        let mut fixture = Fixture::bind().expect("bind");
        daemon_ready(&mut daemon, &mut fixture).expect("ready");
    }

    #[test]
    fn daemon_ready_refuses_early_eof_before_readiness() {
        // EOF -> exited: the child dies after partial output, never the line.
        let mut daemon = scripted_daemon("printf 'bind failed\\n' >&2; exit 1");
        let mut fixture = Fixture::bind().expect("bind");
        let error = daemon_ready(&mut daemon, &mut fixture).expect_err("must refuse early exit");
        assert!(
            error.0.contains("daemon exited before readiness"),
            "{error}"
        );
        assert!(error.0.contains("bind failed"), "{error}");
    }

    #[test]
    fn daemon_ready_refuses_a_partial_readiness_line_at_eof() {
        // The whole line (with newline) is required; a prefix then EOF is not ready.
        let mut daemon = scripted_daemon("printf 'kepik-daemon effects posture: off' >&2");
        let mut fixture = Fixture::bind().expect("bind");
        let error = daemon_ready(&mut daemon, &mut fixture).expect_err("partial line is not ready");
        assert!(
            error.0.contains("daemon exited before readiness"),
            "{error}"
        );
    }

    #[test]
    fn daemon_ready_times_out_on_a_silent_child() {
        // Deadline: a child that never emits the line and never exits is refused
        // at the readiness budget, quoting what it saw.
        let mut daemon = scripted_daemon("printf 'starting\\n' >&2; sleep 30");
        let mut fixture = Fixture::bind().expect("bind");
        let started = Instant::now();
        let error = daemon_ready(&mut daemon, &mut fixture).expect_err("must time out");
        assert!(error.0.contains("daemon readiness timeout"), "{error}");
        assert!(error.0.contains("starting"), "{error}");
        assert!(
            started.elapsed() >= READY_BUDGET,
            "must wait the readiness budget before refusing"
        );
    }

    #[test]
    fn escape_bytes_renders_control_bytes_without_lossy_decoding() {
        assert_eq!(escape_bytes(b"\x1b[c"), "b\"\\x1b[c\"");
        assert_eq!(escape_bytes(b"hi"), "b\"hi\"");
        assert_eq!(tail_bytes(b"abcdef", 3), b"def");
        assert_eq!(tail_bytes(b"ab", 5), b"ab");
    }

    #[test]
    fn subslice_search_finds_first_and_last_occurrences() {
        assert_eq!(find_subslice(b"abab", b"ab"), Some(0));
        assert_eq!(rfind_subslice(b"abab", b"ab"), Some(2));
        assert_eq!(find_subslice(b"abc", b"z"), None);
        assert_eq!(find_subslice(b"a", b"ab"), None);
    }
}
