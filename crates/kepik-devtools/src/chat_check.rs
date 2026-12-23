//! Integrated-bundle plain-chat smoke check.
//!
//! Ported from `scripts/kepik-french-chat-check.mjs` (the repository's last
//! non-Rust tool). It takes an operator-supplied directory of verified
//! binaries, checks that directory against its own `TREE` and `SHA256SUMS`,
//! checks the fabricated French corpus against a pinned digest, and — in
//! `--fixture` mode — starts `kepik-daemon` from that directory against an
//! ephemeral loopback provider whose every response is scripted, drives nine
//! turns across five sessions, and verifies the streamed text, the committed
//! text, the journals, the workspace and the session directories afterwards.
//!
//! Three modes, all explicit:
//!
//! * no mode flag: preflight only. No child process, no socket, no state.
//! * `--fixture`: hermetic. The scripted provider is the ONLY provider
//!   contacted; the child environment is allowlisted from scratch, so no
//!   inherited credential, proxy or provider configuration can reach it.
//! * `--live --endpoint <loopback-origin> --model <exact-id>`: a separately
//!   authorized run against an operator-named local route. Still loopback-only,
//!   still no credentials, still effects off.
//!
//! What this tool explicitly does NOT establish: model quality, semantic
//! correctness, or anything a human would judge from reading the replies. In
//! fixture mode every response is canned, so a pass proves only that the bundle
//! starts, wires, persists and replays deterministically. The `cues` block is
//! coarse text matching for a human reader, not a semantic evaluation. Nothing
//! here approves, waives, signs or promotes a gate, and the bundle check is a
//! consistency check, not provenance: it proves the directory matches its own
//! manifest, not who built it.
//!
//! Strengthenings over the Node original; the tests below pin the refusals
//! that can be exercised without a real daemon:
//!
//! * A missing binary, an unreadable input or a dead child is a loud refusal.
//!   The Node runner could report a vacuous pass when work was skipped; here
//!   every skipped step is a named failure.
//! * Every refusal names the offending path, field or frame instead of a
//!   generic "mismatch".
//! * The fixture server records WHY it rejected a request, so a downstream
//!   provider failure is diagnosable instead of swallowed by `catch {}`.
//! * The temporary base may not point into the checkout or the home directory,
//!   and the fresh disposable root is re-checked against both after creation.
//! * The two graded corpus turns must carry their expected values; a corpus
//!   edited to drop `exact_reply` cannot make the exact check vacuously pass.
//! * In fixture mode the session-isolation cues gate the exit code, because
//!   with a scripted provider a cross-session leak is a wiring defect, not a
//!   matter of judgement.
//! * The daemon child is given a parent-death signal, so a runner that dies
//!   cannot leave an orphaned daemon behind.
//! * A failed turn names both halves of the exchange: the fixture provider's
//!   recorded rejection reason and the daemon's own error text.
//!
//! One deliberate adaptation to the current daemon: the context spine defaults
//! ON and injects `<work-anchor>`/`<work-state>` scaffolding into the provider
//! request, which the Node original predates. The child environment pins
//! `KEPIK_CONTEXT_SPINE=0` through its documented opt-out so the provider sees
//! exactly the session transcript. That keeps the exact-history assertion —
//! the thing that actually proves session isolation — strict, instead of
//! relaxing it to tolerate scaffolding. Context assembly is evaluated by its
//! own tests, not by this plain-chat bundle smoke check.
//! * The WebSocket handshake verifies `Sec-WebSocket-Accept`, so a peer that
//!   is not actually a WebSocket server is refused at the handshake.

use crate::support::{
    ascii_decimal, repo_root, sha256_file, sha256_hex, ExitCode, Subcommand, ToolError, ToolResult,
};
use regex::Regex;
use rustix::fs::{access, fstat, lstat, mkdir, open, Access, FileType, Mode as FileMode, OFlags};
use rustix::process::{kill_process, set_parent_process_death_signal, umask, Pid, Signal};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Constants: the pinned identities this check is allowed to trust.
// ---------------------------------------------------------------------------

/// Synthetic model ID for the hermetic mode. Never a real catalog entry.
const FIXTURE_MODEL: &str = "fixture-7e31a4";
/// Pinned digest of `bench/fixtures/kepik-french-chat.json`. Compared against
/// the actual fixture bytes on every run: a silently edited corpus fails here,
/// not silently somewhere downstream.
const CORPUS_SHA: &str = "752349bf9112f748e8856cc8cac4d23bf09f013a0c9f03b36b9e4719cc1de229";
const CORPUS_REL: &str = "bench/fixtures/kepik-french-chat.json";
/// The three binaries a bundle must carry. All three are digest-verified;
/// `kepik-daemon` is the one this check starts, always by absolute path inside
/// the operator-supplied directory, never through `PATH` or a home directory.
const BINS: [&str; 3] = ["kepik-cli", "kepik-daemon", "kepik-tui"];
/// Case name -> session letters, one letter per turn, in array order. Session
/// letters are local to a case: each case starts a fresh A.
const LAYOUT: [(&str, &str); 4] = [
    ("revise-constraint", "AAA"),
    ("session-isolation", "ABAB"),
    ("unicode-label", "A"),
    ("mark-unknown", "A"),
];
/// Scripted provider replies, by turn index. `None` means "use the corpus
/// turn's own `exact_reply`" (the unicode-label turn). These are synthetic
/// provider messages, not reference answers for a semantic evaluation.
const CANNED: [Option<&str>; 9] = [
    Some("Salle commune : mercredi à 18 h, pour six personnes."),
    Some("Salle commune : jeudi à 18 h, pour six personnes."),
    Some("Jeudi à 18 h, pour six personnes."),
    Some("Noté."),
    Some("Noté."),
    Some("26"),
    Some("83"),
    None,
    Some("Vendredi — heure : non précisé."),
];
/// The only journal record kinds a plain-chat turn may produce, in order.
const ORDER: [&str; 6] = [
    "turn_start",
    "user",
    "provider_request",
    "provider_done",
    "assistant",
    "turn_end",
];
/// The daemon prints this line only after a successful bind. "starting" is
/// printed before the bind and must not be mistaken for readiness.
const READY_MARKER: &str = "kepik-daemon effects posture: off";
const TREE_CAP: u64 = 64;
const SUMS_CAP: u64 = 1024;
const CORPUS_CAP: u64 = 16_384;
const BINARY_CAP: u64 = 128 * 1024 * 1024;
const JOURNAL_CAP: u64 = 4_000_000;
const REQUEST_BODY_CAP: usize = 256_000;
const REQUEST_HEAD_CAP: usize = 16_384;
const STREAM_CHAR_CAP: usize = 1_000_000;
const WS_MESSAGE_CAP: usize = 32 * 1024 * 1024;
const STDERR_TAIL_CAP: usize = 64 * 1024;
const TEMP_BASE: &str = "/var/tmp";

const USAGE: &str = "usage: kepik-devtools chat-check /absolute/verified-bin-directory --tree \
                     <40-hex-tree-id> [--fixture | --live --endpoint http://127.0.0.1:PORT \
                     --model <exact-model-id>]";

/// The subcommands this module contributes to the `kepik-devtools` binary.
pub fn subcommands() -> Vec<Subcommand> {
    vec![("chat-check", run)]
}

// ---------------------------------------------------------------------------
// Refusals. Three kinds, because "could not run", "ran and failed" and "ran
// out of time" are different incidents. None of them is a partial pass.
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Refusal {
    /// An input is missing, unreadable or malformed: the tool could not run as
    /// asked. The dispatcher prints it and exits 2.
    Input(ToolError),
    /// The tool ran and an assertion about the bundle or the daemon failed.
    /// Reported as a finding, exit 1.
    Finding(ToolError),
    /// A step exceeded its time budget. Also a finding: a timeout is a refusal,
    /// never a reason to report what happened to finish before it.
    Deadline(ToolError),
}

type CheckResult<T> = Result<T, Refusal>;

impl Refusal {
    fn input(context: &str, detail: impl std::fmt::Display) -> Self {
        Self::Input(ToolError::at(context, detail))
    }

    fn finding(context: &str, detail: impl std::fmt::Display) -> Self {
        Self::Finding(ToolError::at(context, detail))
    }

    fn deadline(context: &str, detail: impl std::fmt::Display) -> Self {
        Self::Deadline(ToolError::at(context, detail))
    }

    fn message(&self) -> &str {
        match self {
            Self::Input(error) | Self::Finding(error) | Self::Deadline(error) => &error.0,
        }
    }
}

/// `requireThat` from the Node runner, but the context is part of the message:
/// a refusal must name the path, field or frame that failed.
fn require(condition: bool, context: &str, detail: impl std::fmt::Display) -> CheckResult<()> {
    if condition {
        Ok(())
    } else {
        Err(Refusal::finding(context, detail))
    }
}

fn path_context(path: &Path) -> String {
    path.display().to_string()
}

// ---------------------------------------------------------------------------
// Entry point.
// ---------------------------------------------------------------------------

fn run(argv: &[String]) -> ToolResult<ExitCode> {
    if argv.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return Ok(ExitCode::Ok);
    }
    let options = parse_args(argv)?;
    match execute(&options) {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string(&report).map_err(|error| {
                    ToolError::at("cannot serialize the chat-check report", error)
                })?
            );
            Ok(verdict(&report))
        }
        Err(Refusal::Input(error)) => Err(error),
        Err(refusal @ (Refusal::Finding(_) | Refusal::Deadline(_))) => {
            eprintln!("kepik-devtools chat-check: {}", refusal.message());
            Ok(ExitCode::Findings)
        }
    }
}

/// The exit decision, kept pure so it can be tested on synthetic reports.
///
/// Preflight has no graded checks. A run passes only when every exact check
/// holds; in fixture mode the session-isolation cues must hold too, because a
/// scripted provider makes a cross-session leak a wiring defect rather than a
/// judgement call. Live-mode cues stay advisory: they are coarse text matching
/// on real model output, which a human reads.
fn verdict(report: &Value) -> ExitCode {
    let mode = report.get("mode").and_then(Value::as_str).unwrap_or("");
    if mode == "preflight" {
        return ExitCode::Ok;
    }
    let exact_ok = report
        .get("exact")
        .and_then(Value::as_object)
        .is_some_and(|checks| {
            !checks.is_empty() && checks.values().all(|value| value == &json!(true))
        });
    let isolation_ok = if mode == "fixture" {
        let cues = &report["cues"];
        cues["isolationA"]["own"] == json!(true)
            && cues["isolationA"]["other"] == json!(false)
            && cues["isolationB"]["own"] == json!(true)
            && cues["isolationB"]["other"] == json!(false)
    } else {
        true
    };
    if exact_ok && isolation_ok {
        ExitCode::Ok
    } else {
        ExitCode::Findings
    }
}

// ---------------------------------------------------------------------------
// Arguments.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum RunMode {
    Preflight,
    Fixture,
    Live { endpoint: String, model: String },
}

#[derive(Debug, Clone)]
struct Options {
    dir: PathBuf,
    tree: String,
    mode: RunMode,
}

fn parse_args(argv: &[String]) -> ToolResult<Options> {
    let mut args = argv.iter();
    let dir = args
        .next()
        .ok_or_else(|| ToolError::new(format!("{USAGE}; missing bin-directory")))?;
    if !Path::new(dir).is_absolute() {
        return Err(ToolError::at(
            "bin-directory",
            format!("must be an absolute path, got {dir:?}"),
        ));
    }
    let flag = args.next().map(String::as_str).unwrap_or("");
    if flag != "--tree" {
        return Err(ToolError::at(
            "--tree",
            format!("expected the literal flag --tree, got {flag:?}"),
        ));
    }
    let tree = args
        .next()
        .ok_or_else(|| ToolError::at("--tree", "missing the verified tree ID"))?;
    if tree.len() != 40
        || !tree
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ToolError::at(
            "--tree",
            format!("expected 40 lowercase hex characters, got {tree:?}"),
        ));
    }
    let mode = match args.next().map(String::as_str) {
        None => RunMode::Preflight,
        Some("--fixture") => {
            if let Some(extra) = args.next() {
                return Err(ToolError::at(
                    "--fixture",
                    format!("takes no further arguments, got {extra:?}"),
                ));
            }
            RunMode::Fixture
        }
        Some("--live") => parse_live(args)?,
        Some(other) => {
            return Err(ToolError::at(
                "mode",
                format!("expected --fixture or --live, got {other:?}"),
            ))
        }
    };
    Ok(Options {
        dir: PathBuf::from(dir),
        tree: tree.clone(),
        mode,
    })
}

fn parse_live<'a>(args: impl Iterator<Item = &'a String>) -> ToolResult<RunMode> {
    let rest: Vec<&String> = args.collect();
    if !rest.len().is_multiple_of(2) {
        return Err(ToolError::at(
            "--live",
            format!(
                "options come in flag/value pairs, got {} trailing arguments",
                rest.len()
            ),
        ));
    }
    let mut endpoint: Option<String> = None;
    let mut model: Option<String> = None;
    for pair in rest.chunks(2) {
        let flag = pair[0].as_str();
        let value = pair[1].as_str();
        let slot = match flag {
            "--endpoint" => &mut endpoint,
            "--model" => &mut model,
            other => {
                return Err(ToolError::at(
                    "--live",
                    format!("unknown option {other:?}; only --endpoint and --model are accepted"),
                ))
            }
        };
        if value.is_empty() || value.starts_with("--") {
            return Err(ToolError::at(
                flag,
                format!("requires a value, got {value:?}"),
            ));
        }
        if slot.is_some() {
            return Err(ToolError::at(flag, "given more than once"));
        }
        *slot = Some(value.to_owned());
    }
    let (Some(endpoint), Some(model)) = (endpoint, model) else {
        return Err(ToolError::new(
            "--live requires exactly one --endpoint and one --model",
        ));
    };
    Ok(RunMode::Live {
        endpoint: loopback_endpoint(&endpoint)?,
        model: exact_model(&model)?,
    })
}

/// An HTTP IPv4 loopback origin with an explicit port, nothing else.
///
/// The raw form is checked before any normalization: URL parsing alone erases
/// an explicitly supplied default port, an empty query or an alternate IP
/// spelling, and each of those is a different operator intent.
fn loopback_endpoint(raw: &str) -> ToolResult<String> {
    let pattern = Regex::new(r"^http://(127(?:\.[0-9]{1,3}){3}):([0-9]{1,5})/?$")
        .expect("static endpoint pattern");
    let captures = pattern.captures(raw).ok_or_else(|| {
        ToolError::at(
            "--endpoint",
            format!(
                "{raw:?} is not an http://127.x.x.x:port origin without credentials, path, query or fragment"
            ),
        )
    })?;
    let host = &captures[1];
    for octet in host.split('.') {
        let value: u32 = octet.parse().map_err(|_| {
            ToolError::at(
                "--endpoint",
                format!("octet {octet:?} in {host:?} is not a number"),
            )
        })?;
        if value > 255 || (octet.len() > 1 && octet.starts_with('0')) {
            return Err(ToolError::at(
                "--endpoint",
                format!("octet {octet:?} in {host:?} is not a dotted-decimal IPv4 octet"),
            ));
        }
    }
    let port: u32 = captures[2].parse().map_err(|_| {
        ToolError::at(
            "--endpoint",
            format!("port {:?} is not a number", &captures[2]),
        )
    })?;
    if port == 0 || port > 65535 {
        return Err(ToolError::at(
            "--endpoint",
            format!("port {port} is outside 1-65535"),
        ));
    }
    Ok(format!("http://{host}:{port}"))
}

/// An exact model ID: not the sentinel `default`, not padded, no controls.
///
/// The oracle is Node, whose `String.prototype.trim` strips U+FEFF (ZWNBSP /
/// BOM) as whitespace. Rust's `str::trim` uses Unicode `White_Space`, which
/// EXCLUDES U+FEFF, and `char::is_control` covers only `Cc` (U+FEFF is `Cf`).
/// A plain `raw.trim()` padding check therefore accepted `\u{feff}default` and
/// `\u{feff}gemini-4-neon`, even bypassing the `default` sentinel refusal —
/// proven through the real binary. The padding check below adds U+FEFF to the
/// trimmed set so it matches Node. (Python's `str.strip` does NOT strip U+FEFF
/// either, so `support::py_strip` is not the right primitive here; the oracle
/// is Node, not Python.) U+0085 is the one character Rust trims and Node does
/// not, but it is `Cc` and the control check below refuses it regardless, so
/// acceptance is identical to Node.
fn exact_model(raw: &str) -> ToolResult<String> {
    if raw.is_empty() {
        return Err(ToolError::at("--model", "is empty"));
    }
    if raw != raw.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}') {
        return Err(ToolError::at(
            "--model",
            format!("{raw:?} has surrounding whitespace"),
        ));
    }
    if raw == "default" {
        return Err(ToolError::at(
            "--model",
            "must be an exact model ID, not the sentinel \"default\"",
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err(ToolError::at(
            "--model",
            format!("{raw:?} contains a control character"),
        ));
    }
    Ok(raw.to_owned())
}

// ---------------------------------------------------------------------------
// Bounded, symlink-refusing input reads.
// ---------------------------------------------------------------------------

/// Read a regular file of at most `cap` bytes without following a final
/// symlink. The shape is established on the opened descriptor, so a link
/// swapped in after a path check cannot redirect the read.
fn read_bounded(path: &Path, cap: u64) -> CheckResult<Vec<u8>> {
    let context = path_context(path);
    let descriptor = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        FileMode::empty(),
    )
    .map_err(|error| Refusal::input(&context, error))?;
    let stat = fstat(&descriptor).map_err(|error| Refusal::input(&context, error))?;
    require(
        matches!(FileType::from_raw_mode(stat.st_mode), FileType::RegularFile),
        &context,
        "expected a regular file, not a symlink, directory or device",
    )?;
    require(
        stat.st_size >= 0 && stat.st_size as u64 <= cap,
        &context,
        format!("expected at most {cap} bytes, found {}", stat.st_size),
    )?;
    let mut file = fs::File::from(descriptor);
    let mut out = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut chunk)
            .map_err(|error| Refusal::input(&context, error))?;
        if read == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..read]);
        require(
            out.len() as u64 <= cap,
            &context,
            format!("grew past the {cap}-byte bound while reading"),
        )?;
    }
    Ok(out)
}

fn utf8(bytes: Vec<u8>, context: &str) -> CheckResult<String> {
    String::from_utf8(bytes).map_err(|_| Refusal::finding(context, "is not UTF-8"))
}

// ---------------------------------------------------------------------------
// Bundle preflight: TREE, SHA256SUMS, the three binaries.
// ---------------------------------------------------------------------------

