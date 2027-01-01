//! Interpret process observations without replaying commands or widening the
//! workspace capability. A log handle is an identifier, never a caller path.
use super::{Journal, ToolCallEnvelope, ToolErrorKind, ToolResult, ToolStatus};
use crate::tools::{model::TOOL_RESULT_PROTOCOL, process};
use kepik_types::command::WindowsAccessHint;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Validate the same arguments before the action row and at dispatch.
/// No coercion, silent omission of malformed paths or implicit timeout change.
pub(super) struct Request<'a> {
    pub command: &'a str,
    pub timeout: Option<std::time::Duration>,
    pub network: bool,
    pub background: bool,
    pub cited_paths: Vec<String>,
}

impl<'a> Request<'a> {
    pub fn parse(call: &'a ToolCallEnvelope) -> Result<Self, String> {
        let command = super::string_argument(call, "cmd")?;
        if command.trim().is_empty() || command.contains('\0') {
            return Err("exec command is blank or contains NUL; no effect was executed".into());
        }
        crate::tools::registry::validate_exec_length(command, cfg!(windows))
            .map_err(|detail| format!("{detail} No effect was executed."))?;
        let flag = |key: &str| match call.arguments.get(key) {
            None => Ok(false),
            Some(value) => value.as_bool().ok_or_else(|| {
                format!("exec argument '{key}' must be boolean; no effect was executed")
            }),
        };
        let timeout = call.arguments.get("timeout_ms").map(|value| {
            value.as_u64()
                .filter(|ms| (1..=process::MAX_TIMEOUT_MS).contains(ms))
                .map(std::time::Duration::from_millis)
                .ok_or_else(|| format!("exec timeout_ms must be an integer from 1 through {}; no effect was executed", process::MAX_TIMEOUT_MS))
        }).transpose()?;
        let mut cited_paths = Vec::new();
        if let Some(value) = call.arguments.get("cited_paths") {
            let paths = value
                .as_array()
                .ok_or("exec cited_paths must be an array of strings; no effect was executed")?;
            const INVALID: &str =
                "exec cited_paths must contain at most 32 bounded strings; no effect was executed";
            if paths.len() > 32 {
                return Err(INVALID.into());
            }
            for path in paths {
                cited_paths.push(
                    path.as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 4096)
                        .ok_or(INVALID)?
                        .to_owned(),
                );
            }
        }
        Ok(Self {
            command,
            timeout,
            network: flag("net")?,
            background: flag("background")?,
            cited_paths,
        })
    }
}

const SECURITY_DIAGNOSTIC: &str = "PowerShell security check failed. Keep the current policy and permissions. No retry, even in a child process. Report the blocked check.";

/// A nested PowerShell reports its own error record instead of throwing
/// in the outer runner. Use it for advice only, never to change permissions.
fn child_security_diagnostic(status: ToolStatus, exit: Option<i32>, stderr: &str) -> bool {
    if status != ToolStatus::Failed || exit != Some(1) {
        return false;
    }
    let mut lines = stderr.trim_end().lines().rev();
    fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
        let (key, text) = line.trim_start().strip_prefix('+')?.split_once(':')?;
        (key.trim() == name).then(|| text.trim())
    }
    lines.next().and_then(|s| field(s, "FullyQualifiedErrorId")) == Some("UnauthorizedAccess")
        && lines
            .next()
            .and_then(|s| field(s, "CategoryInfo"))
            .is_some_and(|s| s.ends_with(", PSSecurityException"))
}

/// PowerShell may merge native stderr into stdout. Only attach advice to
/// observed failed exits. Never derive a policy decision from console text.
fn windows_access_hint(
    status: ToolStatus,
    exit: Option<i32>,
    command: &str,
    output: &str,
    stderr: &str,
) -> Option<WindowsAccessHint> {
    if status != ToolStatus::Failed || matches!(exit, None | Some(0)) {
        return None;
    }
    // A PowerShell security exception has its own recovery advice. Its
    // localized detail can mention access denial, but joining that advice
    // with an elevation offer would give contradictory next steps. Keep
    // both lines and the actual failed exit in the process receipt.
    if exit == Some(1) {
        let mut lines = stderr.lines().rev();
        if lines
            .next()
            .is_some_and(|s| s.starts_with("[PowerShell runtime, "))
            && lines.next() == Some(SECURITY_DIAGNOSTIC)
        {
            return None;
        }
    }
    let output = output.to_lowercase();
    if [
        "requires elevation",
        "requires elevated privileges",
        "nécessite une élévation",
        "nécessite des privilèges élevés",
        "requires administrator privileges",
    ]
    .iter()
    .any(|message| output.contains(message))
    {
        return Some(WindowsAccessHint::ElevationRequired);
    }
    // runner.ps1 emits this category on the last stderr line and exits 1.
    // Its localized detail can put a path between "access" and "denied".
    // A copy printed on stdout or an earlier diagnostic is not that signal.
    static DENIED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^\[PowerShell runtime, (?:line [1-9][0-9]*|location unavailable), PermissionDenied, [A-Za-z][A-Za-z0-9_.]{0,79}\] \S",
        )
        .expect("valid PowerShell runtime diagnostic")
    });
    if exit == Some(1)
        && stderr
            .lines()
            .next_back()
            .is_some_and(|s| DENIED.is_match(s))
    {
        return Some(WindowsAccessHint::AccessDenied);
    }
    if ![
        "access is denied",
        "access denied",
        "accès refusé",
        "accès est refusé",
        "unauthorizedaccessexception",
        "permissiondenied:",
    ]
    .iter()
    .any(|message| output.contains(message))
    {
        return None;
    }
    if (output.contains("boot configuration data store")
        || output.contains("magasin des données de configuration de démarrage"))
        && command
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|token| token.eq_ignore_ascii_case("bcdedit"))
    {
        return Some(WindowsAccessHint::BootStoreDenied);
    }
    Some(WindowsAccessHint::AccessDenied)
}

/// Match a simple literal invocation. In a script require an immediate
/// native status report corroborated by the output and the process exit.
/// This is only a hint, never a reason to clear a failing shell status.
fn windows_robocopy_hint(
    status: ToolStatus,
    exit: Option<i32>,
    command: &str,
    output: &str,
) -> Option<&'static str> {
    if status != ToolStatus::Failed {
        return None;
    }
    let code = exit?;
    let hint = kepik_types::command::robocopy_summary(code)?;
    let literal = |line: &str| {
        let mut words = line.split_whitespace();
        words.next().is_some_and(|word| {
            word.eq_ignore_ascii_case("robocopy") || word.eq_ignore_ascii_case("robocopy.exe")
        }) && words.nth(1).is_some()
            && !line.contains(['\n', '\r', ';', '|', '&', '>', '<', '#', '$', '(', ')', '`'])
    };
    let command = command.trim();
    if literal(command) {
        return Some(hint);
    }
    let marker = format!("robocopy exit={code}");
    if !output
        .lines()
        .any(|s| s.trim().eq_ignore_ascii_case(&marker))
    {
        return None;
    }
    let mut previous = "";
    for line in command.lines().map(str::trim) {
        if line.eq_ignore_ascii_case("\"robocopy exit=$LASTEXITCODE\"") {
            let invocation = match previous.split_once('|') {
                None => previous,
                Some((cmd, pipe)) => {
                    let mut args = pipe.split_whitespace();
                    if !args.next()?.eq_ignore_ascii_case("Select-Object")
                        || !args.next()?.eq_ignore_ascii_case("-Last")
                        || args.next()?.parse::<u32>().is_err()
                        || args.next().is_some()
                    {
                        return None;
                    }
                    cmd
                }
            };
            return literal(invocation).then_some(hint);
        }
        previous = line;
    }
    None
}

