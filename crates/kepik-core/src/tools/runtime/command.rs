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
        if command.trim().is_empty() || command.len() > 256 * 1024 || command.contains('\0') {
            return Err("exec command is blank, contains NUL or exceeds the 256 KiB limit; no effect was executed".into());
        }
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

/// PowerShell may merge native stderr into stdout. Only attach advice to
/// observed failed exits. Never derive a policy decision from console text.
fn windows_access_hint(
    status: ToolStatus,
    exit: Option<i32>,
    command: &str,
    output: &str,
) -> Option<WindowsAccessHint> {
    if status != ToolStatus::Failed || matches!(exit, None | Some(0)) {
        return None;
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
    let access_hint = if cfg!(windows)
        && !run.supervision_failed
        && !run.outcome.cancelled
        && !run.outcome.timed_out
    {
        windows_access_hint(
            status,
            run.outcome.exit_code,
            call.arguments["cmd"].as_str().unwrap_or_default(),
            &text,
        )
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
        if let Some(hint) = access_hint {
            summary.push_str(hint.summary());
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
const UNAVAILABLE: &str = "No matching retained output for this session. Check the process handle in the original exec result.";
const SCRATCH_UNAVAILABLE: &str = "No matching retained scratch content for this session. Check the handle in the original tool result.";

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

fn log_window(
    file: Retained,
    offset: usize,
    limit: usize,
    unavailable: &'static str,
) -> Result<(String, Option<usize>, bool), &'static str> {
    // At most two captured streams, allowing UTF-8 replacement of invalid bytes.
    const CAP: u64 = (6 * process::MAX_ARTIFACT_BYTES + 32) as u64;
    let metadata = file.path.symlink_metadata().map_err(|_| unavailable)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > CAP {
        return Err(unavailable);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&file.path)
        .map_err(|_| unavailable)?
        .take(CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable)?;
    // `sha` may be a full digest (process logs) or a 24-char content-address
    // prefix (scratch handles); a prefix match proves the same bytes.
    let digest = format!("{:x}", Sha256::digest(&bytes));
    if bytes.len() as u64 > CAP || !digest.starts_with(&file.sha) {
        return Err(unavailable);
    }
    // Redact the whole stream before slicing so neither page boundary can
    // cut a protected span in half. Only the bounded view leaves this worker.
    let raw = std::str::from_utf8(&bytes).map_err(|_| unavailable)?;
    let safe = crate::storage::redaction::redact_text_serving(raw);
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
    Ok((page, lines.next().map(|_| offset + count), safe != raw))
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
/// is the integrity proof (recomputed at read time in `log_window`); the
/// handle is a bare filename by construction — separators, parents, and
/// symlinks are refused, and nothing outside the session scratch dir is
/// reachable.
fn scratch_file(journal: &Journal, handle: &str) -> Option<Retained> {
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
    let path = journal.session_dir().join("scratch").join(handle);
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
    let window =
        tokio::task::spawn_blocking(move || log_window(file, offset, limit, SCRATCH_UNAVAILABLE))
            .await;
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
    let text = format!("[{handle} from line {offset}, {position}{notice}]\n{page}");
    let mut result = ToolResult::new(call, ToolStatus::Succeeded, true, text);
    result.meta = json!({"handle":handle,"offset":offset,"next_offset":next,"scratch":true,"redacted_view":redacted});
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ToolCall;
    use std::sync::{Arc, Mutex};

    #[test]
    fn whitespace_only_console_still_reports_exit_without_hiding_real_output() {
        let call = ToolCallEnvelope::from_provider(
            &ToolCall {
                id: "receipt".into(),
                name: "exec".into(),
                arguments: json!({"cmd":"fixture"}),
                provider_index: 0,
                args_repaired: false,
                error: None,
                provider_id: None,
            },
            "session",
        );
        let receipt = |code, stdout: &str, stderr: &str, excerpt: &str, truncated| {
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
    fn windows_access_hints_require_a_failed_exit_and_corroborating_output() {
        use WindowsAccessHint::*;
        let failed = |cmd, text| windows_access_hint(ToolStatus::Failed, Some(1), cmd, text);
        for output in [
            "tar.exe\nImpossible d’ouvrir le magasin des données de configuration de démarrage.\r\nAccès refusé.",
            "The boot configuration data store could not be opened.\nAccess is denied.",
        ] {
            assert_eq!(failed("Get-Date; BCDEdit.exe /enum", output), Some(BootStoreDenied));
            assert_eq!(failed("Get-Date", output), Some(AccessDenied));
            for status in [ToolStatus::Succeeded, ToolStatus::Uncertain, ToolStatus::Aborted, ToolStatus::BenignNoMatch] {
                assert_eq!(windows_access_hint(status, Some(1), "bcdedit", output), None);
            }
            for code in [None, Some(0)] {
                assert_eq!(windows_access_hint(ToolStatus::Failed, code, "bcdedit", output), None);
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
}
