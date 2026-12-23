//! `kepik-cli report` — write a local, issue-ready report for one session.
//!
//! The Markdown body and the prefilled issue URL come from the pure
//! [`kepik_core::diagnostics::report`] builder. This command supplies only the
//! facts the builder cannot know (binary version, platform, model family,
//! session id) plus the journal rows already on disk, and then writes exactly
//! one file: the requested `--out` path, or `kepik-report-<id>.md` in the
//! current directory.
//!
//! Nothing is sent anywhere. There is no network client, no `gh`, no token
//! read, and no subprocess: the user reads the text and decides whether to
//! open the printed link. The state root is read-only here — the session is
//! opened through the same guarded reader `quality report` uses, which never
//! creates a session, never repairs a torn tail, and never appends a row.

use kepik_core::diagnostics::report::{build, ReportInput, ReportOutcome};
use kepik_core::journal::JournalEvent;
use kepik_core::storage::redaction::redact_for_diagnostics;
use kepik_core::version_manifest;
use serde_json::json;
use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::output::{out, outln};

const REPORT_HELP: &str = "Local session report (no network):\n  report --session <id> [--kepik-home <root>] [--out <path>] [--json]\n    Writes an issue-ready Markdown report for a session journal and prints the\n    prefilled GitHub issue URL. Nothing is sent anywhere; opening the link is\n    the user's decision. Defaults to ./kepik-report-<id>.md. A report that\n    fails its own secret gate is refused: non-zero exit, reason on stderr, and\n    no URL.\n";

/// Dispatch `kepik-cli report ...`.
pub fn run(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    let mut session: Option<String> = None;
    let mut kepik_home: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut json_output = false;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--session" => {
                session = Some(
                    args.next()
                        .ok_or_else(|| usage_error("missing --session value"))?,
                );
            }
            "--kepik-home" => {
                kepik_home = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --kepik-home value"))?,
                ));
            }
            "--out" => {
                out_path = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --out value"))?,
                ));
            }
            "--json" => json_output = true,
            "--help" | "-h" => {
                out!("{REPORT_HELP}");
                return Ok(());
            }
            other => {
                return Err(usage_error(format!(
                    "unexpected argument: {}",
                    crate::diagnostic_argument(other)
                )));
            }
        }
    }
    let session = session.ok_or_else(|| usage_error("missing --session <id>"))?;
    if !is_session_id(&session) {
        return Err(usage_error(
            "--session must be a session id: letters, digits, '-' or '_'",
        ));
    }
    let home = match kepik_home {
        Some(home) => home,
        None => crate::quality::default_kepik_home()?,
    };
    if !home.is_absolute() {
        return Err(usage_error("--kepik-home must be an absolute path"));
    }
    let events = session_events(&home, &session)?;
    let model = session_model(&events);
    let manifest = version_manifest();
    let version = manifest["version"].as_str().unwrap_or("unknown").to_owned();
    let outcome = build(ReportInput {
        version: &version,
        os: env::consts::OS,
        arch: env::consts::ARCH,
        model: &model,
        session_id: &session,
        events: &events,
    });
    match outcome {
        ReportOutcome::Ready {
            markdown,
            issue_url,
        } => {
            let path =
                out_path.unwrap_or_else(|| PathBuf::from(format!("kepik-report-{session}.md")));
            // Exactly one write, to the requested path: no temp file, no
            // directory creation, nothing else on disk.
            fs::write(&path, markdown.as_bytes()).map_err(|error| {
                io::Error::new(error.kind(), format!("cannot write report file: {error}"))
            })?;
            let report_path = crate::diagnostic_path(&path);
            if json_output {
                let value = json!({
                    "session_id": crate::diagnostic_argument(&session),
                    "report_path": report_path,
                    "issue_url": issue_url,
                });
                outln!(
                    "{}",
                    serde_json::to_string_pretty(&value).map_err(crate::json_error)?
                );
            } else {
                outln!("report: {report_path}");
                // The URL is printed byte-for-byte as the builder returned it.
                outln!("{issue_url}");
            }
            Ok(())
        }
        // A refusal is an operational failure: the reason goes to stderr (via
        // `main`), no URL is printed, no file is written, and the exit is
        // non-zero.
        ReportOutcome::Refused { reason } => {
            let reason = redact_for_diagnostics(&reason);
            if json_output {
                let value = json!({ "error": reason.as_str() });
                outln!(
                    "{}",
                    serde_json::to_string_pretty(&value).map_err(crate::json_error)?
                );
            }
            Err(io::Error::other(format!("report refused: {reason}")))
        }
    }
}

/// Read the session's journal rows through the guarded reader that
/// `quality report` already uses: it refuses a symlinked session directory and
/// a session that resolves outside `<state>/sessions`. Reading creates nothing.
fn session_events(home: &Path, session: &str) -> io::Result<Vec<JournalEvent>> {
    if !home.join("sessions").join(session).is_dir() {
        return Err(unknown_session(session));
    }
    let journal = crate::quality::open_session(home, session)?;
    journal
        .read_all()
        .map_err(|error| io::Error::new(error.kind(), format!("cannot read journal: {error}")))
}

/// The model the last row that carries one recorded, or `"unknown"`.
///
/// A `turn_start` row names the model used for that turn and `meta` names the
/// session's initial selection, so the last such row is the current truth. No
/// built-in default is substituted: a report that invented a model would blame
/// the wrong family.
fn session_model(events: &[JournalEvent]) -> String {
    events
        .iter()
        .rev()
        .find_map(|event| {
            event
                .get("model")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|model| !model.is_empty())
        })
        .unwrap_or("unknown")
        .to_owned()
}

/// A session id is a single path component, exactly the shape the journal
/// validates. Checking it here keeps the existence probe from ever joining a
/// path outside `<state>/sessions`.
fn is_session_id(session: &str) -> bool {
    !session.is_empty()
        && session.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

fn unknown_session(session: &str) -> io::Error {
    io::Error::new(
        ErrorKind::NotFound,
        format!(
            "unknown session: {} (no journal under the Kepik state root)",
            crate::diagnostic_argument(session)
        ),
    )
}

fn usage_error(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}