pub(super) fn foreground(call: &ToolCallEnvelope, run: process::ProcessRun) -> ToolResult {
    let status = match run.outcome.classify_status() {
        "succeeded" => ToolStatus::Succeeded,
        "benign_no_match" => ToolStatus::BenignNoMatch,
        "uncertain" => ToolStatus::Uncertain,
        "aborted" => ToolStatus::Aborted,
        _ => ToolStatus::Failed,
    };
    // The provider receives only the receipt text. Keep the process
    // exit distinct from evidence about workspace effects.
    let mut prefix_bytes = 0;
    let silent = !run.supervision_failed
        && !run.output_truncated
        && !run.excerpt_truncated
        && run.stdout.trim().is_empty()
        && run.stderr.trim().is_empty();
    let mut text = run.output_excerpt;
    // PowerShell can emit only CRLF, and the combined excerpt may contain
    // a synthetic stderr label. Neither should hide the process receipt.
    // The retained streams remain byte-for-byte unchanged here.
    if silent {
        text.clear();
    }
    let windows_exit = cfg!(windows)
        && !run.supervision_failed
        && !run.outcome.cancelled
        && !run.outcome.timed_out;
    let command = call.arguments["cmd"].as_str().unwrap_or_default();
    let child_denied = windows_exit
        && !run.output_truncated
        && child_security_diagnostic(status, run.outcome.exit_code, &run.stderr);
    let access_hint = if windows_exit && !child_denied {
        windows_access_hint(
            status,
            run.outcome.exit_code,
            command,
            &text,
            if run.output_truncated {
                ""
            } else {
                &run.stderr
            },
        )
    } else {
        None
    };
    let robocopy_hint = if windows_exit
        && access_hint.is_none()
        && !run.output_truncated
        && !run.excerpt_truncated
        && run.stderr.trim().is_empty()
    {
        windows_robocopy_hint(status, run.outcome.exit_code, command, &text)
    } else {
        None
    };
    if status != ToolStatus::Succeeded || text.is_empty() || !run.path_evidence.is_empty() {
        let reason = run
            .outcome
            .postcondition_reason
            .as_deref()
            .unwrap_or_default();
        // A non-zero exit, a timeout and missing file evidence convey
        // different facts. Keep the durable status conservative.
        let verdict = if run.outcome.timed_out {
            "timed out"
        } else if run.outcome.cancelled {
            "cancelled"
        } else if run.supervision_failed {
            "supervision incomplete"
        } else if run.benign_exit {
            "benign_no_match"
        } else if run.outcome.exit_code.is_some_and(|code| code != 0) {
            "failed"
        } else if status == ToolStatus::Uncertain && run.outcome.exit_code == Some(0) {
            "completed, file changes unverified"
        } else {
            run.outcome.classify_status()
        };
        // The OS status after termination describes cleanup, not a result
        // returned by the command. Keep it in structured diagnostics only.
        let mut summary = if run.outcome.cancelled || run.outcome.timed_out {
            kepik_types::command::interruption_summary(
                run.outcome.timed_out.then_some(run.timeout.as_millis()),
                reason,
            )
        } else if let Some(code) = run.outcome.exit_code {
            kepik_types::command::exit_summary(
                code,
                verdict,
                reason,
                run.path_evidence.is_empty() && !run.supervision_failed,
            )
        } else {
            format!("[process no exit code, {verdict}] {reason}")
        };
        // The supervisor de-duplicates citations in request order. Keep
        // paths and untrusted command text out of the observation labels.
        use kepik_types::command::{file_observation, file_summary};
        summary.push_str(&file_summary(run.path_evidence.iter().map(|file| {
            file_observation(
                file.before.is_some(),
                file.after.as_ref().map(|after| after.size),
                file.changed,
                file.error.is_some(),
            )
        })));
        if child_denied {
            summary.push(' ');
            summary.push_str(SECURITY_DIAGNOSTIC);
        } else if let Some(hint) = access_hint {
            summary.push_str(hint.summary());
        }
        if let Some(hint) = robocopy_hint {
            summary.push_str(hint);
        }
        if verdict == "succeeded" && silent {
            summary.push_str(" No visible console output.");
        } else if verdict == "failed" && silent {
            summary.push_str(
                " No console output captured. The exit code alone does not identify the cause. \
                 Check captured variables, redirected logs and partial effects before retrying.",
            );
        }
        text = if text.is_empty() {
            summary.trim_end().to_owned()
        } else {
            if !run.outcome.cancelled
                && !run.outcome.timed_out
                && run.outcome.exit_code.is_some()
                && !run.output_truncated
                && !run.supervision_failed
                && !reason.contains(['\n', '\r'])
                && !text.trim().is_empty()
            {
                prefix_bytes = summary.trim_end().len() + 1;
            }
            format!("{}\n{text}", summary.trim_end())
        };
    }
    let mut result = ToolResult::new(call, status, true, text);
    result.error_kind = match status {
        _ if run.outcome.timed_out => Some(ToolErrorKind::Timeout),
        ToolStatus::Succeeded | ToolStatus::BenignNoMatch => None,
        ToolStatus::Uncertain => Some(ToolErrorKind::Uncertain),
        ToolStatus::Aborted => Some(ToolErrorKind::Cancelled),
        _ => Some(ToolErrorKind::Environment),
    };
    result.meta = serde_json::json!({
        "exit_code": run.outcome.exit_code,
        "preflight_ms": run.preflight.as_millis(),
        "launch_ms": run.launch.as_millis(),
        "supervision_ms": run.supervision.as_millis(),
        "cancelled": run.outcome.cancelled,
        "timed_out": run.outcome.timed_out,
        "timeout_ms": run.timeout.as_millis(),
        "postcondition": run.outcome.postcondition,
        "postcondition_reason": run.outcome.postcondition_reason,
        "output_path": run.outcome.output_path,
        "console_prefix_bytes": prefix_bytes,
        "output_truncated": run.output_truncated,
        "console_silent": silent,
        "excerpt_truncated": run.excerpt_truncated,
        "benign_exit": run.benign_exit,
        "path_evidence": run.path_evidence,
    });
    if let Some(hint) = access_hint {
        result.meta["windows_access_hint"] = json!(hint);
    }
    if robocopy_hint.is_some() {
        result.meta["windows_robocopy_hint"] = json!(true);
    }
    if let Some(digest) = run.output_sha256 {
        result.meta["output_sha256"] = digest.into();
        result.meta["output_handle"] = run.output_path.file_stem().and_then(|v| v.to_str()).into();
    }
    if run.supervision_failed {
        result.meta["supervision_failed"] = true.into();
    }
    result
}