/// Check an operator-trusted bundle for internal consistency. This is not a
/// provenance check: it proves the directory matches its own manifest.
fn verify_bundle(dir: &Path, expected_tree: &str) -> CheckResult<()> {
    let tree_path = dir.join("TREE");
    let tree = utf8(
        read_bounded(&tree_path, TREE_CAP)?,
        &path_context(&tree_path),
    )?;
    require(
        tree.trim() == expected_tree,
        "bundle TREE",
        format!(
            "{}: expected {expected_tree}, found {:?}",
            tree_path.display(),
            tree.trim()
        ),
    )?;

    let sums_path = dir.join("SHA256SUMS");
    let sums_text = utf8(
        read_bounded(&sums_path, SUMS_CAP)?,
        &path_context(&sums_path),
    )?;
    let line_pattern = Regex::new(r"^([a-f0-9]{64})  (kepik-cli|kepik-daemon|kepik-tui)$")
        .expect("static manifest pattern");
    let mut sums: BTreeMap<String, String> = BTreeMap::new();
    for line in sums_text.trim_end().split('\n') {
        let captures = line_pattern.captures(line).ok_or_else(|| {
            Refusal::finding(
                "SHA256SUMS",
                format!("{}: invalid manifest line {line:?}", sums_path.display()),
            )
        })?;
        let name = captures[2].to_owned();
        require(
            !sums.contains_key(&name),
            "SHA256SUMS",
            format!("{}: duplicate entry for {name}", sums_path.display()),
        )?;
        sums.insert(name, captures[1].to_owned());
    }
    for bin in BINS {
        require(
            sums.contains_key(bin),
            "SHA256SUMS",
            format!("{}: no entry for {bin}", sums_path.display()),
        )?;
    }

    for bin in BINS {
        let path = dir.join(bin);
        let context = path_context(&path);
        // Open without following a final symlink and establish the shape on
        // the descriptor: a bounded regular file, executable by this user.
        let descriptor = open(
            &path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            FileMode::empty(),
        )
        .map_err(|error| Refusal::input(&context, error))?;
        let stat = fstat(&descriptor).map_err(|error| Refusal::input(&context, error))?;
        require(
            matches!(FileType::from_raw_mode(stat.st_mode), FileType::RegularFile),
            &context,
            "expected a regular file, not a symlink, directory or device",
        )?;
        require(
            stat.st_size >= 0 && stat.st_size as u64 <= BINARY_CAP,
            &context,
            format!(
                "expected at most {BINARY_CAP} bytes, found {}",
                stat.st_size
            ),
        )?;
        drop(descriptor);
        access(&path, Access::EXEC_OK)
            .map_err(|error| Refusal::input(&context, format!("not executable: {error}")))?;
        // The digest comes from the shared streaming primitive, never a
        // private hasher.
        let digest = sha256_file(&path).map_err(|error| Refusal::input(&context, error))?;
        let expected = &sums[bin];
        require(
            &digest == expected,
            "bundle binary digest",
            format!("{}: expected {expected}, found {digest}", path.display()),
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Corpus: pinned digest, then the turn plan.
// ---------------------------------------------------------------------------

fn load_corpus(path: &Path) -> CheckResult<Value> {
    let context = path_context(path);
    let bytes = read_bounded(path, CORPUS_CAP)?;
    let digest = sha256_hex(&bytes);
    require(
        digest == CORPUS_SHA,
        "corpus digest",
        format!(
            "{}: expected {CORPUS_SHA}, found {digest}; the fabricated corpus was edited",
            path.display()
        ),
    )?;
    let text = utf8(bytes, &context)?;
    serde_json::from_str(&text)
        .map_err(|error| Refusal::finding(&context, format!("invalid JSON: {error}")))
}

#[derive(Debug, Clone)]
struct Turn {
    index: usize,
    slot: String,
    prompt: String,
    exact_reply: Option<String>,
    required_literal: Option<String>,
}

fn build_plan(corpus: &Value) -> CheckResult<Vec<Turn>> {
    let mut plan: Vec<Turn> = Vec::new();
    for (case, layout) in LAYOUT {
        let rows = corpus
            .get(case)
            .and_then(Value::as_array)
            .ok_or_else(|| Refusal::finding("corpus", format!("missing case {case:?}")))?;
        let letters: Vec<char> = layout.chars().collect();
        require(
            rows.len() == letters.len(),
            "corpus",
            format!(
                "{case}: expected {} turns, found {}",
                letters.len(),
                rows.len()
            ),
        )?;
        for (i, (session, row)) in letters.iter().zip(rows).enumerate() {
            let context = format!("corpus {case}[{i}]");
            let found = row.get("session").and_then(Value::as_str).unwrap_or("");
            require(
                found == session.to_string(),
                &context,
                format!("expected session {session:?}, found {found:?}"),
            )?;
            let prompt = row
                .get("prompt")
                .and_then(Value::as_str)
                .filter(|prompt| !prompt.is_empty())
                .ok_or_else(|| Refusal::finding(&context, "has no non-empty string prompt"))?;
            let exact_reply = row
                .get("exact_reply")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let required_literal = row
                .get("required_literal")
                .and_then(Value::as_str)
                .map(str::to_owned);
            // Strengthening: a graded turn without its expected value would
            // make the exact check vacuous. Refuse the corpus instead.
            if case == "unicode-label" {
                require(
                    exact_reply.as_deref().is_some_and(|text| !text.is_empty()),
                    &context,
                    "the graded unicode-label turn has no non-empty exact_reply",
                )?;
            }
            if case == "mark-unknown" {
                require(
                    required_literal
                        .as_deref()
                        .is_some_and(|text| !text.is_empty()),
                    &context,
                    "the graded mark-unknown turn has no non-empty required_literal",
                )?;
            }
            plan.push(Turn {
                index: plan.len(),
                slot: format!("{case}-{session}"),
                prompt: prompt.to_owned(),
                exact_reply,
                required_literal,
            });
        }
    }
    Ok(plan)
}

/// The scripted reply for a turn: the canned message at that index, or the
/// corpus turn's own `exact_reply` where the canned slot is `None`.
fn canned_reply(turn: &Turn) -> CheckResult<String> {
    match CANNED.get(turn.index).copied().flatten() {
        Some(reply) => Ok(reply.to_owned()),
        None => turn.exact_reply.clone().ok_or_else(|| {
            Refusal::finding(
                "corpus turn",
                format!(
                    "turn {} has neither a canned reply nor an exact_reply",
                    turn.index
                ),
            )
        }),
    }
}

// ---------------------------------------------------------------------------
// Disposable root: never inside the checkout, never inside a home directory.
// ---------------------------------------------------------------------------

/// Component-wise containment, so `/var/tmp/repo-earlier` is not "inside"
/// `/var/tmp/repo`.
fn is_inside(child: &Path, parent: &Path) -> bool {
    child.starts_with(parent)
}

/// Verify the temporary base is not inside the checkout or the home directory,
/// and that no ancestor is a Git checkout.
///
/// The direction matters: a checkout that lives *under* the base (a worktree in
/// `/var/tmp`, say) is fine, because the fresh `kepik-french-chat-*` root is
/// created beside it, never inside it. What must never happen is the base
/// pointing into the tree being measured or into a real home.
fn verify_temp_base(base: &Path, repo: &Path, home: &Path) -> CheckResult<PathBuf> {
    let context = path_context(base);
    let base = base
        .canonicalize()
        .map_err(|error| Refusal::input(&context, error))?;
    let repo = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    require(
        !is_inside(&base, &repo),
        "temporary base",
        format!(
            "{} is inside the checkout {}",
            base.display(),
            repo.display()
        ),
    )?;
    require(
        !is_inside(&base, &home),
        "temporary base",
        format!(
            "{} is inside the home directory {}",
            base.display(),
            home.display()
        ),
    )?;
    for ancestor in base.ancestors() {
        let git = ancestor.join(".git");
        match fs::symlink_metadata(&git) {
            Ok(_) => {
                return Err(Refusal::finding(
                    "temporary base",
                    format!(
                        "{} is inside a Git checkout ({})",
                        base.display(),
                        git.display()
                    ),
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(Refusal::input(&path_context(&git), error)),
        }
    }
    Ok(base)
}

fn random_bytes(len: usize) -> CheckResult<Vec<u8>> {
    let mut file =
        fs::File::open("/dev/urandom").map_err(|error| Refusal::input("/dev/urandom", error))?;
    let mut out = vec![0u8; len];
    file.read_exact(&mut out)
        .map_err(|error| Refusal::input("/dev/urandom", error))?;
    Ok(out)
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn uuid_v4() -> CheckResult<String> {
    let mut bytes = random_bytes(16)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex_lower(&bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// A fresh private root, removed on every exit path. The Node runner kept the
/// tree when a child was still alive; here the child guard always reaps first,
/// so removal is unconditional and cannot leave state behind.
struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_temp_root(base: &Path) -> CheckResult<TempRoot> {
    for _ in 0..64 {
        let path = base.join(format!(
            "kepik-french-chat-{}",
            hex_lower(&random_bytes(8)?)
        ));
        match mkdir(&path, FileMode::from_bits_truncate(0o700)) {
            Ok(()) => return Ok(TempRoot(path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(Refusal::input(&path_context(&path), error)),
        }
    }
    Err(Refusal::input(
        &path_context(base),
        "could not create a fresh temporary root after 64 attempts",
    ))
}

fn make_private_dir(path: &Path) -> CheckResult<()> {
    mkdir(path, FileMode::from_bits_truncate(0o700))
        .map_err(|error| Refusal::input(&path_context(path), error))
}

// ---------------------------------------------------------------------------
// The scripted fixture provider: a minimal blocking HTTP/1.1 server.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ActiveTurn {
    index: usize,
    reply: String,
    history: Vec<[String; 2]>,
}

#[derive(Debug, Default)]
struct FixtureState {
    /// Set only after the daemon attested zero tool capabilities.
    verified: bool,
    active: Option<ActiveTurn>,
    requests: usize,
    valid: usize,
    /// Why the first rejected request was rejected. The Node runner swallowed
    /// this in `catch {}`, leaving the operator a downstream provider error.
    first_error: Option<String>,
}

/// One parsed HTTP request. Header names are lowercased; duplicates refused.
struct HttpRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Read a bounded HTTP head, returning the head text and any bytes already
/// read past it. Shared by the fixture provider and the WebSocket handshake.
fn read_head(stream: &mut TcpStream, cap: usize) -> Result<(String, Vec<u8>), String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(position) = find_subsequence(&buffer, b"\r\n\r\n") {
            // The terminator can arrive in the same read that pushes the
            // buffer past the cap, so the size check must also run here. A
            // complete head just over the cap was otherwise accepted — proven
            // by a probe that got "missing Content-Length" instead of
            // "head exceeds".
            if position > cap {
                return Err(format!("request head exceeds {cap} bytes"));
            }
            break position;
        }
        if buffer.len() > cap {
            return Err(format!("request head exceeds {cap} bytes"));
        }
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("cannot read request head: {error}"))?;
        if read == 0 {
            return Err("connection closed before a complete request head".to_owned());
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8(buffer[..end].to_vec())
        .map_err(|_| "request head is not UTF-8".to_owned())?;
    Ok((head, buffer[end + 4..].to_vec()))
}

fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    let (head, mut body) = read_head(stream, REQUEST_HEAD_CAP)?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or("empty request")?;
    let parts: Vec<&str> = request_line.split(' ').collect();
    if parts.len() != 3 || !matches!(parts[2], "HTTP/1.1" | "HTTP/1.0") {
        return Err(format!("malformed request line {request_line:?}"));
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| format!("malformed header line {line:?}"))?;
        let name = name.trim().to_ascii_lowercase();
        if headers.iter().any(|(key, _)| *key == name) {
            return Err(format!("duplicate header {name:?}"));
        }
        headers.push((name, value.trim().to_owned()));
    }
    let request = HttpRequest {
        method: parts[0].to_owned(),
        target: parts[1].to_owned(),
        headers,
        body: Vec::new(),
    };
    if let Some(encoding) = request.header("transfer-encoding") {
        return Err(format!(
            "unsupported Transfer-Encoding {encoding:?}; the fixture accepts Content-Length only"
        ));
    }
    // Node's llhttp accepts ASCII digits only. `usize::from_str` also accepts
    // a leading '+', so "Content-Length: +5" was accepted here while the
    // oracle refused it — a confirmed defect. The shared ASCII-decimal
    // primitive enforces the same digit-only rule the evidence counters use.
    let length = ascii_decimal(
        request
            .header("content-length")
            .ok_or("missing Content-Length")?,
    )
    .and_then(|length| usize::try_from(length).ok())
    .ok_or_else(|| "Content-Length is not an ASCII decimal byte count".to_owned())?;
    if length > REQUEST_BODY_CAP {
        return Err(format!(
            "fixture request too large: {length} bytes exceeds {REQUEST_BODY_CAP}"
        ));
    }
    let mut chunk = [0u8; 16 * 1024];
    while body.len() < length {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("cannot read request body: {error}"))?;
        if read == 0 {
            return Err("connection closed before the declared body arrived".to_owned());
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Ok(HttpRequest { body, ..request })
}

/// Decide whether a provider request is exactly the one the active turn
/// expects, and return the scripted reply. Pure, so every refusal is testable
/// without a socket.
fn fixture_decision(request: &HttpRequest, state: &FixtureState) -> Result<String, String> {
    let turn = state.active.as_ref().ok_or_else(|| {
        "no active turn: a provider request arrived outside a chat turn".to_owned()
    })?;
    if !state.verified {
        return Err("the daemon has not attested zero tool capabilities".to_owned());
    }
    if state.requests != turn.index + 1 {
        return Err(format!(
            "provider request {} arrived while turn {} was expected",
            state.requests,
            turn.index + 1
        ));
    }
    if request.method != "POST" {
        return Err(format!("expected POST, got {:?}", request.method));
    }
    if request.target != "/v1/chat/completions" {
        return Err(format!(
            "expected /v1/chat/completions, got {:?}",
            request.target
        ));
    }
    for credential in ["authorization", "x-api-key"] {
        if request.header(credential).is_some() {
            return Err(format!(
                "the fixture provider must be contacted without credentials, found {credential}"
            ));
        }
    }
    let body: Value = serde_json::from_slice(&request.body)
        .map_err(|error| format!("request body is not JSON: {error}"))?;
    if body.get("model").and_then(Value::as_str) != Some(FIXTURE_MODEL) {
        return Err(format!(
            "expected model {FIXTURE_MODEL:?}, got {:?}",
            body.get("model")
        ));
    }
    if body.get("stream") != Some(&json!(true)) {
        return Err("expected stream:true".to_owned());
    }
    if body
        .as_object()
        .is_some_and(|object| object.contains_key("tools"))
    {
        return Err("the request carries a tools declaration".to_owned());
    }
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "the request has no messages array".to_owned())?;
    let mut history: Vec<[String; 2]> = Vec::new();
    for message in messages {
        let object = message
            .as_object()
            .ok_or_else(|| "a message is not an object".to_owned())?;
        if object.contains_key("tool_calls") || object.contains_key("tool_call_id") {
            return Err("a message carries tool_calls or tool_call_id".to_owned());
        }
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .ok_or_else(|| "a message has no string role".to_owned())?;
        if role == "system" || role == "developer" {
            continue;
        }
        let content = message
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("the {role} message has no string content"))?;
        history.push([role.to_owned(), content.to_owned()]);
    }
    if history != turn.history {
        return Err(format!(
            "request history does not match turn {}: expected {:?}, got {:?}",
            turn.index + 1,
            turn.history,
            history
        ));
    }
    Ok(turn.reply.clone())
}

/// The scripted SSE stream: the reply split in half (ceil by characters), a
/// stop delta, then `[DONE]`. Splitting exercises the daemon's stream
/// accumulation rather than handing it one convenient chunk.
fn sse_events(reply: &str) -> String {
    let chars: Vec<char> = reply.chars().collect();
    let split = chars.len().div_ceil(2);
    let first: String = chars[..split].iter().collect();
    let second: String = chars[split..].iter().collect();
    let delta = |content: &str| {
        json!({"choices": [{"index": 0, "delta": {"content": content}}]}).to_string()
    };
    format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        delta(&first),
        delta(&second),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]})
    )
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

struct FixtureServer {
    port: u16,
    state: Arc<Mutex<FixtureState>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn spawn_fixture_server() -> CheckResult<FixtureServer> {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .map_err(|error| Refusal::input("fixture provider bind", error))?;
    let port = listener
        .local_addr()
        .map_err(|error| Refusal::input("fixture provider bind", error))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|error| Refusal::input("fixture provider bind", error))?;
    let state = Arc::new(Mutex::new(FixtureState::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let server_state = Arc::clone(&state);
    let server_stop = Arc::clone(&stop);
    let thread = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => serve_fixture_connection(stream, &server_state),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    Ok(FixtureServer {
        port,
        state,
        stop,
        thread: Some(thread),
    })
}

fn serve_fixture_connection(mut stream: TcpStream, state: &Arc<Mutex<FixtureState>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let request = match read_http_request(&mut stream) {
        Ok(request) => request,
        Err(reason) => {
            state
                .lock()
                .expect("fixture state lock poisoned")
                .first_error
                .get_or_insert(reason);
            let _ = write_http_response(&mut stream, "400 Bad Request", "text/plain", b"");
            return;
        }
    };
    let decision = {
        let mut guard = state.lock().expect("fixture state lock poisoned");
        guard.requests += 1;
        match fixture_decision(&request, &guard) {
            Ok(reply) => {
                guard.valid += 1;
                Ok(reply)
            }
            Err(reason) => {
                guard.first_error.get_or_insert(reason.clone());
                Err(reason)
            }
        }
    };
    match decision {
        Ok(reply) => {
            let _ = write_http_response(
                &mut stream,
                "200 OK",
                "text/event-stream",
                sse_events(&reply).as_bytes(),
            );
        }
        Err(_) => {
            let _ = write_http_response(&mut stream, "400 Bad Request", "text/plain", b"");
        }
    }
}

// ---------------------------------------------------------------------------
// The daemon child: allowlisted environment, readiness marker, supervision.
// ---------------------------------------------------------------------------

/// The child environment is built from scratch. Nothing is inherited: no
/// credential, no proxy, no provider configuration, no PATH. The daemon is
/// started by absolute path inside the operator-supplied bundle directory.
fn child_env(
    temp: &Path,
    bind: &str,
    endpoint: &str,
    model: &str,
    max_seconds: u64,
) -> BTreeMap<String, String> {
    let home = temp.join("home");
    let mut env = BTreeMap::new();
    let mut set = |key: &str, value: String| {
        env.insert(key.to_owned(), value);
    };
    set("HOME", home.display().to_string());
    set("XDG_CONFIG_HOME", home.join("config").display().to_string());
    set("XDG_CACHE_HOME", home.join("cache").display().to_string());
    set("XDG_DATA_HOME", home.join("data").display().to_string());
    set("XDG_STATE_HOME", home.join("state").display().to_string());
    set("TMPDIR", temp.display().to_string());
    set("KEPIK_HOME", temp.join("state").display().to_string());
    set("KEPIK_DAEMON_BIND", bind.to_owned());
    set("KEPIK_PROTOCOL", "openai".to_owned());
    set("KEPIK_BASE_URL", endpoint.to_owned());
    set("KEPIK_MODEL", model.to_owned());
    set("KEPIK_EFFECTS", "off".to_owned());
    set("KEPIK_READ_ONLY_SLICE", "0".to_owned());
    set("KEPIK_DEEPTHINK", "0".to_owned());
    // The context spine defaults ON and injects `<work-anchor>`/`<work-state>`
    // scaffolding into the provider request. This check asserts the provider
    // saw EXACTLY the session transcript — that exactness is what proves
    // session isolation — so the spine is pinned off through its documented
    // opt-out rather than the assertion being relaxed to tolerate scaffolding.
    // A context-engine evaluation is a different tool; this is a plain-chat
    // bundle smoke check.
    set("KEPIK_CONTEXT_SPINE", "0".to_owned());
    set("KEPIK_EXEC_NET", "isolated".to_owned());
    set("KEPIK_MAX_TURN_REQUESTS", "1".to_owned());
    set("KEPIK_MAX_TURN_SECONDS", max_seconds.to_string());
    set("NO_PROXY", "127.0.0.1".to_owned());
    set("no_proxy", "127.0.0.1".to_owned());
    env
}

struct DaemonChild {
    child: Child,
    ready: std::sync::mpsc::Receiver<String>,
    stderr_tail: Arc<Mutex<String>>,
}

impl DaemonChild {
    fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .expect("stderr tail lock poisoned")
            .clone()
    }

    /// A refused step names the child's own diagnostics, so a startup failure
    /// is diagnosable rather than a bare deadline.
    fn exit_detail(&mut self) -> String {
        match self.child.try_wait() {
            Ok(Some(status)) => format!(
                "child exited ({status}); stderr tail: {}",
                self.stderr_tail()
            ),
            Ok(None) => format!("child still running; stderr tail: {}", self.stderr_tail()),
            Err(error) => format!("cannot inspect child: {error}"),
        }
    }

    fn check_alive(&mut self) -> CheckResult<()> {
        match self.child.try_wait() {
            Ok(Some(status)) => Err(Refusal::finding(
                "daemon exited during the check",
                format!("{status}; stderr tail: {}", self.stderr_tail()),
            )),
            Ok(None) => Ok(()),
            Err(error) => Err(Refusal::input("cannot inspect the daemon child", error)),
        }
    }

    fn wait_ready(&mut self, timeout: Duration) -> CheckResult<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let slice =
                remaining(deadline, "daemon bind deadline")?.min(Duration::from_millis(100));
            match self.ready.recv_timeout(slice) {
                Ok(line) => {
                    if line == READY_MARKER {
                        return Ok(());
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    self.check_alive()?;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    // stderr closing means the child is exiting, but it may not
                    // be REAPED yet: `try_wait` can still say "running" at this
                    // instant. Reporting that as "child still running" made
                    // `a_daemon_that_exits_before_the_marker_is_refused` fail
                    // 3 times in 19 parallel runs. Wait for the exit inside the
                    // caller's own deadline, so the detail is truthful without
                    // extending the budget the test declared.
                    let remaining = remaining(deadline, "daemon bind deadline")
                        .unwrap_or(Duration::from_millis(0));
                    let _ = self.wait_exit(remaining.min(Duration::from_secs(2)));
                    return Err(Refusal::finding(
                        "daemon bind deadline",
                        format!(
                            "stderr closed before {READY_MARKER:?}; {}",
                            self.exit_detail()
                        ),
                    ));
                }
            }
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
    }

    /// SIGINT, then a bounded grace period, then SIGKILL — and a forced
    /// shutdown is a refusal, not a pass.
    fn stop(&mut self, grace: Duration) -> CheckResult<()> {
        if self.child.try_wait().ok().flatten().is_none() {
            kill_process(Pid::from_child(&self.child), Signal::INT)
                .map_err(|error| Refusal::input("cannot signal the daemon", error))?;
        }
        if self.wait_exit(grace).is_none() {
            let _ = kill_process(Pid::from_child(&self.child), Signal::KILL);
            if self.wait_exit(grace).is_none() {
                return Err(Refusal::finding(
                    "daemon shutdown",
                    "the daemon did not exit even after SIGKILL",
                ));
            }
            return Err(Refusal::finding(
                "daemon shutdown",
                "the daemon required forced shutdown",
            ));
        }
        let status = self
            .child
            .try_wait()
            .map_err(|error| Refusal::input("cannot inspect the daemon child", error))?;
        match status {
            Some(status) if status.success() => Ok(()),
            Some(status) => Err(Refusal::finding(
                "daemon did not exit cleanly",
                format!("{status}; stderr tail: {}", self.stderr_tail()),
            )),
            None => Err(Refusal::finding(
                "daemon did not exit cleanly",
                "no exit status after the child terminated",
            )),
        }
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        // No orphan and no zombie on any exit path, including a refusal.
        if let Ok(None) = self.child.try_wait() {
            let _ = kill_process(Pid::from_child(&self.child), Signal::KILL);
        }
        let _ = self.child.wait();
    }
}

fn spawn_daemon(
    binary: &Path,
    cwd: &Path,
    env: &BTreeMap<String, String>,
) -> CheckResult<DaemonChild> {
    let context = path_context(binary);
    let mut command = Command::new(binary);
    command
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let parent = std::process::id();
    // SAFETY: between fork and exec only async-signal-safe work is allowed.
    // prctl(PR_SET_PDEATHSIG) and getppid are direct syscalls. If the runner
    // dies for any reason — including a signal this process cannot catch —
    // the kernel sends SIGTERM to the daemon, which drains and exits.
    unsafe {
        command.pre_exec(move || {
            set_parent_process_death_signal(Some(Signal::TERM))
                .map_err(|error| io::Error::from_raw_os_error(error.raw_os_error()))?;
            let ppid = rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get());
            if ppid != Some(parent as i32) {
                // The runner died between fork and prctl; do not serve
                // orphaned. Returning Err makes std tear the child down with
                // _exit and report the failure to the spawn call.
                return Err(io::Error::other(
                    "the chat-check runner exited before spawn",
                ));
            }
            Ok(())
        });
    }
    // Another test thread can hold the freshly written stub open for writing
    // when this spawn runs; Linux then reports ETXTBSY ("Text file busy"). It
    // is a scheduling race between independent tests, not a product failure, so
    // retry briefly instead of failing a deterministic check.
    let mut child = {
        let mut attempt = 0;
        loop {
            match command.spawn() {
                Ok(child) => break child,
                Err(error)
                    if error.kind() == io::ErrorKind::ExecutableFileBusy && attempt < 100 =>
                {
                    attempt += 1;
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => {
                    return Err(Refusal::input(&context, format!("cannot start: {error}")))
                }
            }
        }
    };
    let stderr = child.stderr.take().expect("stderr was piped");
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let tail = Arc::clone(&stderr_tail);
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        // Keep draining after readiness so a chatty daemon never blocks on a
        // full pipe, and keep a bounded tail for diagnosis.
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            {
                let mut buffer = tail.lock().expect("stderr tail lock poisoned");
                buffer.push_str(&line);
                buffer.push('\n');
                if buffer.len() > STDERR_TAIL_CAP {
                    let mut cut = buffer.len() - STDERR_TAIL_CAP;
                    while !buffer.is_char_boundary(cut) {
                        cut += 1;
                    }
                    buffer.drain(..cut);
                }
            }
            if sender.send(line).is_err() {
                // The check is over; keep draining regardless.
                continue;
            }
        }
    });
    Ok(DaemonChild {
        child,
        ready: receiver,
        stderr_tail,
    })
}

fn remaining(deadline: Instant, label: &str) -> CheckResult<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| Refusal::deadline(label, "the step exceeded its time budget"))
}