pub(super) fn supervision_error(call: &ToolCallEnvelope, error: io::Error) -> ToolResult {
    if process::started_before_error(&error) {
        let mut result = ToolResult::new(call, ToolStatus::Uncertain, true, error.to_string());
        result.error_kind = Some(ToolErrorKind::Uncertain);
        result.meta = json!({"postcondition":"unknown","supervision_failed":true});
        return result;
    }
    let kind = match error.kind() {
        io::ErrorKind::Interrupted => ToolErrorKind::Cancelled,
        io::ErrorKind::InvalidInput => ToolErrorKind::Arguments,
        _ => ToolErrorKind::Environment,
    };
    ToolResult::rejected(
        call,
        kind,
        format!("process was not started; no effect was executed: {error}"),
    )
}

pub(super) fn log_handle(call: &ToolCallEnvelope) -> Option<&str> {
    call.arguments
        .get("path")?
        .as_str()?
        .strip_prefix("kepik-output://")
}

pub(super) fn scratch_handle(call: &ToolCallEnvelope) -> Option<&str> {
    call.arguments
        .get("path")?
        .as_str()?
        .strip_prefix("kepik-scratch://")
}

const MAX_WINDOW: usize = 12_000;
// At most two captured streams, allowing UTF-8 replacement of invalid bytes.
// One search shares this allowance across the index and all its parts.
const RETAINED_CAP: u64 = (6 * process::MAX_ARTIFACT_BYTES + 32) as u64;
const UNAVAILABLE: &str = "No matching retained output for this session. Check the process handle in the original exec result.";
const SCRATCH_UNAVAILABLE: &str = "No matching retained scratch content for this session. Check the handle in the original tool result.";
const INDEX_UNAVAILABLE: &str = "Cannot search the complete episode within the retained source limits. Read the index and search its available parts separately.";

struct Retained {
    path: PathBuf,
    sha: String,
    incomplete: bool,
}

fn retained(journal: &Journal, handle: &str) -> Option<Retained> {
    let id: u64 = handle.strip_prefix("process-")?.parse().ok()?;
    if id == 0 || handle != format!("process-{id}") {
        return None;
    }
    let path = journal
        .session_dir()
        .join("processes")
        .join(format!("process-{id}.log"));
    let events = journal.events();
    let (index, row) = events.iter().enumerate().rev().find(|(_, e)| {
        e.kind() == Some("tool_result")
            && e.get("protocol").and_then(Value::as_str) == Some(TOOL_RESULT_PROTOCOL)
            && e.get("tool").and_then(Value::as_str) == Some("exec")
            && e.get("executed") == Some(&Value::Bool(true))
            && e.get("meta").is_some_and(|m| m["output_handle"] == handle)
    })?;
    let meta = row.get("meta")?;
    if meta["excerpt_truncated"] != true || meta["output_path"].as_str()? != path.to_str()? {
        return None;
    }
    let action_id: u64 = row
        .get("action_id")?
        .as_str()?
        .strip_prefix("ev:")?
        .parse()
        .ok()?;
    let action = events[..index]
        .iter()
        .rev()
        .find(|e| e.n() == Some(action_id))?;
    if action.kind() != Some("action")
        || action.get("tool") != row.get("tool")
        || !["call_id", "effect_id", "attempt"]
            .iter()
            .all(|k| row.get(k).is_some_and(|v| !v.is_null()) && row.get(k) == action.get(k))
    {
        return None;
    }
    Some(Retained {
        path,
        sha: meta["output_sha256"].as_str()?.to_owned(),
        incomplete: meta["output_truncated"].as_bool()?,
    })
}

fn retained_bytes(
    file: Retained,
    unavailable: &'static str,
    cap: u64,
) -> Result<Vec<u8>, &'static str> {
    let metadata = file.path.symlink_metadata().map_err(|_| unavailable)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > cap {
        return Err(unavailable);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&file.path)
        .map_err(|_| unavailable)?
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable)?;
    // `sha` may be a full digest (process logs) or a 24-char content-address
    // prefix (scratch handles); a prefix match proves the same bytes.
    let digest = format!("{:x}", Sha256::digest(&bytes));
    if bytes.len() as u64 > cap || !digest.starts_with(&file.sha) {
        return Err(unavailable);
    }
    Ok(bytes)
}

fn retained_text(
    file: Retained,
    unavailable: &'static str,
) -> Result<(String, bool), &'static str> {
    let bytes = retained_bytes(file, unavailable, RETAINED_CAP)?;
    let raw = std::str::from_utf8(&bytes).map_err(|_| unavailable)?;
    Ok(serving_text(raw))
}

fn serving_text(raw: &str) -> (String, bool) {
    // Redact the whole stream before slicing so neither page boundary can
    // cut a protected span in half. Only the bounded view leaves this worker.
    let safe = crate::storage::redaction::redact_text_serving(raw);
    let redacted = safe != raw;
    (safe, redacted)
}

fn log_window(
    file: Retained,
    offset: usize,
    limit: usize,
    unavailable: &'static str,
) -> Result<(String, Option<usize>, bool), &'static str> {
    let (safe, redacted) = retained_text(file, unavailable)?;
    let mut lines = process::log_lines(&safe).skip(offset - 1).peekable();
    let mut page = String::new();
    let mut count = 0;
    while let Some(line) = lines.peek() {
        if count == limit || page.len() + line.len() + 16 > MAX_WINDOW {
            break;
        }
        page.push_str(&format!("{:>5}\t{line}\n", offset + count));
        count += 1;
        lines.next();
    }
    if count == 0 {
        return Err("Offset past the end of the retained output. Use a smaller line number.");
    }
    Ok((page, lines.next().map(|_| offset + count), redacted))
}

pub(super) async fn project_log(
    call: &ToolCallEnvelope,
    journal: &Arc<Mutex<Journal>>,
    handle: &str,
    offset: usize,
    limit: usize,
) -> ToolResult {
    if offset == 0 || limit == 0 || offset.checked_add(limit).is_none() {
        return ToolResult::rejected(call, ToolErrorKind::Arguments, "Invalid read window.");
    }
    let file = retained(&journal.lock().expect("journal lock poisoned"), handle);
    let Some(file) = file else {
        return ToolResult::rejected(call, ToolErrorKind::Input, UNAVAILABLE);
    };
    let incomplete = file.incomplete;
    let window =
        tokio::task::spawn_blocking(move || log_window(file, offset, limit, UNAVAILABLE)).await;
    let (page, next, redacted) = match window {
        Ok(Ok(view)) => view,
        Ok(Err(reason)) => return ToolResult::rejected(call, ToolErrorKind::Input, reason),
        Err(_) => {
            return ToolResult::failed(
                call,
                ToolErrorKind::Environment,
                "The log reader did not complete.",
            )
        }
    };
    let position = next.map_or_else(
        || "end of retained output".into(),
        |n| format!("next offset {n}"),
    );
    let cap = if incomplete {
        ", incomplete capture"
    } else {
        ""
    };
    let notice = if redacted { ", redacted" } else { "" };
    let text = format!("[{handle} from line {offset}, {position}{cap}{notice}]\n{page}");
    let mut result = ToolResult::new(call, ToolStatus::Succeeded, true, text);
    result.meta = json!({"handle":handle,"offset":offset,"next_offset":next,"output_truncated":incomplete,"redacted_view":redacted});
    result
}