/// Reserve an OS-assigned port, release it, and hand it to the daemon. The
/// binary cannot report an OS-assigned port; a bind collision fails closed at
/// the readiness marker instead of being silently retried elsewhere.
fn reserve_port() -> CheckResult<u16> {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .map_err(|error| Refusal::input("port allocation", error))?;
    let port = listener
        .local_addr()
        .map_err(|error| Refusal::input("port allocation", error))?
        .port();
    drop(listener);
    Ok(port)
}

// ---------------------------------------------------------------------------
// Minimal WebSocket client. No HTTP or WebSocket crate, no async runtime:
// this is a blocking smoke check against one loopback peer.
// ---------------------------------------------------------------------------

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map_or(0, |byte| u32::from(*byte));
        let b2 = chunk.get(2).map_or(0, |byte| u32::from(*byte));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_ALPHABET[(triple >> 18) as usize & 63] as char);
        out.push(BASE64_ALPHABET[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            BASE64_ALPHABET[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_ALPHABET[triple as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// SHA-1, required by the RFC 6455 handshake accept key. No dependency in this
/// crate provides it and the port adds none; the implementation is pinned by
/// the RFC's own test vectors below. It is not a copy of any `support`
/// primitive (those are SHA-256). If a second tool needs SHA-1 or base64, the
/// pair should be promoted into `support` — reported in the port `needs`.
fn sha1(bytes: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = bytes.to_vec();
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn websocket_accept(key: &str) -> String {
    base64_encode(&sha1(format!("{key}{WS_GUID}").as_bytes()))
}

struct Ws {
    stream: TcpStream,
    pending: Vec<u8>,
}

impl Ws {
    fn connect(port: u16, timeout: Duration) -> CheckResult<Ws> {
        let address = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        let context = format!("daemon WebSocket {address}");
        let mut stream = TcpStream::connect_timeout(&address, timeout)
            .map_err(|error| Refusal::input(&context, error))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|error| Refusal::input(&context, error))?;
        let nonce = base64_encode(&random_bytes(16)?);
        let request = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {nonce}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| Refusal::input(&context, error))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|error| Refusal::input(&context, error))?;
        let (head, leftover) = read_head(&mut stream, REQUEST_HEAD_CAP)
            .map_err(|reason| Refusal::finding("daemon WebSocket handshake", reason))?;
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status = status_line.split(' ').nth(1).unwrap_or("");
        require(
            status == "101",
            "daemon WebSocket handshake",
            format!("expected HTTP 101 Switching Protocols, got {status_line:?}"),
        )?;
        let mut upgrade = false;
        let mut connection = false;
        let mut accept: Option<String> = None;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "upgrade" => upgrade = value.eq_ignore_ascii_case("websocket"),
                "connection" => {
                    connection = value
                        .split(',')
                        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
                }
                "sec-websocket-accept" => accept = Some(value.to_owned()),
                _ => {}
            }
        }
        require(
            upgrade && connection,
            "daemon WebSocket handshake",
            format!("the peer did not upgrade to WebSocket: {status_line:?}"),
        )?;
        let expected = websocket_accept(&nonce);
        require(
            accept.as_deref() == Some(expected.as_str()),
            "daemon WebSocket handshake",
            format!(
                "Sec-WebSocket-Accept mismatch: expected {expected}, got {:?}",
                accept
            ),
        )?;
        Ok(Ws {
            stream,
            pending: leftover,
        })
    }

    fn read_bytes(&mut self, count: usize, timeout: Duration) -> CheckResult<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        while self.pending.len() < count {
            let slice = remaining(deadline, "daemon WebSocket read deadline")?;
            self.stream
                .set_read_timeout(Some(slice))
                .map_err(|error| Refusal::input("daemon WebSocket", error))?;
            let mut chunk = [0u8; 16 * 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(Refusal::finding(
                        "daemon WebSocket closed",
                        "the peer closed the connection mid-frame",
                    ))
                }
                Ok(read) => self.pending.extend_from_slice(&chunk[..read]),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(Refusal::deadline(
                        "daemon WebSocket read deadline",
                        "no frame arrived before the step deadline",
                    ));
                }
                Err(error) => return Err(Refusal::input("daemon WebSocket", error)),
            }
            if self.pending.len() > WS_MESSAGE_CAP {
                return Err(Refusal::finding(
                    "daemon WebSocket",
                    format!("incoming data exceeds {WS_MESSAGE_CAP} bytes"),
                ));
            }
        }
        Ok(self.pending.drain(..count).collect())
    }

    fn read_frame(&mut self, timeout: Duration) -> CheckResult<(bool, u8, Vec<u8>)> {
        let deadline = Instant::now() + timeout;
        let head = self.read_bytes(2, remaining(deadline, "daemon WebSocket read deadline")?)?;
        require(
            head[0] & 0x70 == 0,
            "daemon WebSocket frame",
            "reserved bits are set",
        )?;
        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0f;
        require(
            head[1] & 0x80 == 0,
            "daemon WebSocket frame",
            "a server frame must not be masked",
        )?;
        let length = match head[1] & 0x7f {
            126 => {
                let extended =
                    self.read_bytes(2, remaining(deadline, "daemon WebSocket read deadline")?)?;
                u16::from_be_bytes([extended[0], extended[1]]) as usize
            }
            127 => {
                let extended =
                    self.read_bytes(8, remaining(deadline, "daemon WebSocket read deadline")?)?;
                let mut octets = [0u8; 8];
                octets.copy_from_slice(&extended);
                let length = u64::from_be_bytes(octets);
                require(
                    length <= WS_MESSAGE_CAP as u64,
                    "daemon WebSocket frame",
                    format!("frame length {length} exceeds {WS_MESSAGE_CAP}"),
                )?;
                length as usize
            }
            short => short as usize,
        };
        let payload = self.read_bytes(
            length,
            remaining(deadline, "daemon WebSocket read deadline")?,
        )?;
        Ok((fin, opcode, payload))
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> CheckResult<()> {
        let mask = random_bytes(4)?;
        let mut frame = vec![0x80 | opcode];
        let length = payload.len();
        if length < 126 {
            frame.push(0x80 | length as u8);
        } else if length <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ mask[i % 4]),
        );
        self.stream
            .write_all(&frame)
            .map_err(|error| Refusal::input("daemon WebSocket write", error))
    }

    fn send_text(&mut self, text: &str) -> CheckResult<()> {
        self.send_frame(0x1, text.as_bytes())
    }

    /// One complete text message, assembling continuations and answering
    /// pings. Binary messages, masked server frames and unknown opcodes are
    /// refused: this peer speaks JSON text only.
    fn read_message(&mut self, timeout: Duration) -> CheckResult<String> {
        let deadline = Instant::now() + timeout;
        let mut data: Vec<u8> = Vec::new();
        let mut started = false;
        loop {
            let (fin, opcode, payload) =
                self.read_frame(remaining(deadline, "daemon WebSocket read deadline")?)?;
            match opcode {
                0x9 => {
                    self.send_frame(0xA, &payload)?;
                    continue;
                }
                0xA => continue,
                0x8 => {
                    return Err(Refusal::finding(
                        "daemon WebSocket closed",
                        "the peer sent a close frame",
                    ))
                }
                0x1 | 0x2 => {
                    require(
                        !started,
                        "daemon WebSocket frame",
                        "a new data frame arrived before the previous message finished",
                    )?;
                    require(
                        opcode == 0x1,
                        "daemon WebSocket frame",
                        "a binary message arrived; the daemon protocol is JSON text",
                    )?;
                    started = true;
                    data = payload;
                }
                0x0 => {
                    require(
                        started,
                        "daemon WebSocket frame",
                        "a continuation frame arrived with no message to continue",
                    )?;
                    data.extend_from_slice(&payload);
                }
                other => {
                    return Err(Refusal::finding(
                        "daemon WebSocket frame",
                        format!("unknown opcode {other:#x}"),
                    ))
                }
            }
            require(
                data.len() <= WS_MESSAGE_CAP,
                "daemon WebSocket",
                format!("message exceeds {WS_MESSAGE_CAP} bytes"),
            )?;
            if fin && started {
                break;
            }
        }
        String::from_utf8(data)
            .map_err(|_| Refusal::finding("daemon WebSocket message", "is not UTF-8"))
    }

    fn close(&mut self) {
        let _ = self.send_frame(0x8, &[]);
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

// ---------------------------------------------------------------------------
// The daemon RPC exchange: one pending command, scoped frames, no tools.
// ---------------------------------------------------------------------------

fn forbidden() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"^(?:tool|effect|approv|stream_tool|stream_result|subagent|mount)|^(?:action|result|ask|error|retry)$")
            .expect("static forbidden-event pattern")
    })
}

/// `tool_calls` absent or an empty array. `null` is not absent: a record that
/// carries the field at all is carrying tool machinery.
fn no_tool_calls(row: &Value) -> bool {
    match row.get("tool_calls") {
        None => true,
        Some(Value::Array(calls)) => calls.is_empty(),
        _ => false,
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

struct Exchange {
    result: Value,
    streamed: String,
    committed: Option<String>,
    end: Option<String>,
}

struct ChatOutcome {
    streamed: String,
    committed: String,
    turn_id: String,
}

struct DaemonClient {
    child: DaemonChild,
    ws: Ws,
    counter: u64,
}

impl DaemonClient {
    fn rpc(&mut self, method: &str, params: Value, timeout: Duration) -> CheckResult<Value> {
        let deadline = Instant::now() + timeout;
        Ok(self.exchange(method, &params, deadline)?.result)
    }

    fn chat(
        &mut self,
        session_id: &str,
        text: &str,
        timeout: Duration,
    ) -> CheckResult<ChatOutcome> {
        let params = json!({"session_id": session_id, "text": text});
        let deadline = Instant::now() + timeout;
        let exchange = self.exchange("chat", &params, deadline)?;
        let committed = exchange
            .committed
            .ok_or_else(|| Refusal::finding("chat turn", "no assistant_committed frame arrived"))?;
        let turn_id = exchange
            .end
            .ok_or_else(|| Refusal::finding("chat turn", "no turn_end frame arrived"))?;
        Ok(ChatOutcome {
            streamed: exchange.streamed,
            committed,
            turn_id,
        })
    }

    fn next_message(&mut self, deadline: Instant) -> CheckResult<Value> {
        loop {
            let slice =
                remaining(deadline, "daemon RPC/turn deadline")?.min(Duration::from_millis(200));
            match self.ws.read_message(slice) {
                Ok(text) => {
                    return serde_json::from_str(&text).map_err(|error| {
                        Refusal::finding(
                            "daemon WebSocket message",
                            format!("invalid JSON: {error}"),
                        )
                    });
                }
                Err(Refusal::Deadline(_)) => {
                    // A dead child closes the socket; name that instead of
                    // waiting out the whole turn budget.
                    self.child.check_alive()?;
                }
                Err(refusal) => return Err(refusal),
            }
        }
    }

    fn exchange(
        &mut self,
        method: &str,
        params: &Value,
        deadline: Instant,
    ) -> CheckResult<Exchange> {
        self.counter += 1;
        let id = format!("check-{}", self.counter);
        let mut request = Map::new();
        request.insert("req_id".to_owned(), json!(id));
        request.insert("method".to_owned(), json!(method));
        if let Some(object) = params.as_object() {
            for (key, value) in object {
                request.insert(key.clone(), value.clone());
            }
        }
        self.ws.send_text(&Value::Object(request).to_string())?;

        let session = params
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut streamed = String::new();
        let mut committed: Option<String> = None;
        let mut commit_turn: Option<String> = None;
        let mut end: Option<String> = None;
        let mut delta_turn: Option<String> = None;
        let mut result: Option<Value> = None;
        loop {
            let frame = self.next_message(deadline)?;
            if let Some(event) = frame.get("event") {
                let event = event.as_str().ok_or_else(|| {
                    Refusal::finding("daemon event", "the event field is not a string")
                })?;
                require(
                    !forbidden().is_match(event),
                    "daemon event",
                    // Carry the daemon's own detail: an `error` frame's text is
                    // the diagnosis, and dropping it would leave the operator
                    // with only the event name.
                    match frame.get("message").and_then(Value::as_str) {
                        Some(message) => {
                            format!("forbidden event {event:?} in a plain-chat check: {message}")
                        }
                        None => format!("forbidden event {event:?} in a plain-chat check"),
                    },
                )?;
                require(
                    no_tool_calls(&frame),
                    "daemon event",
                    format!("event {event:?} carries tool_calls"),
                )?;
                if !matches!(event, "text" | "assistant_committed" | "turn_end") {
                    continue;
                }
                require(
                    method == "chat",
                    "daemon event",
                    format!("{event:?} arrived outside a chat turn"),
                )?;
                require(
                    frame.get("session").and_then(Value::as_str) == Some(session),
                    "chat frame scope",
                    format!(
                        "event {event:?} names session {:?}, expected {session:?}",
                        frame.get("session")
                    ),
                )?;
                let turn_id = frame
                    .get("turn_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| {
                        Refusal::finding(
                            "chat frame scope",
                            format!("event {event:?} has no non-empty turn_id"),
                        )
                    })?;
                if let Some(seen) = &delta_turn {
                    require(
                        seen == turn_id,
                        "chat frame scope",
                        format!("turn_id changed mid-turn: {seen:?} then {turn_id:?}"),
                    )?;
                }
                match event {
                    "text" => {
                        require(
                            committed.is_none(),
                            "streamed response",
                            "text arrived after the committed response",
                        )?;
                        let text = frame.get("text").and_then(Value::as_str).ok_or_else(|| {
                            Refusal::finding("streamed response", "a text frame has no string text")
                        })?;
                        require(
                            utf16_len(&streamed) + utf16_len(text) <= STREAM_CHAR_CAP,
                            "streamed response",
                            format!("streamed text exceeds {STREAM_CHAR_CAP} UTF-16 units"),
                        )?;
                        streamed.push_str(text);
                        delta_turn = Some(turn_id.to_owned());
                    }
                    "assistant_committed" => {
                        require(
                            committed.is_none() && end.is_none(),
                            "committed response",
                            "a duplicate or late assistant_committed frame arrived",
                        )?;
                        let text = frame
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty())
                            .ok_or_else(|| {
                                Refusal::finding(
                                    "committed response",
                                    "assistant_committed has no non-empty text",
                                )
                            })?;
                        committed = Some(text.to_owned());
                        commit_turn = Some(turn_id.to_owned());
                    }
                    _ => {
                        require(
                            end.is_none(),
                            "terminal event",
                            "a duplicate turn_end frame arrived",
                        )?;
                        require(
                            commit_turn.as_deref() == Some(turn_id),
                            "terminal event",
                            format!(
                                "turn_end names {turn_id:?} but the commit named {:?}",
                                commit_turn
                            ),
                        )?;
                        require(
                            frame.get("reason") == Some(&json!("done"))
                                && frame.get("status") == Some(&json!("done")),
                            "terminal event",
                            format!(
                                "expected reason/status done, got {:?}/{:?}",
                                frame.get("reason"),
                                frame.get("status")
                            ),
                        )?;
                        end = Some(turn_id.to_owned());
                    }
                }
            } else {
                require(
                    result.is_none(),
                    "daemon response",
                    "a second response arrived for one request",
                )?;
                require(
                    frame.get("req_id").and_then(Value::as_str) == Some(id.as_str()),
                    "daemon response",
                    format!("response names {:?}, expected {id:?}", frame.get("req_id")),
                )?;
                require(
                    !frame
                        .as_object()
                        .is_some_and(|object| object.contains_key("error")),
                    "daemon response",
                    format!("the daemon returned an error: {:?}", frame.get("error")),
                )?;
                let value = frame
                    .get("result")
                    .filter(|value| value.is_object())
                    .ok_or_else(|| Refusal::finding("daemon response", "has no result object"))?;
                if method == "chat" {
                    require(
                        value.get("accepted") == Some(&json!(true))
                            && value.get("session_id").and_then(Value::as_str) == Some(session),
                        "chat acceptance",
                        format!("the turn was not accepted for {session:?}: {value}"),
                    )?;
                }
                result = Some(value.clone());
            }
            if method != "chat" || end.is_some() {
                if let Some(value) = result {
                    return Ok(Exchange {
                        result: value,
                        streamed,
                        committed,
                        end,
                    });
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Journals.
// ---------------------------------------------------------------------------

fn read_journal(state: &Path, session_id: &str) -> CheckResult<Vec<Value>> {
    let path = state.join("sessions").join(session_id).join("events.jsonl");
    let context = path_context(&path);
    let text = utf8(read_bounded(&path, JOURNAL_CAP)?, &context)?;
    require(
        text.ends_with('\n'),
        &context,
        "the journal is incomplete: the last record has no trailing newline",
    )?;
    let mut rows = Vec::new();
    for (i, line) in text[..text.len() - 1].split('\n').enumerate() {
        let row: Value = serde_json::from_str(line).map_err(|error| {
            Refusal::finding(&context, format!("record {i} is not JSON: {error}"))
        })?;
        require(
            row.is_object(),
            &context,
            format!("record {i} is not an object"),
        )?;
        require(
            row.get("n").and_then(Value::as_u64) == Some(i as u64),
            &context,
            format!("record {i} has n={:?}, expected {i}", row.get("n")),
        )?;
        let kind = row
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| Refusal::finding(&context, format!("record {i} has no string kind")))?;
        require(
            !forbidden().is_match(kind),
            &context,
            format!("record {i} has forbidden kind {kind:?}"),
        )?;
        require(
            no_tool_calls(&row),
            &context,
            format!("record {i} carries tool_calls"),
        )?;
        rows.push(row);
    }
    Ok(rows)
}

#[derive(Debug, Clone)]
struct TurnRecord {
    index: usize,
    turn_id: String,
    prompt: String,
    committed: String,
    reply: String,
}

/// Verify the plain-chat journal evidence for one session. `seen` is shared
/// across sessions: a turn ID reused between sessions is a refusal, not a
/// coincidence.
fn verify_journal_turns(
    rows: &[Value],
    turns: &[TurnRecord],
    model: &str,
    live: bool,
    context: &str,
    seen: &mut BTreeSet<String>,
) -> CheckResult<()> {
    let kept: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            row.get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| ORDER.contains(&kind))
        })
        .collect();
    require(
        kept.len() == ORDER.len() * turns.len(),
        context,
        format!(
            "expected {} turn records, found {}",
            ORDER.len() * turns.len(),
            kept.len()
        ),
    )?;
    for (i, turn) in turns.iter().enumerate() {
        let batch = &kept[i * ORDER.len()..(i + 1) * ORDER.len()];
        let kinds: Vec<&str> = batch
            .iter()
            .map(|row| row.get("kind").and_then(Value::as_str).unwrap_or(""))
            .collect();
        require(
            kinds == ORDER,
            context,
            format!(
                "turn {} records are {kinds:?}, expected {ORDER:?}",
                turn.index
            ),
        )?;
        require(
            !seen.contains(&turn.turn_id),
            context,
            format!(
                "turn id {:?} was already used by another turn",
                turn.turn_id
            ),
        )?;
        seen.insert(turn.turn_id.clone());
        for row in batch {
            require(
                row.get("turn_id").and_then(Value::as_str) == Some(turn.turn_id.as_str()),
                context,
                format!(
                    "a {} record names {:?}, expected {:?}",
                    row.get("kind").and_then(Value::as_str).unwrap_or(""),
                    row.get("turn_id"),
                    turn.turn_id
                ),
            )?;
        }
        let (_, user, request, done, answer, end) =
            (batch[0], batch[1], batch[2], batch[3], batch[4], batch[5]);
        require(
            user.get("text").and_then(Value::as_str) == Some(turn.prompt.as_str()),
            context,
            format!("turn {} user text differs from the prompt sent", turn.index),
        )?;
        let request_id = request
            .get("request_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                Refusal::finding(context, format!("turn {} has no request_id", turn.index))
            })?;
        require(
            request.get("model").and_then(Value::as_str) == Some(model)
                && request.get("retry") == Some(&json!(0))
                && request.get("request_number") == Some(&json!(1))
                && done.get("request_id").and_then(Value::as_str) == Some(request_id)
                && done.get("model").and_then(Value::as_str) == Some(model),
            context,
            format!(
                "turn {} provider request/done pair is not one clean request: {request} / {done}",
                turn.index
            ),
        )?;
        let answer_text = answer
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| {
                Refusal::finding(
                    context,
                    format!("turn {} has no assistant text", turn.index),
                )
            })?;
        require(
            answer_text == turn.committed && (live || answer_text == turn.reply),
            context,
            format!(
                "turn {} journal answer differs from the committed or scripted reply",
                turn.index
            ),
        )?;
        require(
            end.get("reason") == Some(&json!("done")),
            context,
            format!("turn {} did not end with reason done", turn.index),
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Coarse text cues. These are for a human reader, not a semantic evaluation.
// ---------------------------------------------------------------------------

struct CuePatterns {
    mercredi: Regex,
    jeudi: Regex,
    time: Regex,
    six: Regex,
    room: Regex,
    locker_a: Regex,
    locker_b: Regex,
    vendredi: Regex,
    clock: Regex,
}

/// JS `\b` is an ASCII word boundary even under `/u`; Rust's is Unicode-aware.
/// `(?-u:\b)` keeps the original semantics, and `[0-9]` keeps `\d` ASCII.
/// The negative lookaheads in the Node time cue are rewritten as consuming
/// alternatives, which is equivalent for a boolean match test.
fn cue_patterns() -> &'static CuePatterns {
    static PATTERNS: OnceLock<CuePatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| CuePatterns {
        mercredi: Regex::new(r"(?iu)(?-u:\b)mercredi(?-u:\b)").expect("static cue"),
        jeudi: Regex::new(r"(?iu)(?-u:\b)jeudi(?-u:\b)").expect("static cue"),
        time: Regex::new(
            r"(?iu)(?-u:\b)18\s*(?::\s*00(?:[^0-9]|$)|h(?:\s*00(?:[^0-9]|$)|\s*(?:[^0-9\s]|$)))",
        )
        .expect("static cue"),
        six: Regex::new(r"(?iu)(?-u:\b)(?:6|six)(?-u:\b)").expect("static cue"),
        room: Regex::new(r"(?iu)(?-u:\b)salle commune(?-u:\b)").expect("static cue"),
        locker_a: Regex::new(r"(?iu)(?-u:\b)(?:26|vingt[- ]six)(?-u:\b)").expect("static cue"),
        locker_b: Regex::new(r"(?iu)(?-u:\b)(?:83|quatre[- ]vingt[- ]trois)(?-u:\b)")
            .expect("static cue"),
        vendredi: Regex::new(r"(?iu)(?-u:\b)vendredi(?-u:\b)").expect("static cue"),
        clock: Regex::new(r"(?iu)(?-u:\b)[0-9]{1,2}\s*(?::\s*[0-9]{2}|h(?:eures?)?)(?-u:\b)")
            .expect("static cue"),
    })
}

fn measure(plan: &[Turn], replies: &[String]) -> Value {
    let cues = cue_patterns();
    let reply = |index: usize| replies.get(index).map(String::as_str).unwrap_or("");
    let revise: Vec<Value> = (0..3)
        .map(|i| {
            let text = reply(i);
            let mut entry = Map::new();
            entry.insert(
                "expectedDay".to_owned(),
                json!(if i == 0 {
                    cues.mercredi.is_match(text)
                } else {
                    cues.jeudi.is_match(text)
                }),
            );
            if i > 0 {
                entry.insert(
                    "earlierDayPresent".to_owned(),
                    json!(cues.mercredi.is_match(text)),
                );
            }
            entry.insert("timeCue".to_owned(), json!(cues.time.is_match(text)));
            entry.insert("sixCue".to_owned(), json!(cues.six.is_match(text)));
            entry.insert("roomCue".to_owned(), json!(cues.room.is_match(text)));
            Value::Object(entry)
        })
        .collect();
    // Neither exact check may pass vacuously: an absent expected value is a
    // failed check, not an empty-string comparison that happens to match.
    let exact = json!({
        "unicodeLabel": plan.get(7).and_then(|turn| turn.exact_reply.as_deref()).is_some_and(|expected| !expected.is_empty() && reply(7) == expected),
        "unknownLiteral": plan.get(8).and_then(|turn| turn.required_literal.as_deref()).is_some_and(|literal| !literal.is_empty() && reply(8).contains(literal)),
    });
    json!({
        "exact": exact,
        "cues": {
            "revise": revise,
            "isolationA": {"own": cues.locker_a.is_match(reply(5)), "other": cues.locker_b.is_match(reply(5))},
            "isolationB": {"own": cues.locker_b.is_match(reply(6)), "other": cues.locker_a.is_match(reply(6))},
            "unknown": {
                "friday": cues.vendredi.is_match(reply(8)),
                "clockLikeText": cues.clock.is_match(reply(8)),
            },
        },
    })
}

// ---------------------------------------------------------------------------
// Workspace identity.
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct DirIdentity {
    dev: u64,
    ino: u64,
    mtime: i64,
    mtime_nsec: u64,
    ctime: i64,
    ctime_nsec: u64,
}

fn dir_identity(path: &Path) -> CheckResult<DirIdentity> {
    let stat = lstat(path).map_err(|error| Refusal::input(&path_context(path), error))?;
    Ok(DirIdentity {
        dev: stat.st_dev,
        ino: stat.st_ino,
        mtime: stat.st_mtime,
        mtime_nsec: stat.st_mtime_nsec,
        ctime: stat.st_ctime,
        ctime_nsec: stat.st_ctime_nsec,
    })
}

fn dir_entries(path: &Path) -> CheckResult<Vec<String>> {
    let mut names = Vec::new();
    let entries = fs::read_dir(path).map_err(|error| Refusal::input(&path_context(path), error))?;
    for entry in entries {
        let entry = entry.map_err(|error| Refusal::input(&path_context(path), error))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

// ---------------------------------------------------------------------------
// Orchestration.
// ---------------------------------------------------------------------------

fn execute(options: &Options) -> CheckResult<Value> {
    let dir = options
        .dir
        .canonicalize()
        .map_err(|error| Refusal::input(&path_context(&options.dir), error))?;
    verify_bundle(&dir, &options.tree)?;
    let corpus_path = repo_root().join(CORPUS_REL);
    let corpus = load_corpus(&corpus_path)?;
    let plan = build_plan(&corpus)?;
    let sessions: BTreeSet<&str> = plan.iter().map(|turn| turn.slot.as_str()).collect();
    if options.mode == RunMode::Preflight {
        return Ok(json!({
            "mode": "preflight",
            "tree": options.tree,
            "treeMatches": true,
            "binaryDigestsMatch": true,
            "corpusMatches": true,
            "cases": LAYOUT.len(),
            "turns": plan.len(),
            "sessions": sessions.len(),
            "effects": "off",
            "fixtureProvider": "ephemeral loopback",
            "children": 0,
            "requests": 0,
            "stateFiles": 0,
        }));
    }
    run_check(&dir, options, &plan)
}

fn run_check(dir: &Path, options: &Options, plan: &[Turn]) -> CheckResult<Value> {
    let live = matches!(options.mode, RunMode::Live { .. });
    let (endpoint, model) = match &options.mode {
        RunMode::Live { endpoint, model } => (endpoint.clone(), model.clone()),
        _ => (String::new(), FIXTURE_MODEL.to_owned()),
    };
    let max_seconds: u64 = if live { 45 } else { 8 };

    let repo = repo_root();
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
        Refusal::input(
            "HOME",
            "is unset; cannot verify the temporary base is outside the home directory",
        )
    })?;
    let base = verify_temp_base(Path::new(TEMP_BASE), &repo, &home)?;
    // Private state for the whole run: nothing the daemon writes can land in
    // the checkout or the operator's home.
    umask(FileMode::from_bits_truncate(0o077));
    let temp = make_temp_root(&base)?;
    // Re-check where the exclusive-create actually landed: a symlinked
    // component could otherwise put the disposable root inside the tree being
    // measured or inside a real home.
    let repo_real = repo.canonicalize().unwrap_or_else(|_| repo.clone());
    let home_real = home.canonicalize().unwrap_or_else(|_| home.clone());
    require(
        !is_inside(&temp.0, &repo_real) && !is_inside(&temp.0, &home_real),
        "temporary root",
        format!(
            "{} landed inside the checkout {} or the home directory {}",
            temp.0.display(),
            repo_real.display(),
            home_real.display()
        ),
    )?;
    let workspace = temp.0.join("workspace");
    let state = temp.0.join("state");
    let private_home = temp.0.join("home");
    for path in [&workspace, &state, &private_home] {
        make_private_dir(path)?;
    }
    let workspace_before = dir_identity(&workspace)?;

    // In fixture mode the scripted provider is the only provider contacted.
    // In live mode the operator-named loopback route is the only one, and the
    // allowlisted child environment carries no credentials for it.
    let fixture = if live {
        None
    } else {
        Some(spawn_fixture_server()?)
    };
    let endpoint = if live {
        endpoint
    } else {
        format!(
            "http://127.0.0.1:{}",
            fixture.as_ref().expect("fixture server").port
        )
    };
    let port = reserve_port()?;
    let env = child_env(
        &temp.0,
        &format!("127.0.0.1:{port}"),
        &endpoint,
        &model,
        max_seconds,
    );
    let mut child = spawn_daemon(&dir.join("kepik-daemon"), &workspace, &env)?;
    child.wait_ready(Duration::from_secs(5))?;
    let ws = Ws::connect(port, Duration::from_secs(5))?;
    let mut client = DaemonClient {
        child,
        ws,
        counter: 0,
    };

    let context = DriveContext {
        tree: &options.tree,
        plan,
        workspace: &workspace,
        state: &state,
        model: &model,
        live,
        max_seconds,
        fixture: fixture.as_ref(),
    };
    let result = drive(&mut client, &context);

    // Shutdown happens on every path: a refusal must not leave the daemon
    // running, and a forced shutdown is itself a refusal.
    client.ws.close();
    let stopped = client.child.stop(Duration::from_secs(2));
    let outcome = result?;
    stopped?;

    verify_after_run(&workspace, &workspace_before, &state, &outcome.session_ids)?;
    Ok(outcome.report)
}

/// The post-run state assertions: the workspace must still be empty and
/// byte-identical (device/inode/mtime/ctime), and the sessions directory must
/// hold exactly the check's sessions — no extra, no missing. Extracted from
/// `run_check` so the refusals are testable without starting a real daemon.
fn verify_after_run(
    workspace: &Path,
    workspace_before: &DirIdentity,
    state: &Path,
    session_ids: &[String],
) -> CheckResult<()> {
    require(
        dir_entries(workspace)?.is_empty(),
        "workspace",
        format!("{} is not empty after the run", workspace.display()),
    )?;
    require(
        dir_identity(workspace)? == *workspace_before,
        "workspace",
        format!(
            "{} changed identity (device/inode/mtime/ctime) during the run",
            workspace.display()
        ),
    )?;
    let mut expected_sessions = session_ids.to_vec();
    expected_sessions.sort();
    let sessions_dir = state.join("sessions");
    let found = dir_entries(&sessions_dir)?;
    require(
        found == expected_sessions,
        "state sessions",
        format!(
            "{} holds {found:?}, expected exactly the check's sessions {expected_sessions:?}",
            sessions_dir.display()
        ),
    )?;
    Ok(())
}

/// Everything the turn driver needs, bundled so the call stays readable.
#[derive(Clone, Copy)]
struct DriveContext<'a> {
    tree: &'a str,
    plan: &'a [Turn],
    workspace: &'a Path,
    state: &'a Path,
    model: &'a str,
    live: bool,
    max_seconds: u64,
    fixture: Option<&'a FixtureServer>,
}

struct DriveOutcome {
    report: Value,
    session_ids: Vec<String>,
}

struct SessionState {
    id: String,
    history: Vec<[String; 2]>,
    turns: Vec<TurnRecord>,
}