/// Resolve a `kepik-scratch://{tag}-{sha256[:24]}.txt` handle against this
/// session's journal scratch directory. The content address in the filename
/// is the integrity proof (recomputed at read time in `retained_text`); the
/// handle is a bare filename by construction — separators, parents, and
/// symlinks are refused, and nothing outside the session scratch dir is
/// reachable.
fn scratch_file(journal: &Journal, handle: &str) -> Option<Retained> {
    scratch_at(&journal.session_dir().join("scratch"), handle)
}

/// The pager may reuse a receipt's original cursor only when read can
/// still serve that content from this session.
pub(crate) fn verified_scratch_source(dir: &std::path::Path, handle: &str) -> bool {
    scratch_at(dir, handle)
        .and_then(|file| retained_bytes(file, SCRATCH_UNAVAILABLE, RETAINED_CAP).ok())
        .is_some_and(|bytes| std::str::from_utf8(&bytes).is_ok())
}

fn scratch_at(dir: &std::path::Path, handle: &str) -> Option<Retained> {
    if handle.contains('/')
        || handle.contains('\\')
        || handle.contains("..")
        || !handle.ends_with(".txt")
    {
        return None;
    }
    let (tag, sha24) = handle.strip_suffix(".txt")?.rsplit_once('-')?;
    if tag.is_empty()
        || sha24.len() != 24
        || !sha24.bytes().all(|b| b.is_ascii_hexdigit())
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return None;
    }
    let path = dir.join(handle);
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    Some(Retained {
        path,
        sha: sha24.to_owned(),
        incomplete: false,
    })
}

/// Old scratch offsets count bounded log rows. Keep those cursors stable,
/// but do not insert line numbers or newlines into archived text, which
/// may already be a numbered file page or a single long JSON record.
fn scratch_window(
    file: Retained,
    offset: usize,
    limit: usize,
) -> Result<(String, Option<usize>, bool), &'static str> {
    let (safe, redacted) = retained_text(file, SCRATCH_UNAVAILABLE)?;
    let mut rows = safe
        .split('\n')
        .flat_map(|line| process::log_lines(line).enumerate())
        .skip(offset - 1)
        .peekable();
    let mut page = String::new();
    let mut count = 0;
    while let Some(&(part, row)) = rows.peek() {
        let newline = count > 0 && part == 0;
        if count == limit || page.len() + row.len() + usize::from(newline) > MAX_WINDOW {
            break;
        }
        if newline {
            page.push('\n');
        }
        page.push_str(row);
        count += 1;
        rows.next();
    }
    if count == 0 {
        return Err("Offset past the end of the retained output. Use a smaller offset.");
    }
    if rows.peek().is_some_and(|(part, _)| *part != 0) {
        page.push_str("\n[Line continues at the next offset.]");
    }
    Ok((page, rows.next().map(|_| offset + count), redacted))
}

pub(super) async fn project_scratch(
    call: &ToolCallEnvelope,
    journal: &Arc<Mutex<Journal>>,
    handle: &str,
    offset: usize,
    limit: usize,
) -> ToolResult {
    if offset == 0 || limit == 0 || offset.checked_add(limit).is_none() {
        return ToolResult::rejected(call, ToolErrorKind::Arguments, "Invalid read window.");
    }
    let file = scratch_file(&journal.lock().expect("journal lock poisoned"), handle);
    let Some(file) = file else {
        return ToolResult::rejected(call, ToolErrorKind::Input, SCRATCH_UNAVAILABLE);
    };
    let window = tokio::task::spawn_blocking(move || scratch_window(file, offset, limit)).await;
    let (page, next, redacted) = match window {
        Ok(Ok(view)) => view,
        Ok(Err(reason)) => return ToolResult::rejected(call, ToolErrorKind::Input, reason),
        Err(_) => {
            return ToolResult::failed(
                call,
                ToolErrorKind::Environment,
                "The scratch reader did not complete.",
            )
        }
    };
    let position = next.map_or_else(
        || "end of retained output".into(),
        |n| format!("next offset {n}"),
    );
    let notice = if redacted { ", redacted" } else { "" };
    let text =
        format!("[kepik-scratch://{handle} from offset {offset}, {position}{notice}]\n{page}");
    let mut result = ToolResult::new(call, ToolStatus::Succeeded, true, text);
    result.meta = json!({"handle":handle,"offset":offset,"next_offset":next,"scratch":true,"redacted_view":redacted});
    result
}

/// JournalScratch writes one part for each set bit of the retained row
/// count. Only the canonical multi-part representation is an index. A
/// packed JSON array or a handle quoted in ordinary output stays literal.
fn episode_parts<'a>(handle: &str, body: &'a str) -> Result<Option<Vec<&'a str>>, &'static str> {
    let span = handle
        .strip_prefix("episode-")
        .and_then(|s| s.rsplit_once('-'))
        .and_then(|(range, _)| range.split_once('-'))
        .and_then(|(start, end)| Some((start.parse::<u64>().ok()?, end.parse::<u64>().ok()?)));
    if !matches!(span, Some((start, end)) if start < end && handle.starts_with(&format!("episode-{start}-{end}-")))
        || !body.starts_with("kepik-scratch://")
    {
        return Ok(None);
    }
    let mut parts = Vec::new();
    for uri in body.split('\n') {
        let name = uri
            .strip_prefix("kepik-scratch://")
            .ok_or(INDEX_UNAVAILABLE)?;
        let digest = name
            .strip_prefix("episode-part-")
            .and_then(|s| s.strip_suffix(".txt"))
            .ok_or(INDEX_UNAVAILABLE)?;
        if parts.len() == u64::BITS as usize
            || digest.len() != 24
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || parts.contains(&name)
        {
            return Err(INDEX_UNAVAILABLE);
        }
        parts.push(name);
    }
    if parts.len() < 2 {
        return Err(INDEX_UNAVAILABLE);
    }
    Ok(Some(parts))
}

#[derive(Default)]
struct ScratchSearch {
    page: String,
    matches: usize,
    files_scanned: usize,
    truncated: bool,
    redacted: bool,
    rescan_bytes: u64,
}

impl ScratchSearch {
    fn scan(&mut self, regex: &regex::Regex, max_matches: usize, part: Option<&str>, safe: &str) {
        self.files_scanned += 1;
        let mut heading = part.map(|name| format!("[part kepik-scratch://{name}]\n"));
        let mut offset = 1;
        for (index, line) in safe.split('\n').enumerate() {
            let rows = line.chars().count().max(1).div_ceil(process::LOG_ROW_CHARS);
            // A whole pasted document (or an entire packed episode) can be
            // one JSON line. Search the original line to preserve ^ and \b,
            // but show nearby hits only once, in disjoint excerpts.
            let text = line.strip_suffix('\r').unwrap_or(line);
            let mut from = 0;
            let mut chars_before = 0;
            while let Some(hit) = regex.find_at(text, from) {
                let before = &line[from..hit.start()];
                let start = from + before.char_indices().rev().nth(95).map_or(0, |(at, _)| at);
                let excerpt = &line[start..];
                let end = excerpt
                    .char_indices()
                    .nth(512)
                    .map_or(excerpt.len(), |(at, _)| at);
                let left = if start > 0 { "…" } else { "" };
                let right = if end < excerpt.len() { "…" } else { "" };
                let hit_char = chars_before + before.chars().count();
                let cursor = offset + (hit_char / process::LOG_ROW_CHARS).min(rows - 1);
                let row = format!(
                    "line {}, read offset {cursor}: {left}{}{right}\n",
                    index + 1,
                    &excerpt[..end]
                );
                let header = heading.take().unwrap_or_default();
                if self.matches == max_matches
                    || self.page.len() + header.len() + row.len() > MAX_WINDOW
                {
                    self.truncated = true;
                    return;
                }
                self.page.push_str(&header);
                self.page.push_str(&row);
                self.matches += 1;

                // Skip the excerpt even for an empty match, and never
                // restart inside a match longer than the excerpt.
                let next = (start + end).max(hit.end());
                if next >= text.len() {
                    break;
                }
                // Each new regex search may inspect the entire remaining
                // suffix. Share one extra input budget across all parts.
                self.rescan_bytes += (text.len() - next) as u64;
                if self.rescan_bytes > RETAINED_CAP {
                    self.truncated = true;
                    return;
                }
                chars_before = hit_char + line[hit.start()..next].chars().count();
                from = next;
            }
            offset += rows;
        }
    }
}