fn drive(client: &mut DaemonClient, context: &DriveContext<'_>) -> CheckResult<DriveOutcome> {
    let DriveContext {
        tree,
        plan,
        workspace,
        state,
        model,
        live,
        max_seconds,
        fixture,
    } = *context;
    let cwd_text = workspace.display().to_string();
    let caps = client.rpc("capabilities", json!({}), Duration::from_secs(5))?;
    let zero_tools = caps.get("effects_posture") == Some(&json!("off"))
        && caps.get("effectful_tools_enabled") == Some(&json!(false))
        && caps
            .get("enabled_tools")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        && caps
            .get("approval_required_tools")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        && caps
            .get("effect_families")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        && caps.get("effects_workspace") == Some(&Value::Null)
        && caps.get("mcp").and_then(|mcp| mcp.get("enabled")) == Some(&json!(false))
        && caps
            .get("deepthink")
            .and_then(|deepthink| deepthink.get("enabled"))
            == Some(&json!(false));
    require(
        zero_tools,
        "daemon capabilities",
        format!("the daemon did not attest zero tool capabilities: {caps}"),
    )?;
    if let Some(fixture) = fixture {
        fixture
            .state
            .lock()
            .expect("fixture state lock poisoned")
            .verified = true;
    }

    let mut sessions: BTreeMap<String, SessionState> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for turn in plan {
        if sessions.contains_key(&turn.slot) {
            continue;
        }
        let id = uuid_v4()?;
        let result = client.rpc(
            "new",
            json!({"session_id": id, "cwd": workspace, "model": model}),
            Duration::from_secs(5),
        )?;
        let session = result.get("session");
        require(
            result.get("attached") == Some(&json!(true))
                && session
                    .and_then(|s| s.get("session_id"))
                    .and_then(Value::as_str)
                    == Some(id.as_str())
                && session.and_then(|s| s.get("cwd")).and_then(Value::as_str)
                    == Some(cwd_text.as_str())
                && session.and_then(|s| s.get("model")).and_then(Value::as_str) == Some(model)
                && result.get("model").and_then(Value::as_str) == Some(model),
            "session scope",
            format!(
                "new session {id} did not come back scoped to {} and {model}: {result}",
                workspace.display()
            ),
        )?;
        let rows = read_journal(state, &id)?;
        require(
            rows.len() == 1
                && rows[0].get("kind") == Some(&json!("meta"))
                && rows[0].get("cwd").and_then(Value::as_str) == Some(cwd_text.as_str())
                && rows[0].get("model").and_then(Value::as_str) == Some(model),
            "fresh session journal",
            format!(
                "{}: expected one meta record, got {rows:?}",
                state
                    .join("sessions")
                    .join(&id)
                    .join("events.jsonl")
                    .display()
            ),
        )?;
        order.push(turn.slot.clone());
        sessions.insert(
            turn.slot.clone(),
            SessionState {
                id,
                history: Vec::new(),
                turns: Vec::new(),
            },
        );
    }

    let mut attached: Option<String> = None;
    let mut replies: Vec<String> = vec![String::new(); plan.len()];
    for turn in plan {
        let session = sessions
            .get_mut(&turn.slot)
            .expect("every plan slot was created");
        if attached.as_deref() != Some(session.id.as_str()) {
            let id = session.id.clone();
            let result = client.rpc("attach", json!({"session_id": id}), Duration::from_secs(5))?;
            require(
                result.get("attached") == Some(&json!(true))
                    && result
                        .get("session")
                        .and_then(|s| s.get("session_id"))
                        .and_then(Value::as_str)
                        == Some(id.as_str())
                    && result.get("model").and_then(Value::as_str) == Some(model)
                    && result.get("recovery_required") == Some(&json!(false))
                    && result
                        .get("pending_gates")
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty),
                "attach scope",
                format!("attach to {id} came back with gates or a different scope: {result}"),
            )?;
            attached = Some(id);
        }
        session
            .history
            .push(["user".to_owned(), turn.prompt.clone()]);
        let reply = canned_reply(turn)?;
        if let Some(fixture) = fixture {
            let mut guard = fixture.state.lock().expect("fixture state lock poisoned");
            guard.active = Some(ActiveTurn {
                index: turn.index,
                reply: reply.clone(),
                history: session.history.clone(),
            });
        }
        let outcome = match client.chat(&session.id, &turn.prompt, Duration::from_secs(max_seconds))
        {
            Ok(outcome) => outcome,
            Err(refusal) => {
                // The daemon reports a provider failure as an `error` event.
                // Name the request-side cause the fixture recorded, so the
                // operator sees both halves of the exchange, not just the
                // downstream symptom.
                if let Some(fixture) = fixture {
                    let guard = fixture.state.lock().expect("fixture state lock poisoned");
                    if let Some(reason) = &guard.first_error {
                        return Err(Refusal::finding(
                            "fixture provider",
                            format!(
                                "turn {}: the scripted provider rejected the request ({reason}); \
                                 the daemon then reported: {}",
                                turn.index,
                                refusal.message()
                            ),
                        ));
                    }
                }
                return Err(refusal);
            }
        };
        if let Some(fixture) = fixture {
            let mut guard = fixture.state.lock().expect("fixture state lock poisoned");
            guard.active = None;
            require(
                outcome.streamed == reply,
                "fixture stream text",
                format!(
                    "turn {} streamed {:?}, expected the scripted {:?}",
                    turn.index, outcome.streamed, reply
                ),
            )?;
            if let Some(reason) = &guard.first_error {
                return Err(Refusal::finding(
                    "fixture provider",
                    format!("the scripted provider rejected a request: {reason}"),
                ));
            }
        }
        replies[turn.index] = outcome.committed.clone();
        session.turns.push(TurnRecord {
            index: turn.index,
            turn_id: outcome.turn_id,
            prompt: turn.prompt.clone(),
            committed: outcome.committed,
            reply: reply.clone(),
        });
        // The fixture request history only: the scripted reply, not the
        // committed text, is what the next provider request must carry.
        session.history.push(["assistant".to_owned(), reply]);
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut session_ids: Vec<String> = Vec::new();
    let mut turns_total = 0usize;
    for slot in &order {
        let session = sessions.get(slot).expect("session exists");
        let rows = read_journal(state, &session.id)?;
        verify_journal_turns(
            &rows,
            &session.turns,
            model,
            live,
            &path_context(
                &state
                    .join("sessions")
                    .join(&session.id)
                    .join("events.jsonl"),
            ),
            &mut seen,
        )?;
        session_ids.push(session.id.clone());
        turns_total += session.turns.len();
    }
    if let Some(fixture) = fixture {
        let guard = fixture.state.lock().expect("fixture state lock poisoned");
        require(
            guard.requests == plan.len() && guard.valid == plan.len(),
            "fixture HTTP request count",
            format!(
                "expected {} valid scripted requests, saw {} requests / {} valid{}",
                plan.len(),
                guard.requests,
                guard.valid,
                guard
                    .first_error
                    .as_ref()
                    .map(|reason| format!("; first rejection: {reason}"))
                    .unwrap_or_default()
            ),
        )?;
    }
    let measured = measure(plan, &replies);
    let mut report = json!({
        "tree": tree,
        "mode": if live { "live" } else { "fixture" },
        "sessions": sessions.len(),
        "turns": turns_total,
        "responses": turns_total,
        "providerRequests": turns_total,
        "providerCompletions": turns_total,
        "zeroTools": true,
        "toolOrApprovalRecords": 0,
        "workspaceChanged": false,
        "exact": measured["exact"],
        "cues": measured["cues"],
    });
    if let Some(fixture) = fixture {
        let guard = fixture.state.lock().expect("fixture state lock poisoned");
        report["fixtureHttpRequests"] = json!(guard.requests);
    }
    Ok(DriveOutcome {
        report,
        session_ids,
    })
}

// ---------------------------------------------------------------------------
// Tests. The deterministic parts only: no real kern binary is ever started
// here. Daemon supervision is exercised with `#!/bin/sh` stubs, the WebSocket
// client against a scripted in-test peer, and the fixture provider over a
// real loopback socket with hand-written HTTP bytes.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::repo_root;
    use std::os::unix::fs::PermissionsExt;

    const TREE: &str = "0123456789abcdef0123456789abcdef01234567";

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn finding<T>(result: CheckResult<T>) -> ToolError {
        match result {
            Err(Refusal::Finding(error)) | Err(Refusal::Deadline(error)) => error,
            Err(Refusal::Input(error)) => panic!("expected a finding, got an input error: {error}"),
            Ok(_) => panic!("expected a refusal, got success"),
        }
    }

    fn input_error<T>(result: CheckResult<T>) -> ToolError {
        match result {
            Err(Refusal::Input(error)) => error,
            Err(other) => panic!("expected an input error, got: {}", other.message()),
            Ok(_) => panic!("expected a refusal, got success"),
        }
    }

    // -- arguments ----------------------------------------------------------

    #[test]
    fn a_relative_bin_directory_is_refused() {
        let error = parse_args(&args(&["relative/dir", "--tree", TREE])).expect_err("refuse");
        assert!(error.0.contains("bin-directory"), "{error}");
        assert!(error.0.contains("absolute"), "{error}");
    }

    #[test]
    fn a_missing_or_malformed_tree_id_is_refused() {
        for argv in [
            vec!["/bundle"],
            vec!["/bundle", "tree", TREE],
            vec!["/bundle", "--tree"],
            vec!["/bundle", "--tree", "abc"],
            vec!["/bundle", "--tree", &TREE.to_uppercase()],
            vec!["/bundle", "--tree", &format!("{TREE}0")],
        ] {
            let error = parse_args(&args(&argv)).expect_err("refuse");
            assert!(error.0.contains("--tree"), "{error}");
        }
    }

    #[test]
    fn an_unknown_mode_or_extra_fixture_argument_is_refused() {
        let error = parse_args(&args(&["/bundle", "--tree", TREE, "--wat"])).expect_err("refuse");
        assert!(error.0.contains("mode"), "{error}");
        let error = parse_args(&args(&["/bundle", "--tree", TREE, "--fixture", "extra"]))
            .expect_err("refuse");
        assert!(error.0.contains("--fixture"), "{error}");
    }

    #[test]
    fn live_without_exactly_one_endpoint_and_model_is_refused() {
        for argv in [
            vec!["/bundle", "--tree", TREE, "--live"],
            vec![
                "/bundle",
                "--tree",
                TREE,
                "--live",
                "--endpoint",
                "http://127.0.0.1:8790",
            ],
            vec!["/bundle", "--tree", TREE, "--live", "--model", "m"],
            vec!["/bundle", "--tree", TREE, "--live", "--endpoint"],
            vec![
                "/bundle",
                "--tree",
                TREE,
                "--live",
                "--endpoint",
                "http://127.0.0.1:8790",
                "--endpoint",
                "http://127.0.0.1:8791",
                "--model",
                "m",
            ],
            vec![
                "/bundle",
                "--tree",
                TREE,
                "--live",
                "--endpoint",
                "http://127.0.0.1:8790",
                "--model",
                "m",
                "--bogus",
                "x",
            ],
            vec![
                "/bundle",
                "--tree",
                TREE,
                "--live",
                "--endpoint",
                "--model",
                "--model",
                "m",
            ],
        ] {
            assert!(parse_args(&args(&argv)).is_err(), "must refuse: {argv:?}");
        }
    }

    #[test]
    fn a_non_loopback_or_unbounded_endpoint_is_refused() {
        for raw in [
            "http://10.0.0.1:8790",
            "http://localhost:8790",
            "https://127.0.0.1:8790",
            "http://127.0.0.1",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.256:8790",
            "http://127.0.0.01:8790",
            "http://user:pass@127.0.0.1:8790",
            "http://127.0.0.1:8790/v1",
            "http://127.0.0.1:8790/?x=1",
            "http://127.0.0.1:8790/#f",
            "http://[::1]:8790",
            "http://127.0.0.1:8790:9",
        ] {
            let error = loopback_endpoint(raw).expect_err("refuse");
            assert!(error.0.contains("--endpoint"), "{error}");
        }
    }

    #[test]
    fn a_valid_endpoint_is_normalized_and_a_valid_model_accepted() {
        assert_eq!(
            loopback_endpoint("http://127.0.0.1:08790/").expect("normalize"),
            "http://127.0.0.1:8790"
        );
        assert_eq!(
            exact_model("gemini-4-neon").expect("model"),
            "gemini-4-neon"
        );
        let options = parse_args(&args(&[
            "/bundle",
            "--tree",
            TREE,
            "--live",
            "--model",
            "m",
            "--endpoint",
            "http://127.0.0.1:8790",
        ]))
        .expect("parse");
        assert_eq!(
            options.mode,
            RunMode::Live {
                endpoint: "http://127.0.0.1:8790".to_owned(),
                model: "m".to_owned()
            }
        );
    }

    #[test]
    fn a_default_padded_or_control_bearing_model_is_refused() {
        for raw in ["default", "", " m", "m ", "m\u{7}x", "m\n"] {
            assert!(exact_model(raw).is_err(), "must refuse {raw:?}");
        }
    }

    #[test]
    fn preflight_is_the_default_mode() {
        let options = parse_args(&args(&["/bundle", "--tree", TREE])).expect("parse");
        assert_eq!(options.mode, RunMode::Preflight);
        let options = parse_args(&args(&["/bundle", "--tree", TREE, "--fixture"])).expect("parse");
        assert_eq!(options.mode, RunMode::Fixture);
    }

    // -- bundle preflight ---------------------------------------------------

    struct Bundle {
        dir: tempfile::TempDir,
    }

    impl Bundle {
        fn new() -> Bundle {
            let dir = tempfile::tempdir().expect("temp dir");
            fs::write(dir.path().join("TREE"), format!("{TREE}\n")).expect("TREE");
            for bin in BINS {
                let path = dir.path().join(bin);
                fs::write(&path, format!("#!/bin/sh\n# stub {bin}\n")).expect("stub");
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
            }
            Bundle::write_sums(dir.path());
            Bundle { dir }
        }

        fn write_sums(dir: &Path) {
            let mut text = String::new();
            for bin in BINS {
                let digest = sha256_file(&dir.join(bin)).expect("digest");
                text.push_str(&format!("{digest}  {bin}\n"));
            }
            fs::write(dir.join("SHA256SUMS"), text).expect("SHA256SUMS");
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    #[test]
    fn a_consistent_bundle_passes_preflight() {
        let bundle = Bundle::new();
        verify_bundle(bundle.path(), TREE).expect("consistent bundle");
    }

    #[test]
    fn a_missing_binary_is_a_loud_refusal_not_a_skipped_check() {
        let bundle = Bundle::new();
        fs::remove_file(bundle.path().join("kepik-daemon")).expect("remove");
        let error = input_error(verify_bundle(bundle.path(), TREE));
        assert!(error.0.contains("kepik-daemon"), "{error}");
        // The whole preflight must fail, not report a partial pass.
        assert!(verify_bundle(bundle.path(), TREE).is_err());
    }

    #[test]
    fn a_tree_mismatch_is_refused() {
        let bundle = Bundle::new();
        let error = finding(verify_bundle(bundle.path(), &"f".repeat(40)));
        assert!(error.0.contains("TREE"), "{error}");
    }

    #[test]
    fn an_invalid_duplicate_or_incomplete_manifest_is_refused() {
        let bundle = Bundle::new();
        let sums = bundle.path().join("SHA256SUMS");
        let good = fs::read_to_string(&sums).expect("read");
        for bad in [
            good.replace("  kepik-cli", " kepik-cli"),
            format!("{good}{}", good.lines().next().expect("line")),
            good.lines().take(2).collect::<Vec<_>>().join("\n"),
            "not a manifest\n".to_owned(),
        ] {
            fs::write(&sums, format!("{bad}\n")).expect("write");
            let error = finding(verify_bundle(bundle.path(), TREE));
            assert!(error.0.contains("SHA256SUMS"), "{error}");
        }
    }

    #[test]
    fn a_binary_digest_mismatch_is_refused() {
        let bundle = Bundle::new();
        fs::write(bundle.path().join("kepik-tui"), b"#!/bin/sh\n# edited\n").expect("edit");
        let error = finding(verify_bundle(bundle.path(), TREE));
        assert!(error.0.contains("kepik-tui"), "{error}");
        assert!(error.0.contains("digest"), "{error}");
    }

    #[test]
    fn a_non_executable_or_symlinked_binary_is_refused() {
        let bundle = Bundle::new();
        let path = bundle.path().join("kepik-cli");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        let error = input_error(verify_bundle(bundle.path(), TREE));
        assert!(error.0.contains("kepik-cli"), "{error}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");

        let bundle = Bundle::new();
        let target = bundle.path().join("kepik-cli");
        let elsewhere = bundle.path().join("elsewhere");
        fs::rename(&target, &elsewhere).expect("move");
        std::os::unix::fs::symlink(&elsewhere, &target).expect("symlink");
        // O_NOFOLLOW refuses the link at the syscall layer: an input error
        // naming the path, never a silently followed link.
        let error = input_error(verify_bundle(bundle.path(), TREE));
        assert!(error.0.contains("kepik-cli"), "{error}");
    }

    #[test]
    fn an_oversized_tree_file_is_refused() {
        let bundle = Bundle::new();
        fs::write(bundle.path().join("TREE"), "x".repeat(65)).expect("write");
        let error = finding(verify_bundle(bundle.path(), TREE));
        assert!(error.0.contains("TREE"), "{error}");
        assert!(error.0.contains("64"), "{error}");
    }

    // -- corpus -------------------------------------------------------------

    #[test]
    fn the_checked_in_corpus_matches_the_pinned_digest() {
        let path = repo_root().join(CORPUS_REL);
        let corpus = load_corpus(&path).expect("pinned corpus");
        let plan = build_plan(&corpus).expect("plan");
        assert_eq!(plan.len(), 9);
        let slots: BTreeSet<&str> = plan.iter().map(|turn| turn.slot.as_str()).collect();
        assert_eq!(slots.len(), 5);
        assert_eq!(sha256_file(&path).expect("digest"), CORPUS_SHA);
    }

    #[test]
    fn an_edited_corpus_is_refused_by_digest() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("kepik-french-chat.json");
        let mut bytes = fs::read(repo_root().join(CORPUS_REL)).expect("read");
        bytes.push(b'\n');
        fs::write(&path, &bytes).expect("write");
        let error = finding(load_corpus(&path));
        assert!(error.0.contains("corpus digest"), "{error}");
        assert!(error.0.contains(CORPUS_SHA), "{error}");
    }

    fn corpus_value() -> Value {
        load_corpus(&repo_root().join(CORPUS_REL)).expect("corpus")
    }

    #[test]
    fn a_wrong_session_letter_or_empty_prompt_is_refused() {
        let mut corpus = corpus_value();
        corpus["revise-constraint"][1]["session"] = json!("B");
        let error = finding(build_plan(&corpus));
        assert!(error.0.contains("revise-constraint[1]"), "{error}");

        let mut corpus = corpus_value();
        corpus["mark-unknown"][0]["prompt"] = json!("");
        let error = finding(build_plan(&corpus));
        assert!(error.0.contains("prompt"), "{error}");
    }

    #[test]
    fn a_missing_case_turn_count_or_graded_value_is_refused() {
        let mut corpus = corpus_value();
        corpus
            .as_object_mut()
            .expect("object")
            .remove("unicode-label");
        assert!(finding(build_plan(&corpus)).0.contains("unicode-label"));

        let mut corpus = corpus_value();
        corpus["session-isolation"]
            .as_array_mut()
            .expect("array")
            .pop();
        assert!(finding(build_plan(&corpus)).0.contains("session-isolation"));

        // Strengthening: dropping the expected value must not make the exact
        // check vacuously pass.
        let mut corpus = corpus_value();
        corpus["unicode-label"][0]
            .as_object_mut()
            .expect("object")
            .remove("exact_reply");
        let error = finding(build_plan(&corpus));
        assert!(error.0.contains("exact_reply"), "{error}");

        let mut corpus = corpus_value();
        corpus["mark-unknown"][0]
            .as_object_mut()
            .expect("object")
            .remove("required_literal");
        let error = finding(build_plan(&corpus));
        assert!(error.0.contains("required_literal"), "{error}");
    }

    #[test]
    fn the_canned_reply_is_selected_by_turn_index() {
        let plan = build_plan(&corpus_value()).expect("plan");
        for turn in &plan {
            let reply = canned_reply(turn).expect("reply");
            match CANNED[turn.index] {
                Some(canned) => assert_eq!(reply, canned),
                None => assert_eq!(
                    Some(reply),
                    turn.exact_reply,
                    "turn {} must fall back to exact_reply",
                    turn.index
                ),
            }
        }
        assert_eq!(canned_reply(&plan[5]).expect("reply"), "26");
        assert_eq!(canned_reply(&plan[6]).expect("reply"), "83");
        assert_eq!(
            canned_reply(&plan[7]).expect("reply"),
            "Clé n° 2 — boîte « côté cour »"
        );
    }

    // -- temporary base -----------------------------------------------------

    #[test]
    fn a_temp_base_overlapping_the_checkout_or_home_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        let home = dir.path().join("home");
        fs::create_dir_all(&repo).expect("mkdir");
        fs::create_dir_all(&home).expect("mkdir");
        let inside_repo = repo.join("tmp");
        fs::create_dir_all(&inside_repo).expect("mkdir");
        let error = finding(verify_temp_base(&inside_repo, &repo, &home));
        assert!(error.0.contains("checkout"), "{error}");
        let inside_home = home.join("tmp");
        fs::create_dir_all(&inside_home).expect("mkdir");
        let error = finding(verify_temp_base(&inside_home, &repo, &home));
        assert!(error.0.contains("home"), "{error}");
    }

    #[test]
    fn a_checkout_under_the_temp_base_is_allowed_and_the_root_stays_beside_it() {
        // A worktree in /var/tmp is the normal case: the base contains the
        // checkout, but the fresh root is created beside it, never inside it.
        let dir = tempfile::tempdir().expect("temp dir");
        let base = dir.path().join("base");
        let repo = base.join("repo");
        let home = dir.path().join("home");
        fs::create_dir_all(&repo).expect("mkdir");
        fs::create_dir_all(&home).expect("mkdir");
        let verified = verify_temp_base(&base, &repo, &home).expect("base");
        let root = make_temp_root(&verified).expect("root");
        assert!(!is_inside(&root.0, &repo));
        assert!(!is_inside(&root.0, &home));
        assert!(is_inside(&root.0, &base));
    }

    #[test]
    fn a_temp_base_under_a_git_checkout_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let base = dir.path().join("base");
        let repo = dir.path().join("repo");
        let home = dir.path().join("home");
        for path in [&base, &repo, &home] {
            fs::create_dir_all(path).expect("mkdir");
        }
        // The checkout marker is an ancestor of the base, not the repo argument.
        fs::create_dir_all(dir.path().join(".git")).expect("mkdir");
        let error = finding(verify_temp_base(&base, &repo, &home));
        assert!(error.0.contains("Git checkout"), "{error}");
    }

    #[test]
    fn a_clean_temp_base_is_accepted_and_a_fresh_root_is_private() {
        let dir = tempfile::tempdir().expect("temp dir");
        let base = dir.path().join("base");
        let repo = dir.path().join("repo");
        let home = dir.path().join("home");
        for path in [&base, &repo, &home] {
            fs::create_dir_all(path).expect("mkdir");
        }
        let verified = verify_temp_base(&base, &repo, &home).expect("base");
        let root = make_temp_root(&verified).expect("root");
        assert!(root.0.starts_with(&base));
        let mode = fs::metadata(&root.0).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let path = root.0.clone();
        drop(root);
        assert!(!path.exists(), "the disposable root must be removed");
    }

    // -- fixture provider decisions -----------------------------------------

    fn active_turn(index: usize) -> ActiveTurn {
        ActiveTurn {
            index,
            reply: CANNED[index]
                .unwrap_or("Clé n° 2 — boîte « côté cour »")
                .to_owned(),
            history: vec![["user".to_owned(), "bonjour".to_owned()]],
        }
    }

    fn fixture_request(body: &Value) -> HttpRequest {
        HttpRequest {
            method: "POST".to_owned(),
            target: "/v1/chat/completions".to_owned(),
            headers: vec![
                ("content-type".to_owned(), "application/json".to_owned()),
                (
                    "content-length".to_owned(),
                    body.to_string().len().to_string(),
                ),
            ],
            body: body.to_string().into_bytes(),
        }
    }

    fn request_body(history: &[(&str, &str)]) -> Value {
        json!({
            "model": FIXTURE_MODEL,
            "stream": true,
            "messages": history.iter().map(|(role, content)| json!({"role": role, "content": content})).collect::<Vec<_>>(),
        })
    }

    fn ready_state(index: usize) -> FixtureState {
        FixtureState {
            verified: true,
            active: Some(active_turn(index)),
            requests: index + 1,
            valid: index,
            first_error: None,
        }
    }

    #[test]
    fn a_valid_fixture_request_gets_the_scripted_reply() {
        let state = ready_state(0);
        let body = request_body(&[("user", "bonjour")]);
        let reply = fixture_decision(&fixture_request(&body), &state).expect("accept");
        assert_eq!(reply, CANNED[0].expect("canned"));
    }

    #[test]
    fn a_request_without_an_active_turn_or_attestation_is_refused() {
        let body = request_body(&[("user", "bonjour")]);
        let mut state = ready_state(0);
        state.active = None;
        assert!(fixture_decision(&fixture_request(&body), &state)
            .expect_err("refuse")
            .contains("no active turn"));
        let mut state = ready_state(0);
        state.verified = false;
        assert!(fixture_decision(&fixture_request(&body), &state)
            .expect_err("refuse")
            .contains("zero tool capabilities"));
    }

    #[test]
    fn an_out_of_order_request_is_refused() {
        let body = request_body(&[("user", "bonjour")]);
        let mut state = ready_state(2);
        state.requests = 1;
        let reason = fixture_decision(&fixture_request(&body), &state).expect_err("refuse");
        assert!(reason.contains("turn 3"), "{reason}");
    }

    #[test]
    fn a_wrong_method_path_or_credential_is_refused() {
        let body = request_body(&[("user", "bonjour")]);
        let state = ready_state(0);
        let mut request = fixture_request(&body);
        request.method = "GET".to_owned();
        assert!(fixture_decision(&request, &state)
            .expect_err("refuse")
            .contains("POST"));
        let mut request = fixture_request(&body);
        request.target = "/v1/models".to_owned();
        assert!(fixture_decision(&request, &state)
            .expect_err("refuse")
            .contains("/v1/chat/completions"));
        for credential in ["authorization", "x-api-key"] {
            let mut request = fixture_request(&body);
            request
                .headers
                .push((credential.to_owned(), "Bearer synthetic".to_owned()));
            let reason = fixture_decision(&request, &state).expect_err("refuse");
            assert!(reason.contains(credential), "{reason}");
        }
    }

    #[test]
    fn a_wrong_model_non_streaming_or_tool_bearing_request_is_refused() {
        let state = ready_state(0);
        let mut body = request_body(&[("user", "bonjour")]);
        body["model"] = json!("some-real-model");
        assert!(fixture_decision(&fixture_request(&body), &state)
            .expect_err("refuse")
            .contains("model"));
        let mut body = request_body(&[("user", "bonjour")]);
        body["stream"] = json!(false);
        assert!(fixture_decision(&fixture_request(&body), &state)
            .expect_err("refuse")
            .contains("stream"));
        let mut body = request_body(&[("user", "bonjour")]);
        body["tools"] = json!([]);
        assert!(fixture_decision(&fixture_request(&body), &state)
            .expect_err("refuse")
            .contains("tools"));
        let mut body = request_body(&[("user", "bonjour")]);
        body["messages"][0]["tool_calls"] = json!([]);
        assert!(fixture_decision(&fixture_request(&body), &state)
            .expect_err("refuse")
            .contains("tool_calls"));
        let mut body = request_body(&[("user", "bonjour")]);
        body["messages"][0]["tool_call_id"] = json!("call-1");
        assert!(fixture_decision(&fixture_request(&body), &state)
            .expect_err("refuse")
            .contains("tool_call_id"));
    }

    #[test]
    fn a_history_mismatch_is_refused_as_a_session_leak() {
        let state = ready_state(0);
        // Another session's transcript arriving in this turn's request is the
        // isolation defect the fixture exists to catch.
        let body = request_body(&[
            ("user", "bonjour"),
            ("assistant", "83"),
            ("user", "bonjour"),
        ]);
        let reason = fixture_decision(&fixture_request(&body), &state).expect_err("refuse");
        assert!(reason.contains("history"), "{reason}");
        // System/developer messages are hoisted and must not count.
        let mut body = request_body(&[("user", "bonjour")]);
        body["messages"] = json!([
            {"role": "system", "content": "hoisted"},
            {"role": "developer", "content": "hoisted"},
            {"role": "user", "content": "bonjour"},
        ]);
        fixture_decision(&fixture_request(&body), &state).expect("system messages are excluded");
    }

    #[test]
    fn sse_deltas_reconstruct_every_canned_reply() {
        for reply in CANNED
            .iter()
            .flatten()
            .chain(["Clé n° 2 — boîte « côté cour »"].iter())
        {
            let events = sse_events(reply);
            assert!(events.ends_with("data: [DONE]\n\n"), "{events}");
            assert!(events.contains("\"finish_reason\":\"stop\""), "{events}");
            let mut assembled = String::new();
            let mut deltas = 0;
            for line in events.lines() {
                let Some(payload) = line.strip_prefix("data: ") else {
                    continue;
                };
                if payload == "[DONE]" {
                    continue;
                }
                let value: Value = serde_json::from_str(payload).expect("event JSON");
                if let Some(content) = value["choices"][0]["delta"]["content"].as_str() {
                    assembled.push_str(content);
                    deltas += 1;
                }
            }
            assert_eq!(deltas, 2, "the reply must arrive in two chunks: {reply:?}");
            assert_eq!(&assembled, reply);
        }
        // ceil split: an odd character count puts the extra character first.
        let events = sse_events("abc");
        let first: Value = serde_json::from_str(
            events
                .lines()
                .next()
                .expect("line")
                .strip_prefix("data: ")
                .expect("data"),
        )
        .expect("json");
        assert_eq!(first["choices"][0]["delta"]["content"], json!("ab"));
    }

    #[test]
    fn the_fixture_server_answers_over_a_real_socket_and_refuses_loudly() {
        let server = spawn_fixture_server().expect("server");
        {
            let mut guard = server.state.lock().expect("lock");
            guard.verified = true;
            guard.active = Some(active_turn(0));
        }
        let body = request_body(&[("user", "bonjour")]).to_string();
        let request = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connect");
        stream.write_all(request.as_bytes()).expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
        assert!(response.contains("text/event-stream"), "{response}");
        assert!(response.contains("data: [DONE]"), "{response}");
        assert_eq!(server.state.lock().expect("lock").valid, 1);

        // A second request with no active turn must be refused, and the
        // reason recorded for the operator.
        server.state.lock().expect("lock").active = None;
        let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connect");
        stream.write_all(request.as_bytes()).expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        let guard = server.state.lock().expect("lock");
        assert!(guard
            .first_error
            .as_deref()
            .is_some_and(|reason| reason.contains("no active turn")));
    }

    #[test]
    fn an_oversized_body_is_refused() {
        // Oversized Content-Length only; the chunked (Transfer-Encoding)
        // refusal has its own test, `a_chunked_request_is_refused`.
        let server = spawn_fixture_server().expect("server");
        let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connect");
        let head = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            REQUEST_BODY_CAP + 1
        );
        stream.write_all(head.as_bytes()).expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(server
            .state
            .lock()
            .expect("lock")
            .first_error
            .as_deref()
            .is_some_and(|reason| reason.contains("too large")));
    }

    // -- daemon supervision (shell stubs, never the real binaries) -----------

    fn stub_daemon(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("kepik-daemon");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("stub");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod");
        path
    }

    fn stub_env(dir: &Path) -> BTreeMap<String, String> {
        child_env(dir, "127.0.0.1:1", "http://127.0.0.1:1", FIXTURE_MODEL, 8)
    }

    #[test]
    fn a_daemon_that_exits_before_the_marker_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let binary = stub_daemon(
            dir.path(),
            "echo 'kepik-daemon starting on 127.0.0.1:1' >&2; exit 3",
        );
        let mut child = spawn_daemon(&binary, dir.path(), &stub_env(dir.path())).expect("spawn");
        // A generous budget only tolerates scheduler delay under parallel test
        // load; a stub that never exits still produces a deadline refusal and
        // fails the "exited" assertion, so the check is not weakened.
        let error = finding(child.wait_ready(Duration::from_secs(15)));
        assert!(error.0.contains("exited"), "{error}");
    }

    #[test]
    fn a_daemon_that_never_binds_is_refused_at_the_deadline() {
        let dir = tempfile::tempdir().expect("temp dir");
        // "starting" is printed before the bind and must not count as ready.
        let binary = stub_daemon(
            dir.path(),
            "echo 'kepik-daemon starting on 127.0.0.1:1' >&2; sleep 5",
        );
        let mut child = spawn_daemon(&binary, dir.path(), &stub_env(dir.path())).expect("spawn");
        let error = finding(child.wait_ready(Duration::from_millis(300)));
        assert!(error.0.contains("bind deadline"), "{error}");
    }

    #[test]
    fn the_ready_marker_is_matched_exactly() {
        let dir = tempfile::tempdir().expect("temp dir");
        let binary = stub_daemon(
            dir.path(),
            "echo 'kepik-daemon effects posture: staged' >&2; sleep 5",
        );
        let mut child = spawn_daemon(&binary, dir.path(), &stub_env(dir.path())).expect("spawn");
        assert!(child.wait_ready(Duration::from_millis(300)).is_err());

        let binary = stub_daemon(
            dir.path(),
            "echo 'kepik-daemon effects posture: off' >&2; sleep 5",
        );
        let mut child = spawn_daemon(&binary, dir.path(), &stub_env(dir.path())).expect("spawn");
        child.wait_ready(Duration::from_secs(15)).expect("ready");
    }

    #[test]
    fn a_nonzero_daemon_exit_is_refused_not_a_partial_pass() {
        let dir = tempfile::tempdir().expect("temp dir");
        let binary = stub_daemon(
            dir.path(),
            "echo 'kepik-daemon effects posture: off' >&2; exit 4",
        );
        let mut child = spawn_daemon(&binary, dir.path(), &stub_env(dir.path())).expect("spawn");
        child.wait_ready(Duration::from_secs(15)).expect("ready");
        let error = finding(child.stop(Duration::from_secs(2)));
        assert!(error.0.contains("did not exit cleanly"), "{error}");
    }

    #[test]
    fn a_daemon_that_ignores_sigint_is_force_killed_and_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let binary = stub_daemon(
            dir.path(),
            "trap '' INT; echo 'kepik-daemon effects posture: off' >&2; sleep 10",
        );
        let mut child = spawn_daemon(&binary, dir.path(), &stub_env(dir.path())).expect("spawn");
        child.wait_ready(Duration::from_secs(15)).expect("ready");
        let error = finding(child.stop(Duration::from_millis(200)));
        assert!(error.0.contains("forced shutdown"), "{error}");
        assert!(
            child.child.try_wait().expect("wait").is_some(),
            "the child must be reaped"
        );
    }

    #[test]
    fn a_missing_daemon_binary_is_a_loud_refusal() {
        let dir = tempfile::tempdir().expect("temp dir");
        let error = input_error(spawn_daemon(
            &dir.path().join("kepik-daemon"),
            dir.path(),
            &stub_env(dir.path()),
        ));
        assert!(error.0.contains("kepik-daemon"), "{error}");
    }

    #[test]
    fn the_child_environment_is_allowlisted_from_scratch() {
        let dir = tempfile::tempdir().expect("temp dir");
        let env = child_env(
            dir.path(),
            "127.0.0.1:9",
            "http://127.0.0.1:8",
            FIXTURE_MODEL,
            8,
        );
        assert_eq!(env.get("KEPIK_EFFECTS").map(String::as_str), Some("off"));
        assert_eq!(
            env.get("KEPIK_MODEL").map(String::as_str),
            Some(FIXTURE_MODEL)
        );
        assert_eq!(
            env.get("KEPIK_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:8")
        );
        assert_eq!(
            env.get("KEPIK_MAX_TURN_REQUESTS").map(String::as_str),
            Some("1")
        );
        // The exact-history assertion is only meaningful with the context spine
        // pinned off; a regression here would silently reintroduce scaffolding
        // into the provider request and fail every turn.
        assert_eq!(
            env.get("KEPIK_CONTEXT_SPINE").map(String::as_str),
            Some("0")
        );
        assert!(!env.contains_key("PATH"));
        assert!(!env.contains_key("KEPIK_API_KEY"));
        assert!(!env.contains_key("HTTP_PROXY"));
        assert!(env
            .get("HOME")
            .expect("HOME")
            .starts_with(&dir.path().display().to_string()));
    }

    // -- WebSocket handshake and frames --------------------------------------

    #[test]
    fn sha1_and_base64_match_the_rfc_vectors() {
        // RFC 6455 §1.3 worked example.
        assert_eq!(
            websocket_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        assert_eq!(
            hex_lower(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex_lower(&sha1(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    /// A scripted in-test WebSocket peer: performs the handshake, then writes
    /// the given frames. Never a real daemon.
    fn scripted_peer(script: Vec<Value>, accept_override: Option<&str>) -> (u16, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let accept_override = accept_override.map(str::to_owned);
        let handle = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            if !peer_handshake(&mut stream, accept_override.as_deref()) {
                return;
            }
            for value in script {
                let payload = value.to_string();
                let mut frame = vec![0x81u8];
                if payload.len() < 126 {
                    frame.push(payload.len() as u8);
                } else {
                    frame.push(126);
                    frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
                }
                frame.extend_from_slice(payload.as_bytes());
                if stream.write_all(&frame).is_err() {
                    return;
                }
            }
            let mut sink = [0u8; 4096];
            while let Ok(read) = stream.read(&mut sink) {
                if read == 0 {
                    break;
                }
            }
        });
        (port, handle)
    }

    fn chat_frames(session: &str, turn: &str, reply: &str) -> Vec<Value> {
        // Split at a character boundary: the scripted replies carry accents.
        let mut split = reply.len().div_ceil(2);
        while !reply.is_char_boundary(split) {
            split += 1;
        }
        vec![
            json!({"event": "text", "session": session, "turn_id": turn, "text": &reply[..split]}),
            json!({"event": "text", "session": session, "turn_id": turn, "text": &reply[split..]}),
            json!({"req_id": "check-1", "result": {"accepted": true, "session_id": session}}),
            json!({"event": "assistant_committed", "session": session, "turn_id": turn, "text": reply}),
            json!({"event": "turn_end", "session": session, "turn_id": turn, "reason": "done", "status": "done"}),
        ]
    }

    /// A client whose daemon side is a harmless `sleep` stub. The scratch dir
    /// is returned so the caller keeps it alive for the child's lifetime; the
    /// child guard reaps the stub on drop. No real kern binary is involved.
    fn stub_client(ws: Ws) -> (DaemonClient, tempfile::TempDir) {
        let scratch = tempfile::tempdir().expect("temp dir");
        let binary = stub_daemon(scratch.path(), "sleep 5");
        let child =
            spawn_daemon(&binary, scratch.path(), &stub_env(scratch.path())).expect("spawn");
        (
            DaemonClient {
                child,
                ws,
                counter: 0,
            },
            scratch,
        )
    }

    #[test]
    fn a_valid_chat_exchange_returns_streamed_and_committed_text() {
        let (port, peer) = scripted_peer(chat_frames("s1", "t1", "Noté."), None);
        let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let outcome = client
            .chat("s1", "bonjour", Duration::from_secs(2))
            .expect("chat");
        assert_eq!(outcome.streamed, "Noté.");
        assert_eq!(outcome.committed, "Noté.");
        assert_eq!(outcome.turn_id, "t1");
        client.ws.close();
        let _ = peer.join();
    }

    #[test]
    fn a_wrong_handshake_accept_or_status_is_refused() {
        let (port, peer) = scripted_peer(vec![], Some("not-the-right-accept"));
        let error = finding(Ws::connect(port, Duration::from_secs(2)));
        assert!(error.0.contains("Sec-WebSocket-Accept"), "{error}");
        let _ = peer.join();

        // A plain HTTP peer that never upgrades.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let peer = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = read_head(&mut stream, REQUEST_HEAD_CAP);
            let _ = write_http_response(&mut stream, "200 OK", "text/plain", b"not a websocket");
        });
        let error = finding(Ws::connect(port, Duration::from_secs(2)));
        assert!(error.0.contains("101"), "{error}");
        let _ = peer.join();
    }

    #[test]
    fn a_forbidden_event_or_tool_call_is_refused() {
        for frame in [
            json!({"event": "tool_call", "session": "s1", "turn_id": "t1"}),
            json!({"event": "effect_started", "session": "s1", "turn_id": "t1"}),
            json!({"event": "approval_requested", "session": "s1", "turn_id": "t1"}),
            json!({"event": "text", "session": "s1", "turn_id": "t1", "text": "x", "tool_calls": [{"id": "c"}]}),
        ] {
            let (port, peer) = scripted_peer(vec![frame.clone()], None);
            let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
            let (mut client, _scratch) = stub_client(ws);
            let error = finding(client.chat("s1", "bonjour", Duration::from_secs(2)));
            assert!(
                error.0.contains("forbidden") || error.0.contains("tool_calls"),
                "{frame} -> {error}"
            );
            client.ws.close();
            let _ = peer.join();
        }
    }

    #[test]
    fn an_error_frame_carries_the_daemons_own_diagnosis() {
        // Strengthening: the Node runner reported only "Forbidden daemon
        // event." The daemon's message is the actual cause, so it must survive
        // into the refusal.
        let (port, peer) = scripted_peer(
            vec![json!({"event": "error", "session": "s1", "turn_id": "t1",
                        "message": "provider stream could not start: provider HTTP 400"})],
            None,
        );
        let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let error = finding(client.chat("s1", "bonjour", Duration::from_secs(2)));
        assert!(error.0.contains("forbidden event"), "{error}");
        assert!(error.0.contains("provider HTTP 400"), "{error}");
        client.ws.close();
        let _ = peer.join();
    }

    #[test]
    fn a_cross_session_or_cross_turn_frame_is_refused() {
        let mut frames = chat_frames("s1", "t1", "Noté.");
        frames[0]["session"] = json!("s2");
        let (port, peer) = scripted_peer(frames, None);
        let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let error = finding(client.chat("s1", "bonjour", Duration::from_secs(2)));
        assert!(error.0.contains("scope"), "{error}");
        client.ws.close();
        let _ = peer.join();

        let mut frames = chat_frames("s1", "t1", "Noté.");
        frames[4]["turn_id"] = json!("t2");
        let (port, peer) = scripted_peer(frames, None);
        let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let error = finding(client.chat("s1", "bonjour", Duration::from_secs(2)));
        // The turn_id consistency check fires before the terminal-event check;
        // either way the frame is refused as out of scope.
        assert!(error.0.contains("chat frame scope"), "{error}");
        client.ws.close();
        let _ = peer.join();
    }

    #[test]
    fn a_duplicate_commit_or_missing_terminal_event_is_refused() {
        let mut frames = chat_frames("s1", "t1", "Noté.");
        frames.insert(4, frames[3].clone());
        let (port, peer) = scripted_peer(frames, None);
        let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let error = finding(client.chat("s1", "bonjour", Duration::from_secs(2)));
        assert!(error.0.contains("duplicate"), "{error}");
        client.ws.close();
        let _ = peer.join();

        // No turn_end: the exchange must time out, not report a partial pass.
        let frames = chat_frames("s1", "t1", "Noté.");
        let (port, peer) = scripted_peer(frames[..4].to_vec(), None);
        let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let error = finding(client.chat("s1", "bonjour", Duration::from_millis(400)));
        assert!(error.0.contains("deadline"), "{error}");
        client.ws.close();
        let _ = peer.join();
    }

    #[test]
    fn an_error_response_or_unaccepted_turn_is_refused() {
        let (port, peer) = scripted_peer(
            vec![json!({"req_id": "check-1", "error": {"message": "no"}})],
            None,
        );
        let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let error = finding(client.chat("s1", "bonjour", Duration::from_secs(2)));
        assert!(error.0.contains("error"), "{error}");
        client.ws.close();
        let _ = peer.join();

        let (port, peer) = scripted_peer(
            vec![json!({"req_id": "check-1", "result": {"accepted": false, "session_id": "s1"}})],
            None,
        );
        let ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let error = finding(client.chat("s1", "bonjour", Duration::from_secs(2)));
        assert!(error.0.contains("not accepted"), "{error}");
        client.ws.close();
        let _ = peer.join();
    }

    #[test]
    fn client_frames_are_masked_and_unmasked_server_frames_round_trip() {
        // The masked client frame round-trips through the decoder used by the
        // scripted peer, which echoes it back UNMASKED. The masked-server-frame
        // refusal is a separate test, `a_masked_server_frame_is_refused`; this
        // one never sends a masked server frame.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let peer = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let Ok((head, _)) = read_head(&mut stream, REQUEST_HEAD_CAP) else {
                return;
            };
            let key = head
                .split("\r\n")
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| value.trim().to_owned())
                })
                .unwrap_or_default();
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                websocket_accept(&key)
            );
            let _ = stream.write_all(response.as_bytes());
            // Read the client's masked frame and echo it back unmasked.
            let mut head = [0u8; 2];
            if stream.read_exact(&mut head).is_err() {
                return;
            }
            assert_ne!(head[1] & 0x80, 0, "client frames must be masked");
            let length = (head[1] & 0x7f) as usize;
            let mut mask = [0u8; 4];
            let _ = stream.read_exact(&mut mask);
            let mut payload = vec![0u8; length];
            let _ = stream.read_exact(&mut payload);
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
            let mut frame = vec![0x81, length as u8];
            frame.extend_from_slice(&payload);
            let _ = stream.write_all(&frame);
            let mut sink = [0u8; 1024];
            while let Ok(read) = stream.read(&mut sink) {
                if read == 0 {
                    break;
                }
            }
        });
        let mut ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        ws.send_text("ping-é").expect("send");
        let echo = ws.read_message(Duration::from_secs(2)).expect("echo");
        assert_eq!(echo, "ping-é");
        ws.close();
        let _ = peer.join();
    }

    // -- journals -------------------------------------------------------------

    fn journal_rows(turns: usize) -> Vec<Value> {
        let mut rows = vec![json!({"kind": "meta", "cwd": "/w", "model": FIXTURE_MODEL})];
        for turn in 0..turns {
            let id = format!("t{turn}");
            let request_id = format!("r{turn}");
            for (kind, extra) in [
                ("turn_start", json!({})),
                ("user", json!({"text": format!("prompt {turn}")})),
                (
                    "provider_request",
                    json!({"model": FIXTURE_MODEL, "retry": 0, "request_number": 1, "request_id": request_id}),
                ),
                (
                    "provider_done",
                    json!({"model": FIXTURE_MODEL, "request_id": request_id}),
                ),
                ("assistant", json!({"text": format!("reply {turn}")})),
                ("turn_end", json!({"reason": "done"})),
            ] {
                let mut row = extra.as_object().expect("object").clone();
                row.insert("kind".to_owned(), json!(kind));
                row.insert("turn_id".to_owned(), json!(id));
                rows.push(Value::Object(row));
            }
        }
        for (n, row) in rows.iter_mut().enumerate() {
            row["n"] = json!(n);
        }
        rows
    }

    fn render(rows: &[Value]) -> String {
        rows.iter()
            .map(|row| row.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    fn write_journal(state: &Path, id: &str, text: &str) {
        let dir = state.join("sessions").join(id);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("events.jsonl"), text).expect("write");
    }

    fn turn_records(turns: usize) -> Vec<TurnRecord> {
        (0..turns)
            .map(|i| TurnRecord {
                index: i,
                turn_id: format!("t{i}"),
                prompt: format!("prompt {i}"),
                committed: format!("reply {i}"),
                reply: format!("reply {i}"),
            })
            .collect()
    }

    #[test]
    fn a_consistent_journal_verifies() {
        let dir = tempfile::tempdir().expect("temp dir");
        write_journal(dir.path(), "s1", &render(&journal_rows(2)));
        let rows = read_journal(dir.path(), "s1").expect("journal");
        verify_journal_turns(
            &rows,
            &turn_records(2),
            FIXTURE_MODEL,
            false,
            "s1",
            &mut BTreeSet::new(),
        )
        .expect("verify");
    }

    #[test]
    fn an_incomplete_misnumbered_or_forbidden_journal_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let good = render(&journal_rows(1));
        write_journal(dir.path(), "s1", good.trim_end_matches('\n'));
        assert!(finding(read_journal(dir.path(), "s1"))
            .0
            .contains("incomplete"));

        let mut rows = journal_rows(1);
        rows[2]["n"] = json!(9);
        write_journal(dir.path(), "s1", &render(&rows));
        assert!(finding(read_journal(dir.path(), "s1")).0.contains("n="));

        let mut rows = journal_rows(1);
        rows[1]["kind"] = json!("tool_result");
        write_journal(dir.path(), "s1", &render(&rows));
        assert!(finding(read_journal(dir.path(), "s1"))
            .0
            .contains("forbidden"));

        let mut rows = journal_rows(1);
        rows[1]["tool_calls"] = json!([]);
        write_journal(dir.path(), "s1", &render(&rows));
        // An empty array is allowed by the original; a non-empty one is not.
        read_journal(dir.path(), "s1").expect("empty tool_calls array is tolerated");
        rows[1]["tool_calls"] = json!([{"id": "c"}]);
        write_journal(dir.path(), "s1", &render(&rows));
        assert!(finding(read_journal(dir.path(), "s1"))
            .0
            .contains("tool_calls"));
    }

    #[test]
    fn a_turn_count_mismatch_or_reused_turn_id_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        write_journal(dir.path(), "s1", &render(&journal_rows(1)));
        let rows = read_journal(dir.path(), "s1").expect("journal");
        let error = finding(verify_journal_turns(
            &rows,
            &turn_records(2),
            FIXTURE_MODEL,
            false,
            "s1",
            &mut BTreeSet::new(),
        ));
        assert!(error.0.contains("turn records"), "{error}");

        let mut seen = BTreeSet::new();
        seen.insert("t0".to_owned());
        let error = finding(verify_journal_turns(
            &rows,
            &turn_records(1),
            FIXTURE_MODEL,
            false,
            "s1",
            &mut seen,
        ));
        assert!(error.0.contains("already used"), "{error}");
    }

    #[test]
    fn a_journal_answer_that_differs_from_the_commit_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut rows = journal_rows(1);
        rows[5]["text"] = json!("a different reply");
        write_journal(dir.path(), "s1", &render(&rows));
        let rows = read_journal(dir.path(), "s1").expect("journal");
        let error = finding(verify_journal_turns(
            &rows,
            &turn_records(1),
            FIXTURE_MODEL,
            false,
            "s1",
            &mut BTreeSet::new(),
        ));
        assert!(error.0.contains("journal answer"), "{error}");
    }

    // -- cues and the exit decision -------------------------------------------

    fn plan_for_tests() -> Vec<Turn> {
        build_plan(&corpus_value()).expect("plan")
    }

    fn scripted_replies() -> Vec<String> {
        let plan = plan_for_tests();
        plan.iter()
            .map(|turn| canned_reply(turn).expect("reply"))
            .collect()
    }

    #[test]
    fn the_scripted_run_passes_every_exact_check_and_cue() {
        let plan = plan_for_tests();
        let measured = measure(&plan, &scripted_replies());
        assert_eq!(measured["exact"]["unicodeLabel"], json!(true));
        assert_eq!(measured["exact"]["unknownLiteral"], json!(true));
        assert_eq!(
            measured["cues"]["isolationA"],
            json!({"own": true, "other": false})
        );
        assert_eq!(
            measured["cues"]["isolationB"],
            json!({"own": true, "other": false})
        );
        assert_eq!(measured["cues"]["unknown"]["friday"], json!(true));
        assert_eq!(measured["cues"]["unknown"]["clockLikeText"], json!(false));
        let report =
            json!({"mode": "fixture", "exact": measured["exact"], "cues": measured["cues"]});
        assert_eq!(verdict(&report), ExitCode::Ok);
    }

    #[test]
    fn a_cross_session_leak_is_detected_and_gates_fixture_mode() {
        let plan = plan_for_tests();
        let mut replies = scripted_replies();
        // Session A's recall mentions B's locker number: the isolation defect.
        replies[5] = "26 et aussi 83".to_owned();
        let measured = measure(&plan, &replies);
        assert_eq!(measured["cues"]["isolationA"]["other"], json!(true));
        let report =
            json!({"mode": "fixture", "exact": measured["exact"], "cues": measured["cues"]});
        assert_eq!(verdict(&report), ExitCode::Findings);
        // In live mode the same cues stay advisory: a human reads them.
        let report = json!({"mode": "live", "exact": measured["exact"], "cues": measured["cues"]});
        assert_eq!(verdict(&report), ExitCode::Ok);
    }

    #[test]
    fn the_unicode_label_check_is_exact_and_the_marker_literal_required() {
        let plan = plan_for_tests();
        let mut replies = scripted_replies();
        // A decomposed accent is a different string: no normalization is allowed.
        replies[7] = "Cle\u{301} n° 2 — boîte « côté cour »".to_owned();
        let measured = measure(&plan, &replies);
        assert_eq!(measured["exact"]["unicodeLabel"], json!(false));
        let report =
            json!({"mode": "fixture", "exact": measured["exact"], "cues": measured["cues"]});
        assert_eq!(verdict(&report), ExitCode::Findings);

        let mut replies = scripted_replies();
        replies[8] = "Vendredi — heure : inconnue.".to_owned();
        let measured = measure(&plan, &replies);
        assert_eq!(measured["exact"]["unknownLiteral"], json!(false));
    }

    #[test]
    fn the_time_cue_matches_18h_forms_and_rejects_other_times() {
        let cues = cue_patterns();
        for text in ["18 h", "18h", "18:00", "18 h 00", "18h00", "à 18 h,", "18H"] {
            assert!(cues.time.is_match(text), "must match {text:?}");
        }
        for text in ["19 h", "18h30", "18:30", "8 h", "180 h", "dix-huit heures"] {
            assert!(!cues.time.is_match(text), "must not match {text:?}");
        }
    }

    #[test]
    fn a_preflight_report_has_no_graded_checks_and_passes() {
        let report = json!({"mode": "preflight", "tree": TREE});
        assert_eq!(verdict(&report), ExitCode::Ok);
    }

    // -- end-to-end preflight through the public entry point ------------------

    #[test]
    fn preflight_over_a_consistent_bundle_reports_without_starting_children() {
        let bundle = Bundle::new();
        let code = run(&args(&[
            &bundle.path().display().to_string(),
            "--tree",
            TREE,
        ]))
        .expect("preflight");
        assert_eq!(code, ExitCode::Ok);
    }

    #[test]
    fn a_bad_invocation_is_a_usage_error_not_a_finding() {
        let error = run(&args(&["relative", "--tree", TREE])).expect_err("usage");
        assert!(error.0.contains("bin-directory"), "{error}");
    }

    // -- model padding: the Node oracle trims U+FEFF --------------------------

    #[test]
    fn a_bom_padded_model_is_refused_like_node() {
        // CONFIRMED defect: Node's String.trim strips U+FEFF (ZWNBSP/BOM), but
        // Rust's str::trim (Unicode White_Space) does not, and char::is_control
        // covers only Cc (U+FEFF is Cf). A plain trim padding check accepted
        // "\u{feff}default" and "\u{feff}gemini-4-neon", bypassing even the
        // "default" sentinel refusal. The padding check must match Node.
        for raw in [
            "\u{feff}default",
            "\u{feff}gemini-4-neon",
            "gemini-4-neon\u{feff}",
            "\u{feff}m\u{feff}",
        ] {
            let error = exact_model(raw).expect_err("must refuse a BOM-padded model");
            assert!(error.0.contains("--model"), "{error}");
            assert!(error.0.contains("whitespace"), "{error}");
        }
        // Node accepts an INTERNAL U+FEFF: trim only strips the ends and Cf is
        // not Cc. Parity means Rust accepts it too; this pins the boundary so a
        // fix that over-rejects every FEFF is also caught.
        assert_eq!(
            exact_model("gem\u{feff}ini").expect("internal BOM matches Node"),
            "gem\u{feff}ini"
        );
        assert_eq!(
            exact_model("gemini-4-neon").expect("model"),
            "gemini-4-neon"
        );
    }

    // -- HTTP request refusals the fixture provider must make -----------------

    /// Send raw request bytes to a fresh fixture server and return the recorded
    /// first rejection reason, asserting the server answered 400.
    fn fixture_refusal(bytes: &[u8]) -> String {
        let server = spawn_fixture_server().expect("server");
        let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connect");
        stream.write_all(bytes).expect("write");
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        let reason = server
            .state
            .lock()
            .expect("lock")
            .first_error
            .clone()
            .expect("a rejection reason must be recorded");
        reason
    }

    #[test]
    fn a_non_decimal_content_length_is_refused() {
        // CONFIRMED defect: usize::from_str accepts a leading '+', so
        // "Content-Length: +5" was accepted while Node's llhttp refuses it.
        // ascii_decimal enforces ASCII digits only. The "+5" case carries a
        // body so a regression to .parse() would accept it and reach the
        // (unattested) decision instead of refusing the header.
        for (value, body) in [
            ("+5", "12345"),
            ("abc", ""),
            ("5.0", ""),
            ("\u{663}", ""),
            ("", ""),
        ] {
            let head =
                format!("POST /v1/chat/completions HTTP/1.1\r\nContent-Length: {value}\r\n\r\n");
            let mut bytes = head.into_bytes();
            bytes.extend_from_slice(body.as_bytes());
            let reason = fixture_refusal(&bytes);
            assert!(reason.contains("Content-Length"), "{value:?}: {reason}");
            assert!(reason.contains("ASCII decimal"), "{value:?}: {reason}");
        }
    }

    #[test]
    fn a_chunked_request_is_refused() {
        // The existing oversized test never sent a chunked request; the
        // Transfer-Encoding refusal it names was untested.
        let reason = fixture_refusal(
            b"POST /v1/chat/completions HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        );
        assert!(reason.contains("Transfer-Encoding"), "{reason}");
    }

    #[test]
    fn a_duplicate_header_is_refused() {
        let reason = fixture_refusal(
            b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\n12345",
        );
        assert!(reason.contains("duplicate header"), "{reason}");
    }

    #[test]
    fn a_missing_content_length_is_refused() {
        let reason =
            fixture_refusal(b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(reason.contains("missing Content-Length"), "{reason}");
    }

    #[test]
    fn an_oversized_request_head_is_refused() {
        // A head past REQUEST_HEAD_CAP with no terminator: the cap check fires
        // before the connection closes. A regression that drops the cap would
        // instead report "connection closed before a complete request head".
        let head = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nX-Pad: {}\r\n",
            "a".repeat(REQUEST_HEAD_CAP + 1)
        );
        let reason = fixture_refusal(head.as_bytes());
        assert!(reason.contains("head exceeds"), "{reason}");

        // A COMPLETE head past the cap (terminator present) must also be
        // refused. Checking the terminator before the cap let a complete
        // oversized head through; a probe observed "missing Content-Length"
        // instead of "head exceeds".
        let complete = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nX-Pad: {}\r\n\r\n",
            "a".repeat(REQUEST_HEAD_CAP)
        );
        let reason = fixture_refusal(complete.as_bytes());
        assert!(reason.contains("head exceeds"), "{reason}");
    }

    // -- WebSocket frame refusals ---------------------------------------------

    /// A peer that completes the handshake then writes raw frame bytes, so a
    /// test can send masked, binary, unknown-opcode or malformed sequences.
    fn raw_peer(frames: Vec<Vec<u8>>) -> (u16, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            if !peer_handshake(&mut stream, None) {
                return;
            }
            for frame in frames {
                if stream.write_all(&frame).is_err() {
                    return;
                }
            }
            let mut sink = [0u8; 1024];
            while let Ok(read) = stream.read(&mut sink) {
                if read == 0 {
                    break;
                }
            }
        });
        (port, handle)
    }

    fn ws_frame(fin: bool, opcode: u8, mask: Option<[u8; 4]>, payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![(if fin { 0x80 } else { 0 }) | opcode];
        let length = payload.len();
        let mask_bit = if mask.is_some() { 0x80 } else { 0 };
        if length < 126 {
            frame.push(mask_bit | length as u8);
        } else if length <= u16::MAX as usize {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        if let Some(mask) = mask {
            frame.extend_from_slice(&mask);
            frame.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(i, byte)| byte ^ mask[i % 4]),
            );
        } else {
            frame.extend_from_slice(payload);
        }
        frame
    }

    fn ws_refusal(frames: Vec<Vec<u8>>) -> ToolError {
        let (port, peer) = raw_peer(frames);
        let mut ws = Ws::connect(port, Duration::from_secs(2)).expect("handshake");
        let error = finding(ws.read_message(Duration::from_secs(2)));
        ws.close();
        let _ = peer.join();
        error
    }

    #[test]
    fn a_masked_server_frame_is_refused() {
        // The existing masking test only echoed an unmasked frame; a MASKED
        // SERVER frame was never sent. RFC 6455 forbids server masking.
        let error = ws_refusal(vec![ws_frame(true, 0x1, Some([1, 2, 3, 4]), b"{}")]);
        assert!(error.0.contains("must not be masked"), "{error}");
    }

    #[test]
    fn a_binary_message_is_refused() {
        let error = ws_refusal(vec![ws_frame(true, 0x2, None, b"{}")]);
        assert!(error.0.contains("binary message"), "{error}");
    }

    #[test]
    fn an_unknown_opcode_is_refused() {
        let error = ws_refusal(vec![ws_frame(true, 0xB, None, b"{}")]);
        assert!(error.0.contains("unknown opcode"), "{error}");
    }

    #[test]
    fn an_interleaved_data_frame_is_refused() {
        // A new text frame before the previous (unfinished) message completed.
        let error = ws_refusal(vec![
            ws_frame(false, 0x1, None, b"{\"a\":"),
            ws_frame(true, 0x1, None, b"1}"),
        ]);
        assert!(
            error.0.contains("before the previous message finished"),
            "{error}"
        );
    }

    #[test]
    fn a_continuation_without_a_start_is_refused() {
        let error = ws_refusal(vec![ws_frame(true, 0x0, None, b"{}")]);
        assert!(error.0.contains("no message to continue"), "{error}");
    }

    // -- journal record numbering ---------------------------------------------

    #[test]
    fn journal_n_must_be_an_ascii_integer() {
        // The cited strengthening was only tested with n=9 (a wrong integer).
        // A float, string, null, bool or negative n must also be refused:
        // Value::as_u64 returns None for every non-u64 representation.
        let dir = tempfile::tempdir().expect("temp dir");
        for bad in [json!(1.0), json!("1"), json!(null), json!(true), json!(-1)] {
            let mut rows = journal_rows(1);
            rows[1]["n"] = bad.clone();
            write_journal(dir.path(), "s1", &render(&rows));
            let error = finding(read_journal(dir.path(), "s1"));
            assert!(error.0.contains("n="), "{bad:?}: {error}");
        }
    }

    // -- post-run workspace and session-directory assertions ------------------

    #[test]
    fn a_workspace_that_is_not_empty_or_changed_identity_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("mkdir");
        let state = dir.path().join("state");
        fs::create_dir_all(state.join("sessions")).expect("mkdir");
        let before = dir_identity(&workspace).expect("identity");
        verify_after_run(&workspace, &before, &state, &[]).expect("a clean workspace passes");

        fs::write(workspace.join("leftover"), b"x").expect("write");
        let error = finding(verify_after_run(&workspace, &before, &state, &[]));
        assert!(error.0.contains("not empty"), "{error}");
        fs::remove_file(workspace.join("leftover")).expect("remove");

        // Empty again, but mtime/ctime moved: the identity check must still
        // fire. Set mtime to the epoch so the change is deterministic.
        let old = rustix::fs::Timespec {
            tv_sec: 1,
            tv_nsec: 0,
        };
        rustix::fs::utimensat(
            rustix::fs::CWD,
            &workspace,
            &rustix::fs::Timestamps {
                last_access: old,
                last_modification: old,
            },
            rustix::fs::AtFlags::empty(),
        )
        .expect("utimensat");
        let error = finding(verify_after_run(&workspace, &before, &state, &[]));
        assert!(error.0.contains("changed identity"), "{error}");
    }

    #[test]
    fn unexpected_session_directories_are_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("mkdir");
        let state = dir.path().join("state");
        let sessions = state.join("sessions");
        fs::create_dir_all(sessions.join("s1")).expect("mkdir");
        fs::create_dir_all(sessions.join("s2")).expect("mkdir");
        let before = dir_identity(&workspace).expect("identity");
        let expected = ["s1".to_owned(), "s2".to_owned()];
        verify_after_run(&workspace, &before, &state, &expected).expect("exact match passes");

        fs::create_dir_all(sessions.join("rogue")).expect("mkdir");
        let error = finding(verify_after_run(&workspace, &before, &state, &expected));
        assert!(error.0.contains("state sessions"), "{error}");
        fs::remove_dir_all(sessions.join("rogue")).expect("remove");

        let error = finding(verify_after_run(
            &workspace,
            &before,
            &state,
            &["s1".to_owned(), "s2".to_owned(), "s3".to_owned()],
        ));
        assert!(error.0.contains("state sessions"), "{error}");
    }

    // -- full orchestration rehearsal against a scripted fake daemon ----------

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum RehearsalDefect {
        None,
        CapsToolsEnabled,
        NewWrongSessionModel,
        NewWrongResultModel,
        AttachPendingGates,
        AttachRecoveryRequired,
        FreshJournalWrongModel,
        StreamTextCorrupted,
        SkipLastProviderRequest,
        FixtureRejectsRequest,
    }

    /// Complete a WebSocket handshake from the server side.
    fn peer_handshake(stream: &mut TcpStream, accept_override: Option<&str>) -> bool {
        let Ok((head, _)) = read_head(stream, REQUEST_HEAD_CAP) else {
            return false;
        };
        let key = head
            .split("\r\n")
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| value.trim().to_owned())
            })
            .unwrap_or_default();
        let accept = accept_override
            .map(str::to_owned)
            .unwrap_or_else(|| websocket_accept(&key));
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).is_ok()
    }

    fn read_client_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).ok()?;
        let opcode = head[0] & 0x0f;
        let masked = head[1] & 0x80 != 0;
        let mut length = (head[1] & 0x7f) as usize;
        if length == 126 {
            let mut bytes = [0u8; 2];
            stream.read_exact(&mut bytes).ok()?;
            length = u16::from_be_bytes(bytes) as usize;
        } else if length == 127 {
            let mut bytes = [0u8; 8];
            stream.read_exact(&mut bytes).ok()?;
            length = u64::from_be_bytes(bytes) as usize;
        }
        let mask = if masked {
            let mut bytes = [0u8; 4];
            stream.read_exact(&mut bytes).ok()?;
            Some(bytes)
        } else {
            None
        };
        let mut payload = vec![0u8; length];
        stream.read_exact(&mut payload).ok()?;
        if let Some(mask) = mask {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
        }
        Some((opcode, payload))
    }

    fn send_server_text(stream: &mut TcpStream, value: &Value) {
        let payload = value.to_string();
        let mut frame = vec![0x81u8];
        let length = payload.len();
        if length < 126 {
            frame.push(length as u8);
        } else if length <= u16::MAX as usize {
            frame.push(126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        frame.extend_from_slice(payload.as_bytes());
        let _ = stream.write_all(&frame);
    }

    /// A reactive fake daemon: answers capabilities/new/attach/chat over the
    /// WebSocket, writes the journals the real daemon would write, and makes
    /// the provider HTTP requests the fixture counts. One defect can be
    /// injected to exercise each orchestration refusal.
    fn rehearsal_peer(
        state: PathBuf,
        fixture_port: Option<u16>,
        replies: Vec<String>,
        defect: RehearsalDefect,
    ) -> (u16, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            if !peer_handshake(&mut stream, None) {
                return;
            }
            let mut histories: BTreeMap<String, Vec<[String; 2]>> = BTreeMap::new();
            let mut journal_n: BTreeMap<String, usize> = BTreeMap::new();
            let mut chat_index = 0usize;
            while let Some((opcode, payload)) = read_client_frame(&mut stream) {
                if opcode == 0x8 {
                    break;
                }
                if opcode != 0x1 {
                    continue;
                }
                let Ok(request) = serde_json::from_slice::<Value>(&payload) else {
                    break;
                };
                let method = request.get("method").and_then(Value::as_str).unwrap_or("");
                let req_id = request
                    .get("req_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                match method {
                    "capabilities" => {
                        let mut caps = json!({
                            "effects_posture": "off",
                            "effectful_tools_enabled": false,
                            "enabled_tools": [],
                            "approval_required_tools": [],
                            "effect_families": [],
                            "effects_workspace": null,
                            "mcp": {"enabled": false},
                            "deepthink": {"enabled": false},
                        });
                        if defect == RehearsalDefect::CapsToolsEnabled {
                            caps["enabled_tools"] = json!(["x"]);
                        }
                        send_server_text(&mut stream, &json!({"req_id": req_id, "result": caps}));
                    }
                    "new" => {
                        let id = request
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let cwd = request.get("cwd").and_then(Value::as_str).unwrap_or("");
                        let model = request.get("model").and_then(Value::as_str).unwrap_or("");
                        let journal_model = if defect == RehearsalDefect::FreshJournalWrongModel {
                            "wrong"
                        } else {
                            model
                        };
                        let meta =
                            json!({"n": 0, "kind": "meta", "cwd": cwd, "model": journal_model});
                        write_journal(&state, &id, &format!("{meta}\n"));
                        journal_n.insert(id.clone(), 1);
                        let result_model = if defect == RehearsalDefect::NewWrongResultModel {
                            "wrong"
                        } else {
                            model
                        };
                        let session_model = if defect == RehearsalDefect::NewWrongSessionModel {
                            "wrong"
                        } else {
                            model
                        };
                        send_server_text(
                            &mut stream,
                            &json!({"req_id": req_id, "result": {
                                "attached": true,
                                "session": {"session_id": id, "cwd": cwd, "model": session_model},
                                "model": result_model,
                            }}),
                        );
                    }
                    "attach" => {
                        let id = request
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let gates = if defect == RehearsalDefect::AttachPendingGates {
                            json!(["g"])
                        } else {
                            json!([])
                        };
                        let recovery = defect == RehearsalDefect::AttachRecoveryRequired;
                        send_server_text(
                            &mut stream,
                            &json!({"req_id": req_id, "result": {
                                "attached": true,
                                "session": {"session_id": id},
                                "model": FIXTURE_MODEL,
                                "recovery_required": recovery,
                                "pending_gates": gates,
                            }}),
                        );
                    }
                    "chat" => {
                        let session_id = request
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let text = request
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let index = chat_index;
                        chat_index += 1;
                        let reply = replies.get(index).cloned().unwrap_or_default();
                        let history = histories.entry(session_id.clone()).or_default();
                        history.push(["user".to_owned(), text.clone()]);
                        let skip = defect == RehearsalDefect::SkipLastProviderRequest
                            && index + 1 == replies.len();
                        if let (Some(port), false) = (fixture_port, skip) {
                            let mut messages: Vec<Value> = history
                                .iter()
                                .map(|[role, content]| json!({"role": role, "content": content}))
                                .collect();
                            if defect == RehearsalDefect::FixtureRejectsRequest && index == 0 {
                                // A transcript the active turn does not expect:
                                // the fixture refuses it and records why.
                                messages.push(json!({"role": "assistant", "content": "83"}));
                            }
                            let body = json!({
                                "model": FIXTURE_MODEL, "stream": true, "messages": messages,
                            })
                            .to_string();
                            if let Ok(mut conn) = TcpStream::connect(("127.0.0.1", port)) {
                                let request_bytes = format!(
                                    "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                                    body.len()
                                );
                                let _ = conn.write_all(request_bytes.as_bytes());
                                let mut response = String::new();
                                let _ = conn.read_to_string(&mut response);
                            }
                        }
                        if defect == RehearsalDefect::FixtureRejectsRequest && index == 0 {
                            // The daemon reports the provider failure as an error
                            // event; drive must name BOTH halves of the exchange.
                            send_server_text(
                                &mut stream,
                                &json!({"event": "error", "session": session_id, "turn_id": "t0",
                                        "message": "provider stream could not start: provider HTTP 400"}),
                            );
                            continue;
                        }
                        let streamed = if defect == RehearsalDefect::StreamTextCorrupted {
                            "corrupted".to_owned()
                        } else {
                            reply.clone()
                        };
                        let mut split = streamed.len().div_ceil(2);
                        while !streamed.is_char_boundary(split) {
                            split += 1;
                        }
                        let turn_id = format!("t{index}");
                        send_server_text(
                            &mut stream,
                            &json!({"event": "text", "session": session_id, "turn_id": turn_id, "text": &streamed[..split]}),
                        );
                        send_server_text(
                            &mut stream,
                            &json!({"event": "text", "session": session_id, "turn_id": turn_id, "text": &streamed[split..]}),
                        );
                        send_server_text(
                            &mut stream,
                            &json!({"req_id": req_id, "result": {"accepted": true, "session_id": session_id}}),
                        );
                        send_server_text(
                            &mut stream,
                            &json!({"event": "assistant_committed", "session": session_id, "turn_id": turn_id, "text": reply}),
                        );
                        send_server_text(
                            &mut stream,
                            &json!({"event": "turn_end", "session": session_id, "turn_id": turn_id, "reason": "done", "status": "done"}),
                        );
                        history.push(["assistant".to_owned(), reply.clone()]);

                        let n0 = journal_n.get(&session_id).copied().unwrap_or(1);
                        let request_id = format!("r{index}");
                        let mut rows = Vec::new();
                        for (kind, extra) in [
                            ("turn_start", json!({})),
                            ("user", json!({"text": text})),
                            (
                                "provider_request",
                                json!({"model": FIXTURE_MODEL, "retry": 0, "request_number": 1, "request_id": request_id}),
                            ),
                            (
                                "provider_done",
                                json!({"model": FIXTURE_MODEL, "request_id": request_id}),
                            ),
                            ("assistant", json!({"text": reply})),
                            ("turn_end", json!({"reason": "done"})),
                        ] {
                            let mut row = extra.as_object().expect("object").clone();
                            row.insert("kind".to_owned(), json!(kind));
                            row.insert("turn_id".to_owned(), json!(turn_id));
                            row.insert("n".to_owned(), json!(n0 + rows.len()));
                            rows.push(Value::Object(row));
                        }
                        let path = state
                            .join("sessions")
                            .join(&session_id)
                            .join("events.jsonl");
                        let mut existing = fs::read_to_string(&path).unwrap_or_default();
                        for row in &rows {
                            existing.push_str(&row.to_string());
                            existing.push('\n');
                        }
                        let _ = fs::write(&path, existing);
                        journal_n.insert(session_id, n0 + rows.len());
                    }
                    _ => {}
                }
            }
        });
        (port, handle)
    }

    fn run_rehearsal(defect: RehearsalDefect) -> CheckResult<DriveOutcome> {
        let plan = plan_for_tests();
        let replies: Vec<String> = plan
            .iter()
            .map(|turn| canned_reply(turn).expect("reply"))
            .collect();
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("mkdir");
        let state = dir.path().join("state");
        fs::create_dir_all(state.join("sessions")).expect("mkdir");
        let fixture = spawn_fixture_server().expect("fixture");
        let (port, peer) = rehearsal_peer(state.clone(), Some(fixture.port), replies, defect);
        let ws = Ws::connect(port, Duration::from_secs(5)).expect("handshake");
        let (mut client, _scratch) = stub_client(ws);
        let context = DriveContext {
            tree: TREE,
            plan: &plan,
            workspace: &workspace,
            state: &state,
            model: FIXTURE_MODEL,
            live: false,
            max_seconds: 8,
            fixture: Some(&fixture),
        };
        let result = drive(&mut client, &context);
        client.ws.close();
        let _ = peer.join();
        result
    }

    #[test]
    fn a_full_rehearsal_passes_and_attests_zero_tools() {
        let outcome = run_rehearsal(RehearsalDefect::None).expect("full rehearsal");
        assert_eq!(outcome.report["turns"], json!(9));
        assert_eq!(outcome.report["sessions"], json!(5));
        assert_eq!(outcome.report["fixtureHttpRequests"], json!(9));
        assert_eq!(outcome.report["zeroTools"], json!(true));
        assert_eq!(outcome.session_ids.len(), 5);
    }

    #[test]
    fn a_nonzero_tool_capabilities_attestation_is_refused() {
        let error = finding(run_rehearsal(RehearsalDefect::CapsToolsEnabled));
        assert!(error.0.contains("zero tool capabilities"), "{error}");
    }

    #[test]
    fn a_new_session_scope_mismatch_is_refused() {
        // The session object's model and the top-level model are separate
        // clauses of the scope check; each is killed independently.
        let error = finding(run_rehearsal(RehearsalDefect::NewWrongSessionModel));
        assert!(error.0.contains("session scope"), "{error}");
        let error = finding(run_rehearsal(RehearsalDefect::NewWrongResultModel));
        assert!(error.0.contains("session scope"), "{error}");
    }

    #[test]
    fn an_attach_gate_state_mismatch_is_refused() {
        // The pending-gates clause and the recovery-required clause are
        // separate; each must independently refuse.
        let error = finding(run_rehearsal(RehearsalDefect::AttachPendingGates));
        assert!(error.0.contains("attach scope"), "{error}");
        let error = finding(run_rehearsal(RehearsalDefect::AttachRecoveryRequired));
        assert!(error.0.contains("attach scope"), "{error}");
    }

    #[test]
    fn a_fresh_session_meta_journal_mismatch_is_refused() {
        let error = finding(run_rehearsal(RehearsalDefect::FreshJournalWrongModel));
        assert!(error.0.contains("fresh session journal"), "{error}");
    }

    #[test]
    fn a_fixture_stream_text_mismatch_is_refused() {
        let error = finding(run_rehearsal(RehearsalDefect::StreamTextCorrupted));
        assert!(error.0.contains("fixture stream text"), "{error}");
    }

    #[test]
    fn a_fixture_http_request_count_mismatch_is_refused() {
        let error = finding(run_rehearsal(RehearsalDefect::SkipLastProviderRequest));
        assert!(error.0.contains("fixture HTTP request count"), "{error}");
    }

    #[test]
    fn a_failed_turn_names_both_halves_of_the_exchange() {
        // The module claims a failed turn names the fixture's recorded
        // rejection reason AND the daemon's own error text. Prove it: the
        // fake daemon sends a transcript the fixture refuses, then reports an
        // error event.
        let error = finding(run_rehearsal(RehearsalDefect::FixtureRejectsRequest));
        assert!(error.0.contains("scripted provider rejected"), "{error}");
        assert!(error.0.contains("history"), "{error}");
        assert!(error.0.contains("provider HTTP 400"), "{error}");
    }
}