fn search_scratch(
    file: Retained,
    regex: &regex::Regex,
    max_matches: usize,
    cap: u64,
) -> Result<ScratchSearch, &'static str> {
    let path = file.path.clone();
    let handle = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(SCRATCH_UNAVAILABLE)?;
    let bytes = retained_bytes(file, SCRATCH_UNAVAILABLE, cap)?;
    let mut search = ScratchSearch::default();
    let body = std::str::from_utf8(&bytes).map_err(|_| SCRATCH_UNAVAILABLE)?;
    if let Some(parts) = episode_parts(handle, body)? {
        let dir = path.parent().ok_or(INDEX_UNAVAILABLE)?;
        let mut remaining = cap - bytes.len() as u64;
        // Verify even the tail after truncation. Never report partial results
        // as a complete search when a part is missing or has changed.
        for name in parts {
            let child = scratch_at(dir, name).ok_or(INDEX_UNAVAILABLE)?;
            let part = retained_bytes(child, INDEX_UNAVAILABLE, remaining)?;
            remaining -= part.len() as u64;
            let raw = std::str::from_utf8(&part).map_err(|_| INDEX_UNAVAILABLE)?;
            if !search.truncated {
                let (safe, redacted) = serving_text(raw);
                search.redacted |= redacted;
                search.scan(regex, max_matches, Some(name), &safe);
            }
        }
    } else {
        let (safe, redacted) = serving_text(body);
        search.redacted = redacted;
        search.scan(regex, max_matches, None, &safe);
    }
    Ok(search)
}

/// Search the same verified, fully redacted bytes as read. Match physical
/// lines, including across old wrap boundaries, then report a read cursor
/// for the row containing each hit. Never search the on-disk journal.
pub(super) async fn grep_scratch(
    call: &ToolCallEnvelope,
    journal: &Arc<Mutex<Journal>>,
    handle: &str,
    pattern: &str,
    case_insensitive: bool,
    max_matches: usize,
) -> ToolResult {
    let regex = match regex::RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .build()
    {
        Ok(regex) => regex,
        Err(e) => {
            return ToolResult::rejected(
                call,
                ToolErrorKind::Arguments,
                format!("Invalid grep pattern: {e}"),
            )
        }
    };
    let file = scratch_file(&journal.lock().expect("journal lock poisoned"), handle);
    let Some(file) = file else {
        return ToolResult::rejected(call, ToolErrorKind::Input, SCRATCH_UNAVAILABLE);
    };
    let search = tokio::task::spawn_blocking(move || {
        search_scratch(file, &regex, max_matches, RETAINED_CAP)
    })
    .await;
    let ScratchSearch {
        mut page,
        matches,
        files_scanned,
        truncated,
        redacted,
        ..
    } = match search {
        Ok(Ok(view)) => view,
        Ok(Err(reason)) => return ToolResult::rejected(call, ToolErrorKind::Input, reason),
        Err(_) => {
            return ToolResult::failed(
                call,
                ToolErrorKind::Environment,
                "The scratch search did not complete.",
            )
        }
    };
    if matches == 0 {
        page.push_str("No matches in the retained text.");
    } else if truncated {
        page.push_str("[Search truncated. Narrow the pattern or read at the listed offset.]");
    }
    let notice = if redacted { ", redacted" } else { "" };
    let text = format!("[kepik-scratch://{handle}{notice}]\n{page}");
    let mut result = ToolResult::new(call, ToolStatus::Succeeded, true, text);
    result.meta = json!({"handle":handle,"scratch":true,"matches":matches,"files_scanned":files_scanned,"truncated":truncated,"redacted_view":redacted});
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ToolCall;
    use std::sync::{Arc, Mutex};

    fn exec_request(cmd: &str) -> ToolCall {
        ToolCall {
            id: "receipt".into(),
            name: "exec".into(),
            arguments: json!({"cmd":cmd}),
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        }
    }

    fn exec_call(cmd: &str) -> ToolCallEnvelope {
        ToolCallEnvelope::from_provider(&exec_request(cmd), "session")
    }

    #[tokio::test]
    async fn exec_source_limits_reject_oversized_input_before_approval_or_effect() {
        use crate::tools::{PolicyDecision, RuntimeToolHost, ToolHost};
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(home.path(), "session").unwrap()));
        let host = RuntimeToolHost::new(journal.clone(), project.path(), "session")
            .unwrap()
            .with_approval_timeout(std::time::Duration::from_millis(100));
        assert!(matches!(
            host.decide(&exec_call("echo test")),
            PolicyDecision::RequireApproval { .. }
        ));
        let (mut text, expected) = if cfg!(windows) {
            ("🦔".repeat(16_374), "32748 UTF-16 code units")
        } else {
            ("🦔".repeat(65_536), "262144 UTF-8 bytes")
        };
        assert!(Request::parse(&exec_call(&text)).is_ok());
        text.push('x');
        let result = host.execute(&exec_request(&text)).await;
        assert_eq!(result.status, ToolStatus::Rejected);
        assert_eq!(result.error_kind, Some(ToolErrorKind::Arguments));
        assert!(!result.executed);
        assert!(result.text.contains(expected), "{}", result.text);
        assert!(host.approvals().pending().is_empty());
        let events = journal.lock().unwrap().read_all().unwrap();
        assert_eq!(
            events
                .iter()
                .filter_map(|row| row.kind())
                .collect::<Vec<_>>(),
            ["action", "tool_result"]
        );
        assert_eq!(events[1].get("executed"), Some(&json!(false)));
    }

    #[test]
    fn post_spawn_supervision_errors_cannot_claim_no_execution() {
        let call = exec_call("Get-Date");
        let cause = || io::Error::new(io::ErrorKind::PermissionDenied, "fixture failure");
        let launch = supervision_error(&call, cause());
        assert_eq!(launch.status, ToolStatus::Rejected);
        assert!(!launch.executed);
        assert_eq!(launch.error_kind, Some(ToolErrorKind::Environment));

        let result = supervision_error(&call, process::supervision_setup_error(cause()));
        assert_eq!(result.status, ToolStatus::Uncertain);
        assert!(result.executed);
        assert_eq!(result.error_kind, Some(ToolErrorKind::Uncertain));
        assert_eq!(result.meta["supervision_failed"], true);
        assert_eq!(result.meta["postcondition"], "unknown");
        assert!(result.meta.get("exit_code").is_none());
        assert!(result.text.contains("fixture failure"));
        assert!(!result.text.contains("no effect was executed"));
    }

    fn simulate_receipt(
        cmd: &str,
        code: i32,
        stdout: &str,
        stderr: &str,
        excerpt: &str,
        truncated: bool,
    ) -> ToolResult {
        let call = exec_call(cmd);
        foreground(
            &call,
            process::ProcessRun {
                outcome: process::ProcessOutcome {
                    exit_code: Some(code),
                    cancelled: false,
                    timed_out: false,
                    postcondition: process::Postcondition::Unknown,
                    postcondition_reason: Some(
                        kepik_types::command::COMPLETED_WITHOUT_PROBES.into(),
                    ),
                    output_path: None,
                    benign_exit: false,
                    supervision_failed: false,
                },
                preflight: Default::default(),
                launch: Default::default(),
                supervision: Default::default(),
                timeout: Default::default(),
                output_excerpt: excerpt.into(),
                output_sha256: None,
                supervision_failed: false,
                stdout: stdout.into(),
                stderr: stderr.into(),
                output_path: PathBuf::new(),
                output_truncated: false,
                excerpt_truncated: truncated,
                benign_exit: false,
                path_evidence: Vec::new(),
            },
        )
    }

    #[test]
    fn whitespace_only_console_still_reports_exit_without_hiding_real_output() {
        let receipt = |code, stdout: &str, stderr: &str, excerpt: &str, truncated| {
            simulate_receipt("fixture", code, stdout, stderr, excerpt, truncated)
        };
        for (out, err, text) in [
            ("\r\n", "", "\r\n"),
            ("", " \t", "[stderr]\n \t"),
            ("", "", ""),
        ] {
            let ok = receipt(0, out, err, text, false);
            assert_eq!(ok.status, ToolStatus::Succeeded);
            assert_eq!(ok.meta["console_silent"], true);
            assert_eq!(
                ok.text,
                "[process exit code 0, succeeded] No visible console output."
            );
            assert_eq!(
                ok.meta["postcondition_reason"],
                kepik_types::command::COMPLETED_WITHOUT_PROBES
            );
            let failed = receipt(37, out, err, text, false);
            assert_eq!(failed.status, ToolStatus::Failed);
            assert!(failed.text.contains("exit code 37, failed"));
            assert!(failed.text.contains("exit code alone"));
        }
        let nonempty = receipt(0, "\r\n  real\n", "", "\r\n  real\n", false);
        assert_eq!(nonempty.text, "\r\n  real\n");
        let failed = receipt(1, "", "error", "[stderr]\nerror", false);
        assert_eq!(
            failed.text,
            "[process exit code 1, failed]\n[stderr]\nerror"
        );
        assert_eq!(
            failed.meta["console_prefix_bytes"],
            "[process exit code 1, failed]\n".len()
        );
        let incomplete = receipt(0, " ", "", "[retained log]", true);
        assert_eq!(incomplete.meta["console_silent"], false);
        assert_eq!(incomplete.text, "[retained log]");
    }

    #[test]
    fn robocopy_hint_requires_literal_invocation_and_matching_script_evidence() {
        let hint =
            |code, cmd, output| windows_robocopy_hint(ToolStatus::Failed, Some(code), cmd, output);
        let direct = "RoBoCoPy.exe src dst /E";
        for code in 1..=7 {
            assert!(hint(code, direct, "").is_some());
        }
        for code in [-1, 0, 8, 16] {
            assert_eq!(hint(code, direct, ""), None);
        }
        assert_eq!(
            windows_robocopy_hint(ToolStatus::Uncertain, Some(3), direct, ""),
            None
        );
        let script = "Get-Date\r\nrobocopy src dst /E | Select-Object -Last 12\r\n\"robocopy exit=$LASTEXITCODE\"\r\nGet-Date";
        let output = "summary\r\nrobocopy exit=3\r\nmore";
        assert!(hint(3, script, output)
            .unwrap()
            .contains("extra destination entries"));
        assert_eq!(hint(3, script, "robocopy exit=30"), None);
        assert_eq!(hint(2, script, output), None);
        for unrelated in [
            "echo robocopy src dst",
            "robocopy-wrapper src dst",
            "robocopy src dst; exit 3",
            "robocopy src dst | other\n\"robocopy exit=$LASTEXITCODE\"",
            "robocopy src dst\nother\n\"robocopy exit=$LASTEXITCODE\"",
            "robocopy src dst\n\"robocopy exit=3\"",
        ] {
            assert_eq!(hint(3, unrelated, output), None, "{unrelated}");
        }
    }

    #[test]
    fn robocopy_receipt_preserves_process_exit_and_unverified_files() {
        let cmd = "robocopy src dst /E";
        let output = "summary";
        let result = simulate_receipt(cmd, 3, output, "", output, false);
        assert_eq!(result.status, ToolStatus::Failed);
        assert_eq!(result.meta["exit_code"], 3);
        assert_eq!(result.meta["postcondition"], "unknown");
        assert_eq!(result.meta["windows_robocopy_hint"] == true, cfg!(windows));
        assert_eq!(
            result.text.contains("If Robocopy returned 3"),
            cfg!(windows)
        );
        let prefix = result.meta["console_prefix_bytes"].as_u64().unwrap() as usize;
        assert_eq!(&result.text[prefix..], output);
        for result in [
            simulate_receipt(cmd, 8, output, "", output, false),
            simulate_receipt(cmd, 3, output, "", output, true),
            simulate_receipt(cmd, 3, "", "error", "error", false),
            simulate_receipt(cmd, 3, "Access denied", "", "Access denied", false),
        ] {
            assert!(result.meta.get("windows_robocopy_hint").is_none());
        }
    }

    #[test]
    fn windows_access_hints_require_a_failed_exit_and_corroborating_output() {
        use WindowsAccessHint::*;
        let failed = |cmd, text| windows_access_hint(ToolStatus::Failed, Some(1), cmd, text, "");
        for output in [
            "tar.exe\nImpossible d’ouvrir le magasin des données de configuration de démarrage.\r\nAccès refusé.",
            "The boot configuration data store could not be opened.\nAccess is denied.",
        ] {
            assert_eq!(failed("Get-Date; BCDEdit.exe /enum", output), Some(BootStoreDenied));
            assert_eq!(failed("Get-Date", output), Some(AccessDenied));
            for status in [ToolStatus::Succeeded, ToolStatus::Uncertain, ToolStatus::Aborted, ToolStatus::BenignNoMatch] {
                assert_eq!(windows_access_hint(status, Some(1), "bcdedit", output, ""), None);
            }
            for code in [None, Some(0)] {
                assert_eq!(windows_access_hint(ToolStatus::Failed, code, "bcdedit", output, ""), None);
            }
        }
        assert_eq!(
            failed("Get-Item", "The requested operation requires elevation."),
            Some(ElevationRequired)
        );
        assert_eq!(failed("Get-Item", "Accès refusé."), Some(AccessDenied));
        assert_eq!(failed("bcdedit /enum", "Unknown parameter"), None);
        assert_eq!(failed("Get-Item", ""), None);
        for (command, output) in [
            (
                "wsl.exe",
                "Le sous-système Windows pour Linux n'est pas installé.",
            ),
            ("tar.exe", "tar.exe: file.txt: Not found in archive"),
            (
                "tar.exe",
                "tar.exe: Error opening archive: Zstd decompression failed",
            ),
            (
                "utility.exe",
                "Stopped after native failure on line 3 (exit 1).",
            ),
        ] {
            assert_eq!(failed(command, output), None, "{output}");
        }
    }

    #[test]
    fn nested_powershell_security_errors_also_warn_against_retrying() {
        let detail = "Accès refusé.\r\n    + CategoryInfo : Erreur de sécurité : (:) [], PSSecurityException\r\n    + FullyQualifiedErrorId : UnauthorizedAccess\r\n\r\n";
        let denied =
            |code, text: &str| child_security_diagnostic(ToolStatus::Failed, Some(code), text);
        assert!(denied(1, detail));
        assert!(!denied(0, detail));
        assert!(!denied(2, detail));
        assert!(!denied(1, &format!("{detail}later error")));
        assert!(!denied(1, &detail.replace("CategoryInfo", "Other")));
        assert!(!denied(1, &detail.replace("PSSecurityException", "Other")));
        assert!(!denied(
            1,
            &detail.replace("UnauthorizedAccess", "NotUnauthorizedAccess")
        ));
        #[cfg(windows)]
        {
            let receipt = simulate_receipt("powershell", 1, "", detail, detail, false);
            assert!(receipt.text.contains(SECURITY_DIAGNOSTIC));
            assert!(receipt.meta.get("windows_access_hint").is_none());
            assert!(receipt.text.ends_with(detail));
            assert_eq!(receipt.status, ToolStatus::Failed);
            let echo = simulate_receipt("powershell", 1, detail, "", detail, false);
            assert!(!echo.text.contains(SECURITY_DIAGNOSTIC));
        }
    }

    #[test]
    fn windows_access_hint_defers_to_the_runners_final_security_diagnostic() {
        let warning = SECURITY_DIAGNOSTIC;
        assert!(warning.contains("No retry, even in a child process."));
        assert!(include_str!("../windows_exec/runner.ps1").contains(warning));
        let hint = |exit, output: &str, stderr: &str| {
            windows_access_hint(
                ToolStatus::Failed,
                Some(exit),
                "Get-Item file",
                output,
                stderr,
            )
        };
        for detail in ["Access is denied.", "Accès refusé.", "Requires elevation."] {
            let line = format!(
                "[PowerShell runtime, line 1, SecurityError, PSSecurityException] {detail}"
            );
            let diagnostic = format!("other output\r\n{warning}\r\n{line}\r\n");
            assert_eq!(hint(1, &diagnostic, &diagnostic), None);
            assert!(hint(1, &diagnostic, "").is_some());
            assert!(hint(1, &line, &line).is_some());
            assert!(hint(2, &diagnostic, &diagnostic).is_some());
            let later = format!("{diagnostic}Access is denied.\n");
            assert!(hint(1, &later, &later).is_some());
            #[cfg(windows)]
            {
                let receipt =
                    simulate_receipt("Get-Item file", 1, "", &diagnostic, &diagnostic, false);
                assert_eq!(receipt.status, ToolStatus::Failed);
                assert_eq!(receipt.meta["exit_code"], 1);
                assert!(receipt.meta.get("windows_access_hint").is_none());
                assert!(receipt.text.ends_with(&diagnostic));
            }
        }
    }

    #[test]
    fn windows_access_hint_recognizes_only_the_final_runner_category_on_stderr() {
        let cmd = "Get-Content file.txt";
        let line = "[PowerShell runtime, line 1, PermissionDenied, GetContentReaderUnauthorizedAccessError] Access to the path 'file.txt' is denied.";
        let unknown = "[PowerShell runtime, location unavailable, PermissionDenied, WriteError] L’accès au chemin 'file.txt' est refusé.";
        for raw in [line.to_owned(), format!("other output\r\n{unknown}\r\n")] {
            let hint =
                |status, exit, stderr: &str| windows_access_hint(status, exit, cmd, &raw, stderr);
            assert_eq!(
                hint(ToolStatus::Failed, Some(1), &raw),
                Some(WindowsAccessHint::AccessDenied)
            );
            assert_eq!(hint(ToolStatus::Failed, Some(1), ""), None);
            for exit in [None, Some(0), Some(2)] {
                assert_eq!(hint(ToolStatus::Failed, exit, &raw), None);
            }
            for status in [
                ToolStatus::Succeeded,
                ToolStatus::Uncertain,
                ToolStatus::Aborted,
                ToolStatus::Denied,
                ToolStatus::Rejected,
            ] {
                assert_eq!(hint(status, Some(1), &raw), None);
            }
        }
        for other in [
            format!("quoted: {line}"),
            format!("{line}\r\nAnother failure"),
            line.replace("runtime", "parse"),
            line.replace("line 1", "line 0"),
            line.replace("PermissionDenied", "ObjectNotFound"),
            line.replace("GetContentReaderUnauthorizedAccessError", "bad id"),
            "[PowerShell runtime, line 1, PermissionDenied, Error] ".into(),
        ] {
            assert_eq!(
                windows_access_hint(ToolStatus::Failed, Some(1), cmd, &other, &other),
                None,
                "{other}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_access_hint_runner_receipt_keeps_failed_exit_and_console() {
        let cmd = "Get-Content file.txt";
        let line = "[PowerShell runtime, line 1, PermissionDenied, ReadError] Access to the path 'file.txt' is denied.";
        let excerpt = format!("[stderr]\n{line}");
        let receipt = simulate_receipt(cmd, 1, "", line, &excerpt, false);
        assert_eq!(receipt.status, ToolStatus::Failed);
        assert_eq!(receipt.meta["exit_code"], 1);
        assert_eq!(
            receipt.meta["windows_access_hint"],
            json!(WindowsAccessHint::AccessDenied)
        );
        assert!(receipt.text.ends_with(&excerpt));
        let quoted = simulate_receipt(cmd, 1, line, "", line, false);
        assert!(quoted.meta.get("windows_access_hint").is_none());
    }

    fn scratch_fixture() -> (tempfile::TempDir, Arc<Mutex<Journal>>, String, String) {
        let home = tempfile::tempdir().unwrap();
        let journal = Journal::new(home.path(), "session").unwrap();
        let body = "alpha line\nbravo line\ncharlie line\n";
        let sha = format!("{:x}", Sha256::digest(body.as_bytes()));
        let name = format!("t42-{}.txt", &sha[..24]);
        let dir = journal.session_dir().join("scratch");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(&name), body).unwrap();
        (home, Arc::new(Mutex::new(journal)), name, sha)
    }

    fn read_call(handle: &str) -> ToolCallEnvelope {
        let call = ToolCall {
            id: "c1".into(),
            name: "read".into(),
            arguments: json!({"path": format!("kepik-scratch://{handle}")}),
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        };
        ToolCallEnvelope::from_provider(&call, "session")
    }

    #[tokio::test]
    async fn scratch_handle_reads_windows_of_the_retained_body() {
        let (_home, journal, name, _sha) = scratch_fixture();
        let call = read_call(&name);
        let first = project_scratch(&call, &journal, &name, 1, 2).await;
        assert_eq!(first.status, ToolStatus::Succeeded, "{first:?}");
        assert!(first.text.contains("alpha line") && first.text.contains("bravo line"));
        assert!(first.text.contains("next offset 3"), "{}", first.text);
        let rest = project_scratch(&call, &journal, &name, 3, 10).await;
        assert_eq!(rest.status, ToolStatus::Succeeded, "{rest:?}");
        assert!(rest.text.contains("charlie line"));
        assert!(
            rest.text.contains("end of retained output"),
            "{}",
            rest.text
        );
    }

    #[tokio::test]
    async fn scratch_handle_rejects_traversal_wrong_sha_and_missing_files() {
        let (_home, journal, name, sha) = scratch_fixture();
        let call = read_call(&name);
        for bad in [
            "../events.jsonl",
            "t42-XYZ.txt",
            &format!("t42-{}.txt", &sha[1..25]),
            "t99-000000000000000000000000.txt",
        ] {
            let refused = project_scratch(&call, &journal, bad, 1, 2).await;
            assert_eq!(
                refused.status,
                ToolStatus::Rejected,
                "{bad} must be refused: {refused:?}"
            );
            assert!(!refused.executed);
        }
        // Same-length tampered bytes fail the content-address check.
        let dir = journal.lock().unwrap().session_dir().join("scratch");
        std::fs::write(dir.join(&name), "alpha line\nbravo line\nCHARLIE line\n").unwrap();
        let tampered = project_scratch(&call, &journal, &name, 1, 2).await;
        assert_eq!(tampered.status, ToolStatus::Rejected, "{tampered:?}");
    }

    #[test]
    fn scratch_grep_long_lines_group_nearby_hits_and_bound_distant_excerpts() {
        let body = format!(
            "header\nhit early, hit nearby {}hit late\r\nhit next line",
            "é".repeat(4_000)
        );
        let pattern = regex::Regex::new("hit").unwrap();
        let mut found = ScratchSearch::default();
        found.scan(&pattern, 3, Some("part"), &body);
        assert_eq!(found.matches, 3);
        assert!(!found.truncated);
        assert_eq!(found.page.matches("[part ").count(), 1);
        assert!(found
            .page
            .contains("line 2, read offset 2: hit early, hit nearby"));
        assert!(found.page.contains("line 2, read offset 4:"));
        assert!(found.page.contains("hit late"));
        assert!(found.page.contains("line 3, read offset 5: hit next line"));

        let mut limited = ScratchSearch::default();
        limited.scan(&pattern, 1, None, &body);
        assert_eq!(limited.matches, 1);
        assert!(limited.truncated && !limited.page.contains("hit late"));

        let mut exhausted = ScratchSearch {
            rescan_bytes: RETAINED_CAP,
            ..Default::default()
        };
        exhausted.scan(&pattern, 3, None, &body);
        assert!(exhausted.truncated);
        assert_eq!(exhausted.matches, 1);
    }

    #[test]
    fn scratch_grep_long_lines_preserve_anchors_and_progress_past_empty_matches() {
        let body = "界".repeat(32_000);
        for pattern in ["^", r"\b界", "界+"] {
            let mut found = ScratchSearch::default();
            found.scan(&regex::Regex::new(pattern).unwrap(), 100, None, &body);
            assert_eq!(found.matches, 1, "{pattern}");
            assert!(!found.truncated);
        }
        let mut found = ScratchSearch::default();
        found.scan(&regex::Regex::new("x*").unwrap(), 100, None, &body);
        assert!(found.matches > 1 && found.matches < 100);
        assert!(found.truncated && found.page.len() <= MAX_WINDOW);
        assert!(found.page.contains("line 1, read offset 2:"));
    }

    #[test]
    fn scratch_grep_episode_index_refuses_arbitrary_expansion() {
        let index = "episode-0-17-000000000000000000000000.txt";
        let a = "kepik-scratch://episode-part-0123456789abcdef01234567.txt";
        let b = "kepik-scratch://episode-part-1123456789abcdef01234567.txt";
        let body = format!("{a}\n{b}");
        for other in [
            "t42",
            "episode-part",
            "episode-old",
            "episode-17-0",
            "episode-00-17",
        ] {
            let handle = format!("{other}-000000000000000000000000.txt");
            assert_eq!(episode_parts(&handle, &body), Ok(None));
        }
        assert_eq!(
            episode_parts(index, r#"[{"text":"kepik-scratch://example"}]"#),
            Ok(None)
        );
        for invalid in [
            format!("{a}\n{a}"),
            format!("{a}\n../events.jsonl"),
            format!("{a}\nkepik-scratch://{index}"),
            body.replace("episode-part-", "t42-"),
            body.replace("episode-part-", "episode-part-../"),
            body.replace("abcdef", "ABCDEF"),
            (0..65)
                .map(|i| format!("kepik-scratch://episode-part-{i:024x}.txt"))
                .collect::<Vec<_>>()
                .join("\n"),
        ] {
            assert_eq!(episode_parts(index, &invalid), Err(INDEX_UNAVAILABLE));
        }
    }

    #[test]
    fn scratch_grep_episode_index_does_not_follow_deduplicated_nonpart_aliases() {
        let (_home, journal, name, _) = scratch_fixture();
        let journal = journal.lock().unwrap();
        // Offload may reuse an earlier file with identical content. It is
        // still readable directly but its tag cannot grant index expansion.
        let alias = journal
            .offload("episode-part", "alpha line\nbravo line\ncharlie line\n")
            .unwrap();
        assert_eq!(alias.file_name().unwrap().to_str(), Some(name.as_str()));
        let other = journal.offload("episode-part", "another row\n").unwrap();
        let body = format!(
            "kepik-scratch://{name}\nkepik-scratch://{}",
            other.file_name().unwrap().to_str().unwrap()
        );
        let index = journal.offload("episode-0-17", &body).unwrap();
        let re = regex::Regex::new("alpha").unwrap();
        let search =
            |name| search_scratch(scratch_file(&journal, name).unwrap(), &re, 2, RETAINED_CAP);
        assert_eq!(
            search(index.file_name().unwrap().to_str().unwrap()).err(),
            Some(INDEX_UNAVAILABLE)
        );
        assert_eq!(search(&name).unwrap().matches, 1);
    }

    #[test]
    fn scratch_grep_episode_index_shares_one_byte_budget_and_checks_the_tail() {
        let (_home, journal, _, _) = scratch_fixture();
        let journal = journal.lock().unwrap();
        let offload = |tag, body: &str| {
            let file = journal.offload(tag, body).unwrap();
            file.file_name().unwrap().to_str().unwrap().to_owned()
        };
        let a = offload("episode-part", "start\nstart\n");
        let b = offload("episode-part", "finish\n");
        let body = format!("kepik-scratch://{a}\nkepik-scratch://{b}");
        let index = offload("episode-0-17", &body);
        let cap = (body.len() + "start\nstart\nfinish\n".len()) as u64;
        let re = regex::Regex::new("start").unwrap();
        let search = |cap| search_scratch(scratch_file(&journal, &index).unwrap(), &re, 1, cap);
        assert!(search(cap).unwrap().truncated);
        assert_eq!(search(cap - 1).err(), Some(INDEX_UNAVAILABLE));
        std::fs::remove_file(journal.session_dir().join("scratch").join(b)).unwrap();
        assert_eq!(search(cap).err(), Some(INDEX_UNAVAILABLE));
    }
}
