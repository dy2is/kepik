//! A-03: block the third request for an identical effect before dispatch.
//! Shell commands can also be inspections. Give the model one chance per
//! turn to use the previous result or change strategy, without guessing
//! effects from shell syntax. A further blocked command ends the turn.
//! Inspections are always served. Compare their actual, served bytes and
//! give the next request a bounded advisory when a result keeps recurring.

use super::CommandFailure;
use crate::memory::evidence::{exit_status_is_authoritative, is_direct_test_command, is_test_cmd};
use crate::tools::plan::{PlanSnapshot, PlanStep, PlanStepStatus};
use crate::tools::{ToolResult, ToolStatus};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// How many times one effect fingerprint may be requested before the turn is
/// called looping. `2` accepts the first exact repeat (a provider can re-emit
/// a call as a transport artifact); the third request is the signal.
pub(crate) const REPEAT_TOLERANCE: u32 = 2;

/// How many near-identical effect requests one turn may issue before the
/// dispatcher treats the sequence as a no-progress loop. The exact guard stays
/// at [`REPEAT_TOLERANCE`]; this one is deliberately looser because it ignores
/// volatile digits and whitespace, which a legitimate re-run may also change.
pub(crate) const NEAR_TOLERANCE: u32 = 5;

/// Maximum consecutive blocked repeat attempts allowed to receive a replan
/// hint before escalating to `ContinuationExhausted`. Resets on any successful
/// non-blocked tool call or workspace mutation.
pub(crate) const MAX_CONSECUTIVE_REPLAN_BLOCKS: usize = 1;

/// Tools whose repetition is a no-progress loop rather than normal inspection.
///
/// `read`/`search` style inspection is excluded: an agent legitimately re-reads
/// a file it edited. A command can legitimately be repeated after an edit.
const EFFECTFUL: &[&str] = &["write", "edit", "exec", "py", "proc"];

struct ErrorSignatureRule {
    regex: regex::Regex,
    capture_group: usize,
    high_confidence: bool,
}

fn error_signature_rules() -> &'static [ErrorSignatureRule] {
    static RULES: std::sync::OnceLock<Vec<ErrorSignatureRule>> = std::sync::OnceLock::new();
    RULES.get_or_init(|| {
        let specs: &[(&str, usize, bool)] = &[
            // Priority 1: Android / ADB error codes.
            (r"INSTALL_FAILED_[A-Z0-9_]+", 0, true),
            (r"INSTALL_PARSE_FAILED_[A-Z0-9_]+", 0, true),
            (r"DELETE_FAILED_[A-Z0-9_]+", 0, true),
            (r"Failure \[([A-Z0-9_]+)", 1, true),
            // Priority 2: Specific hard runtime / OS / build error classes.
            (r"Resources\$NotFoundException", 0, true),
            (
                r#"ModuleNotFoundError: (?:No module named )?[A-Za-z0-9_.'"]+"#,
                0,
                true,
            ),
            (r#"No module named [A-Za-z0-9_.'"]+"#, 0, false),
            (r"CommandNotFoundException", 0, false),
            (r"Permission denied", 0, true),
            (r"No such file or directory", 0, true),
            (r"Directory not empty", 0, true),
            (r"error\[E\d{4}\]", 0, false),
            (r"mv: bad", 0, true),
        ];
        specs
            .iter()
            .map(
                |&(pattern, capture_group, high_confidence)| ErrorSignatureRule {
                    regex: regex::Regex::new(pattern).expect("exec error signature regex"),
                    capture_group,
                    high_confidence,
                },
            )
            .collect()
    })
}

/// Extract a normalized, high-signal recurring failure signature from an `exec`
/// result body, even when a wrapper (such as PowerShell `2>&1 | Out-String`)
/// masks `exit_code == Some(0)`. Lower-confidence patterns require a non-zero
/// or absent exit code.
pub(crate) fn extract_exec_error_signature(text: &str, exit_code: Option<i64>) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let non_zero = exit_code != Some(0);
    for rule in error_signature_rules() {
        if !non_zero && !rule.high_confidence {
            continue;
        }
        if let Some(caps) = rule.regex.captures(text) {
            if let Some(matched) = caps.get(rule.capture_group) {
                let sig = matched.as_str().trim();
                if !sig.is_empty() {
                    return Some(sig.to_owned());
                }
            }
        }
    }
    None
}

/// Split a shell command into pipeline/chain segments outside single and
/// double quotes.
fn split_shell_segments(command: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let bytes = command.as_bytes();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            let sep_len = match b {
                b';' | b'\n' => 1,
                b'|' => {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                        2
                    } else {
                        1
                    }
                }
                b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => 2,
                _ => 0,
            };
            if sep_len > 0 {
                let seg = command[start..i].trim();
                if !seg.is_empty() {
                    segments.push(seg);
                }
                i += sep_len;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    let tail = command[start..].trim();
    if !tail.is_empty() {
        segments.push(tail);
    }
    segments
}

/// Return true if a shell segment contains an unquoted file output redirection
/// (ignoring benign stderr-to-stdout / null redirects like `2>&1` or `2>$null`).
fn segment_has_output_redirect(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if b == b'"' && !in_single {
            in_double = !in_double;
        } else if b == b'>' && !in_single && !in_double {
            let rest = segment[i + 1..].trim_start();
            let is_stderr_benign = i > 0
                && bytes[i - 1] == b'2'
                && (rest.starts_with("&1")
                    || rest.starts_with("/dev/null")
                    || rest.to_ascii_lowercase().starts_with("$null"));
            if !is_stderr_benign {
                return true;
            }
        }
    }
    false
}

/// True when `command` is purely a read-only source search/inspection command
/// (e.g. `Select-String`, `Get-Content`, `rg`, `grep`, `cat`, `git grep`),
/// optionally chained with `cd`/`Set-Location` or stdout filters. Used to avoid
/// false positives when a clean (`exit_code == 0`) source read prints error
/// strings from source code.
fn is_pure_source_read_command(command: &str) -> bool {
    let segments = split_shell_segments(command);
    if segments.is_empty() {
        return false;
    }
    let mut has_reader = false;
    for segment in segments {
        if segment_has_output_redirect(segment) {
            return false;
        }
        let mut tokens = segment.split_whitespace();
        let mut head = None;
        for token in tokens.by_ref() {
            let trimmed = token.trim_matches(['(', ')', '"', '\'']);
            if trimmed.is_empty() || trimmed == "&" {
                continue;
            }
            if !trimmed.starts_with('-') && trimmed.contains('=') {
                continue;
            }
            head = Some(trimmed);
            break;
        }
        let Some(head) = head else {
            return false;
        };
        let basename = head
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(head)
            .to_ascii_lowercase();
        let cmd = basename.strip_suffix(".exe").unwrap_or(&basename);
        if cmd == "git" {
            let sub = tokens
                .next()
                .map(|t| t.trim_matches(['"', '\'']).to_ascii_lowercase());
            if matches!(sub.as_deref(), Some("grep" | "show" | "diff" | "log")) {
                has_reader = true;
            } else {
                return false;
            }
        } else if matches!(
            cmd,
            "rg" | "grep"
                | "egrep"
                | "fgrep"
                | "ag"
                | "ack"
                | "select-string"
                | "sls"
                | "get-content"
                | "gc"
                | "cat"
                | "type"
                | "head"
                | "tail"
                | "sed"
                | "findstr"
                | "bat"
                | "less"
                | "more"
        ) {
            has_reader = true;
        } else if matches!(
            cmd,
            "cd" | "set-location"
                | "sl"
                | "push-location"
                | "pushd"
                | "out-string"
                | "select-object"
                | "select"
                | "where-object"
                | "where"
                | "format-table"
                | "ft"
                | "format-list"
                | "fl"
                | "measure-object"
                | "measure"
                | "sort-object"
                | "sort"
                | "wc"
                | "cut"
                | "uniq"
        ) {
            continue;
        } else {
            return false;
        }
    }
    has_reader
}

/// Normalize a path key for per-file read-coverage and redundant-read tracking.
fn coverage_path_key(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(normalized) = crate::quality::craft::advisory_path(trimmed) {
        return Some(normalized);
    }
    Some(trimmed.replace('\\', "/"))
}

fn uncovered_lines(intervals: &[(usize, usize)], start: usize, end: usize) -> usize {
    if start == 0 || end < start {
        return 0;
    }
    let total = end - start + 1;
    let mut covered = 0usize;
    for &(lo, hi) in intervals {
        if hi < start {
            continue;
        }
        if lo > end {
            break;
        }
        let overlap_lo = lo.max(start);
        let overlap_hi = hi.min(end);
        if overlap_lo <= overlap_hi {
            covered = covered.saturating_add(overlap_hi - overlap_lo + 1);
        }
    }
    total.saturating_sub(covered)
}

fn merge_interval(intervals: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    if start == 0 || end < start {
        return;
    }
    if intervals.len() >= 256 {
        intervals.drain(..128);
    }
    let mut merged = Vec::with_capacity(intervals.len() + 1);
    let mut new_lo = start;
    let mut new_hi = end;
    let mut inserted = false;
    for &(lo, hi) in intervals.iter() {
        if hi.saturating_add(1) < new_lo {
            merged.push((lo, hi));
        } else if new_hi.saturating_add(1) < lo {
            if !inserted {
                merged.push((new_lo, new_hi));
                inserted = true;
            }
            merged.push((lo, hi));
        } else {
            new_lo = new_lo.min(lo);
            new_hi = new_hi.max(hi);
        }
    }
    if !inserted {
        merged.push((new_lo, new_hi));
    }
    *intervals = merged;
}

fn read_line_range(
    arguments: Option<&serde_json::Value>,
    result: &ToolResult,
) -> Option<(usize, usize)> {
    if let (Some(start), Some(end)) = (
        result
            .meta
            .get("start_line")
            .and_then(serde_json::Value::as_u64),
        result
            .meta
            .get("end_line")
            .and_then(serde_json::Value::as_u64),
    ) {
        let start = start as usize;
        let end = end as usize;
        if start >= 1 && end >= start {
            return Some((start, end));
        }
    }
    if let Some((lo, hi, _total)) = crate::tools::fs::read_range(&result.text) {
        if lo >= 1 && hi >= lo {
            return Some((lo, hi));
        }
    }
    let args = arguments?;
    let has_offset = args.get("offset").and_then(serde_json::Value::as_u64);
    let has_limit = args.get("limit").and_then(serde_json::Value::as_u64);
    if has_offset.is_none() && has_limit.is_none() {
        return None;
    }
    let start = has_offset.unwrap_or(1) as usize;
    if start == 0 {
        return None;
    }
    let limit = has_limit
        .unwrap_or(crate::tools::FsTool::default_read_limit() as u64)
        .clamp(1, crate::tools::FsTool::max_read_limit() as u64) as usize;
    let end = start.saturating_add(limit - 1);
    Some((start, end))
}

fn read_result_path(result: &ToolResult) -> Option<String> {
    if let Some(path) = result
        .meta
        .get("path")
        .and_then(serde_json::Value::as_str)
        .and_then(coverage_path_key)
    {
        return Some(path);
    }
    if crate::tools::fs::read_range(&result.text).is_some() {
        return result
            .text
            .lines()
            .next()
            .and_then(|line| line.rsplit_once("  ("))
            .and_then(|(header_path, _)| coverage_path_key(header_path));
    }
    None
}

fn normalize_progress_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(4096));
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn normalized_output_digest(result: &ToolResult) -> [u8; 32] {
    let mut hasher = Sha256::new();
    let trimmed = result.text.trim();
    if !trimmed.is_empty() {
        hasher.update(normalize_progress_text(trimmed).as_bytes());
    } else {
        for field in ["stdout", "stderr", "summary"] {
            if let Some(val) = result
                .meta
                .get(field)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                hasher.update(field.as_bytes());
                hasher.update([0]);
                hasher.update(normalize_progress_text(val).as_bytes());
                hasher.update([0]);
            }
        }
    }
    hasher.finalize().into()
}

/// Only enabled for an explicitly adaptive parent. Track independent evidence,
/// not model prose, changing tool IDs, elapsed time or transport attempts.
#[derive(Default)]
pub(super) struct ProgressWindow {
    last_progress: u32,
    seen: BTreeSet<[u8; 32]>,
    read_coverage: BTreeMap<String, Vec<(usize, usize)>>,
    edit_epoch: u64,
    last_file_hash: BTreeMap<String, String>,
}

impl ProgressWindow {
    pub(super) fn stalled(&self, step: u32) -> bool {
        self.stalled_with_limit(step, super::IDLE_STALL_STEPS)
    }

    pub(super) fn stalled_with_limit(&self, step: u32, limit: u32) -> bool {
        step.saturating_sub(self.last_progress) >= limit
    }

    /// Completed tool results since the last independent piece of evidence.
    /// A large value means the turn is spending steps without learning
    /// anything new; it never triggers a stop by itself.
    pub(super) fn no_effect(&self, step: u32) -> u32 {
        step.saturating_sub(self.last_progress)
    }

    #[cfg(test)]
    pub(super) fn last_progress(&self) -> u32 {
        self.last_progress
    }

    pub(super) fn observe(
        &mut self,
        step: u32,
        fingerprint: &str,
        arguments: &serde_json::Value,
        result: &ToolResult,
    ) {
        // A cache hit serves zero new evidence.
        if result.status == ToolStatus::Cached {
            return;
        }
        // Count only completed observations. Re-reading a changing log with
        // the same arguments or varying a command timeout is not fresh work.
        let path = arguments["path"].as_str().unwrap_or_default();
        let evidence = |body: &str| {
            Sha256::new()
                .chain_update(path.as_bytes())
                .chain_update([0])
                .chain_update(body.as_bytes())
                .finalize()
                .into()
        };
        let digest = if inspection_tool(result).is_some()
            && result.status != ToolStatus::BenignNoMatch
            && !result.text.trim().is_empty()
        {
            // Both the observation and its intent must be new. A new page
            // size serving identical bytes is not a discovery. Never age
            // out the fingerprints of a long cycle within the same turn.
            let fp_digest: [u8; 32] = Sha256::new()
                .chain_update(b"inspect-fp")
                .chain_update(self.edit_epoch.to_le_bytes())
                .chain_update([0])
                .chain_update(fingerprint.as_bytes())
                .finalize()
                .into();
            if !self.seen.insert(fp_digest) {
                return;
            }
            if result.name == "read" {
                let effective_path = result
                    .meta
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(path);
                if let (Some(path_key), Some((start, end))) = (
                    coverage_path_key(effective_path),
                    read_line_range(Some(arguments), result),
                ) {
                    if self.read_coverage.len() < 256 || self.read_coverage.contains_key(&path_key)
                    {
                        let total_lines = end - start + 1;
                        let intervals = self.read_coverage.entry(path_key).or_default();
                        let new_lines = uncovered_lines(intervals, start, end);
                        merge_interval(intervals, start, end);
                        if total_lines >= 5 && new_lines.saturating_mul(5) < total_lines {
                            return;
                        }
                    }
                }
            }
            evidence(&result.text)
        } else if NoProgress::published(result) {
            if let Some(key) = coverage_path_key(path) {
                self.read_coverage.remove(&key);
            }
            let meta_path = result.meta.get("path").and_then(serde_json::Value::as_str);
            if let Some(key) = meta_path.and_then(coverage_path_key) {
                self.read_coverage.remove(&key);
            }
            let Some(hash) = result.meta["content_sha256"]
                .as_str()
                .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            else {
                return;
            };
            let effective_path = meta_path.filter(|s| !s.trim().is_empty()).unwrap_or(path);
            let path_key =
                coverage_path_key(effective_path).unwrap_or_else(|| effective_path.to_owned());
            if self
                .last_file_hash
                .get(&path_key)
                .is_some_and(|prev| prev == hash)
            {
                // Ignore truly identical consecutive no-op writes on the same file.
                return;
            }
            self.last_file_hash
                .insert(path_key.clone(), hash.to_owned());
            self.edit_epoch = self.edit_epoch.saturating_add(1);
            Sha256::new()
                .chain_update(b"write")
                .chain_update(self.edit_epoch.to_le_bytes())
                .chain_update([0])
                .chain_update(path_key.as_bytes())
                .chain_update([0])
                .chain_update(hash.as_bytes())
                .finalize()
                .into()
        } else if result.name == "exec"
            && result.executed
            && result.meta["idempotent_replay"] != true
            && matches!(result.status, ToolStatus::Succeeded | ToolStatus::Failed)
            && result.meta["timed_out"] != true
            && result.meta["cancelled"] != true
        {
            let verified = kepik_types::command::FileChecks::from_meta(&result.meta)
                == kepik_types::command::FileChecks::Confirmed;
            if verified {
                self.read_coverage.clear();
                self.last_file_hash.clear();
                self.edit_epoch = self.edit_epoch.saturating_add(1);
            }
            let Some(cmd) = arguments["cmd"].as_str() else {
                if verified {
                    let digest: [u8; 32] = Sha256::new()
                        .chain_update(b"exec-confirmed")
                        .chain_update(self.edit_epoch.to_le_bytes())
                        .finalize()
                        .into();
                    if self.seen.insert(digest) {
                        self.last_progress = step.saturating_add(1);
                    }
                }
                return;
            };
            let normalized_cmd = normalize_progress_text(cmd);
            let output_digest = normalized_output_digest(result);
            let mut hasher = Sha256::new();
            hasher.update(b"exec");
            hasher.update(self.edit_epoch.to_le_bytes());
            hasher.update([0]);
            hasher.update(normalized_cmd.as_bytes());
            hasher.update([0]);
            match result.meta["exit_code"].as_i64() {
                Some(code) => {
                    hasher.update([1]);
                    hasher.update(code.to_le_bytes());
                }
                None => hasher.update([0]),
            }
            hasher.update([0]);
            hasher.update(output_digest);
            hasher.finalize().into()
        } else if (matches!(
            result.name.as_str(),
            "mcp_call" | "web" | "spawn" | "update_plan"
        ) || brings_reports(result))
            && result.executed
            && result.status == ToolStatus::Succeeded
            && result.meta["idempotent_replay"] != true
            && result.meta["timed_out"] != true
            && result.meta["cancelled"] != true
        {
            let output_digest = normalized_output_digest(result);
            Sha256::new()
                .chain_update(b"tool")
                .chain_update([0])
                .chain_update(result.name.as_bytes())
                .chain_update([0])
                .chain_update(fingerprint.as_bytes())
                .chain_update([0])
                .chain_update(output_digest)
                .finalize()
                .into()
        } else {
            return;
        };
        if self.seen.insert(digest) {
            self.last_progress = step.saturating_add(1);
        }
    }
}

/// Waiting alone is no progress. A report it returns is new evidence.
fn brings_reports(result: &ToolResult) -> bool {
    result.name == "wait_agent"
        && serde_json::from_str::<serde_json::Value>(&result.text).is_ok_and(|value| {
            value["reports"]
                .as_array()
                .is_some_and(|reports| !reports.is_empty())
        })
}

fn inspection_tool(result: &ToolResult) -> Option<&'static str> {
    let tool = match result.name.as_str() {
        "read" => "read",
        "list_dir" => "list_dir",
        "glob" => "glob",
        "grep" => "grep",
        "mcp_search" => "mcp_search",
        _ => return None,
    };
    let observed = match tool {
        "mcp_search" => result.executed && result.status == ToolStatus::Succeeded,
        "read" => {
            (result.executed
                && matches!(
                    result.status,
                    ToolStatus::Succeeded | ToolStatus::BenignNoMatch
                ))
                || result.status == ToolStatus::Slate
        }
        _ => {
            result.executed
                && matches!(
                    result.status,
                    ToolStatus::Succeeded | ToolStatus::BenignNoMatch
                )
        }
    };
    (observed
        && result.error_kind.is_none()
        && result.meta["truncated"] != true
        && result.meta["output_truncated"] != true
        && result.meta["cancelled"] != true
        && result.meta["timed_out"] != true
        && result.meta["idempotent_replay"] != true
        && result.meta["redacted_view"] != true
        && result.meta["redacted"].is_null())
    .then_some(tool)
}

fn plan_is_completed(plan: &PlanSnapshot) -> bool {
    !plan.items.is_empty()
        && plan
            .items
            .iter()
            .all(|item| item.status == PlanStepStatus::Done)
}

/// Mask the parts of a canonical argument fingerprint that change on every
/// probe without changing the investigation: digit runs (timestamps, offsets,
/// counts, ports) and whitespace runs. Everything else stays byte-exact.
fn near_key(fingerprint: &str) -> String {
    let mut out = String::with_capacity(fingerprint.len());
    let mut last_space = false;
    let mut last_digit = false;
    for ch in fingerprint.chars() {
        if ch.is_ascii_digit() {
            if !last_digit {
                out.push('#');
            }
            last_digit = true;
            last_space = false;
        } else if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
            last_digit = false;
        } else {
            out.push(ch.to_ascii_lowercase());
            last_space = false;
            last_digit = false;
        }
    }
    out
}

/// Keep provenance until assembly decides which tool bodies are still visible.
#[derive(Default)]
struct HeldReads {
    calls: Vec<(String, usize, usize)>,
    lines: Vec<(usize, usize)>,
}

impl HeldReads {
    fn rebuild(&mut self) {
        self.lines.clear();
        for &(_, start, end) in &self.calls {
            merge_interval(&mut self.lines, start, end);
        }
    }
}

/// Tracks effect fingerprints across the iterations of one turn.
#[derive(Default)]
pub(crate) struct NoProgress {
    seen: BTreeMap<String, u32>,
    /// Near-duplicate effect fingerprints: volatile digits and whitespace are
    /// masked so a probe that only changes a timestamp or a log window still
    /// counts as the same investigation.
    near: BTreeMap<String, Frequency>,
    commands: BTreeMap<String, CommandAttempts>,
    consecutive_replan_blocks: usize,
    inspections: BTreeMap<String, Inspection>,
    read_coverage: BTreeMap<String, HeldReads>,
    redundant_reads: BTreeMap<String, usize>,
    redundant_read_batch: BTreeMap<String, u32>,
    command_history: BTreeMap<[u8; 32], Frequency>,
    mutations: BTreeMap<String, MutationHistory>,
    batch: u32,
    silent_batches: u32,
    plan_items: Vec<PlanStep>,
    plan_since: u32,
    prior_plan_steps: u32,
    plan_completed: bool,
    steps_since_plan_complete: usize,
    batches_without_effect: usize,
    batch_had_effect: bool,
    batch_had_exploration: bool,
    command_batches: u32,
    command_seen: bool,
    batch_failed: bool,
    recovery: Option<&'static str>,
    failed_batches: u32,
    error_signatures: BTreeMap<String, usize>,
    batch_error_signatures: BTreeSet<String>,
    last_repeated_error: Option<(String, usize)>,
    edited_since_error: bool,
}

struct Inspection {
    prior_receipt: Option<u64>,
    tool: &'static str,
    digest: [u8; 32],
    frequency: Frequency,
}

#[derive(Default)]
struct MutationHistory {
    edits_since_check: Frequency,
    // Newest first. Only the last publication in a batch survives.
    recent: [Option<u64>; 4],
}

impl MutationHistory {
    fn reversed(&self) -> bool {
        let [Some(now), Some(previous), ..] = self.recent else {
            return false;
        };
        now != previous && self.recent[2..].contains(&Some(now))
    }
}

#[derive(Default)]
struct Frequency {
    last_batch: u32,
    count: u32,
}

impl Frequency {
    fn record(&mut self, batch: u32) {
        // Siblings were decided before seeing any result.
        if self.count == 0 || self.last_batch != batch {
            self.last_batch = batch;
            self.count = self.count.saturating_add(1);
        }
    }

    fn due(&self, batch: u32) -> bool {
        // Third occurrence, then only when the count doubles.
        let first = REPEAT_TOLERANCE + 1;
        self.last_batch == batch
            && self.count.is_multiple_of(first)
            && (self.count / first).is_power_of_two()
    }
}

#[derive(Default)]
struct CommandAttempts {
    count: u32,
    last_receipt: Option<String>,
}

/// Evidence for a blocked request, including requests that never ran.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Repeat {
    /// The repeated `tool + canonical arguments` fingerprint.
    pub fingerprint: String,
    /// The tool name, for the human-readable reason.
    pub tool: String,
    /// How many times this exact effect was requested, including this one.
    pub repeats: u32,
    /// True when the fingerprint matched only after masking volatile digits
    /// and whitespace. The caller words the reason differently.
    pub near: bool,
}

impl NoProgress {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// A successful workspace edit can change the inputs to any command.
    /// Do not clear the write loop guard or let a command clear its own count.
    pub(crate) fn after_result(&mut self, fingerprint: &str, result: &ToolResult) {
        // Use receipt status only. Output may be localized, untrusted or absent.
        let failure = CommandFailure::from_result(result);
        self.batch_failed |= failure.is_some()
            || matches!(
                result.status,
                ToolStatus::Failed | ToolStatus::Rejected | ToolStatus::Denied
            );
        // One bounded, receipt-derived next step. A later successful reader
        // does not resolve a failed command. Never promote tool text to policy.
        if self.recovery.is_none() && result.meta["idempotent_replay"] != true {
            self.recovery = match failure {
                Some(CommandFailure::Deadline | CommandFailure::UnknownEffects) =>
                    Some("The command may have had partial effects. Inspect the target before deciding whether any work remains. Do not replay an uncertain change."),
                Some(CommandFailure::Exited) if result.meta["console_silent"] == true =>
                    Some("The failed command supplied no console diagnostic. Use any observed output files or isolate the missing prerequisite with a separate read-only check in the same environment. Do not infer the cause from an exit number."),
                _ if result.status == ToolStatus::Failed && result.meta["input_missing"] == true =>
                    Some("An input was missing. Check its parent directory or the producer's file observations before requesting it again. A sandbox path may differ from a host path."),
                _ => None,
            };
        }
        if result.name == "exec" {
            if let Some(command) = self.commands.get_mut(fingerprint) {
                command.last_receipt.clone_from(&result.receipt_id);
            }
        }
        let mut had_effect = false;
        if Self::published(result) {
            self.commands.clear();
            self.near.clear();
            self.seen.retain(|k, _| k == fingerprint);
            self.reset_command_advice();
            had_effect = true;
        }
        // Exit zero alone does not establish a file change. Track batches,
        // not shell syntax or intent. This is advisory even for long builds.
        if result.name == "exec" && result.executed {
            if kepik_types::command::FileChecks::from_meta(&result.meta)
                == kepik_types::command::FileChecks::Confirmed
            {
                self.seen.retain(|k, _| k == fingerprint);
                self.reset_command_advice();
                had_effect = true;
            } else {
                self.command_seen = true;
            }
        }
        // A newer non-inspection action or workspace mutation succeeding clears
        // same-batch throwaway command failure flags so we don't keep nagging
        // about an already-recovered probe.
        if had_effect
            || (inspection_tool(result).is_none()
                && result.executed
                && result.status == ToolStatus::Succeeded
                && failure.is_none()
                && result.meta["idempotent_replay"] != true)
        {
            self.batch_failed = false;
            self.recovery = None;
        }
        if had_effect
            || (result.executed
                && result.status == ToolStatus::Succeeded
                && result.meta["idempotent_replay"] != true)
        {
            self.consecutive_replan_blocks = 0;
        }
        if had_effect {
            self.batch_had_effect = true;
        }
        let repeat_owned = self.record_inspection(fingerprint, result);
        if !had_effect && !repeat_owned {
            self.batch_had_exploration = true;
        }
        self.record_redundant_read(result);
    }

    fn record_inspection(&mut self, fingerprint: &str, result: &ToolResult) -> bool {
        if result.name == "read" && result.status == ToolStatus::Cached {
            // Preserve a pre-resume inspection link so resuming onto an
            // unchanged cached file still reports the pre-resume receipt.
            if let Some(item) = self
                .inspections
                .get_mut(fingerprint)
                .filter(|item| item.prior_receipt.is_some())
            {
                item.frequency.record(self.batch);
                return item.frequency.count > REPEAT_TOLERANCE;
            }
            return false;
        }
        let Some(tool) = inspection_tool(result) else {
            self.inspections.remove(fingerprint);
            return false;
        };
        let digest: [u8; 32] = Sha256::digest(result.text.as_bytes()).into();
        let item = self
            .inspections
            .entry(fingerprint.to_owned())
            .or_insert_with(|| Inspection {
                prior_receipt: None,
                tool,
                digest,
                frequency: Frequency::default(),
            });
        if item.digest != digest {
            item.prior_receipt = None;
            item.digest = digest;
            item.frequency = Frequency::default();
        }
        item.frequency.record(self.batch);
        item.frequency.count > REPEAT_TOLERANCE
    }

    pub(super) fn evict_call_ids(&mut self, evicted: &BTreeSet<String>) {
        if evicted.is_empty() {
            return;
        }
        self.read_coverage.retain(|path, reads| {
            let before = reads.calls.len();
            reads.calls.retain(|(id, _, _)| !evicted.contains(id));
            if before != reads.calls.len() {
                reads.rebuild();
                self.redundant_reads.remove(path);
                self.redundant_read_batch.remove(path);
            }
            !reads.calls.is_empty()
        });
    }

    fn record_redundant_read(&mut self, result: &ToolResult) {
        if result.name != "read" || result.meta["idempotent_replay"] == true {
            return;
        }
        if result.status == ToolStatus::Cached {
            let path_key = read_result_path(result).unwrap_or_else(|| "this file".to_owned());
            self.bump_redundant_read(path_key);
            return;
        }
        if inspection_tool(result) != Some("read") {
            return;
        }
        let Some(path_key) = read_result_path(result) else {
            return;
        };
        let Some((start, end)) = read_line_range(None, result) else {
            return;
        };
        if self.read_coverage.len() >= 128 && !self.read_coverage.contains_key(&path_key) {
            return;
        }
        let total_lines = end - start + 1;
        let reads = self.read_coverage.entry(path_key.clone()).or_default();
        if reads.calls.len() >= 256 {
            reads.calls.drain(..128);
            reads.rebuild();
        }
        let new_lines = uncovered_lines(&reads.lines, start, end);
        reads.calls.push((result.call_id.clone(), start, end));
        merge_interval(&mut reads.lines, start, end);
        if total_lines >= 5 && new_lines.saturating_mul(5) < total_lines {
            self.bump_redundant_read(path_key);
        }
    }

    fn bump_redundant_read(&mut self, path_key: String) {
        if self.redundant_reads.len() >= 128 && !self.redundant_reads.contains_key(&path_key) {
            return;
        }
        if self.redundant_read_batch.get(&path_key) == Some(&self.batch) {
            return;
        }
        self.redundant_read_batch
            .insert(path_key.clone(), self.batch);
        let count = self.redundant_reads.entry(path_key).or_default();
        *count = count.saturating_add(1);
    }

    /// The same command may legitimately run after an edit or with another
    /// timeout. Count actual runs across edits for advice only. Keep neither
    /// the command nor its output, and never conflate the results.
    pub(crate) fn record_command(&mut self, command: &str, result: &ToolResult) {
        if result.name == "exec" && result.executed && result.meta["idempotent_replay"] != true {
            // Even failing tests provide feedback. This resets advice only
            // and cannot establish that the work passed verification.
            if !self.mutations.is_empty()
                && matches!(result.status, ToolStatus::Succeeded | ToolStatus::Failed)
                && result.meta["exit_code"].as_i64().is_some()
                && result.meta["timed_out"] != true
                && result.meta["cancelled"] != true
                && is_test_cmd(command)
                && is_direct_test_command(command)
                && exit_status_is_authoritative(command)
            {
                self.record_verification_check();
            }
            let exit_code = result.meta["exit_code"].as_i64();
            let pure_read = is_pure_source_read_command(command);
            let signature = if exit_code == Some(0) && pure_read {
                None
            } else {
                extract_exec_error_signature(&result.text, exit_code)
            };
            if let Some(sig) = signature {
                self.batch_error_signatures.insert(sig);
                self.edited_since_error = false;
            } else if exit_code == Some(0)
                && result.status == ToolStatus::Succeeded
                && !pure_read
                && self.edited_since_error
            {
                self.error_signatures.clear();
                self.batch_error_signatures.clear();
                self.last_repeated_error = None;
                self.edited_since_error = false;
            }
            self.command_history
                .entry(Sha256::digest(command.as_bytes()).into())
                .or_default()
                .record(self.batch);
        }
    }

    fn published(result: &ToolResult) -> bool {
        matches!(result.name.as_str(), "write" | "edit")
            && result.executed
            && result.status == ToolStatus::Succeeded
            && result.error_kind.is_none()
            && result.meta["idempotent_replay"] != true
    }

    pub(crate) fn record_publication(&mut self, path: &str, result: &ToolResult) {
        if Self::published(result) {
            if let Some(key) = coverage_path_key(path) {
                self.read_coverage.remove(&key);
                self.redundant_reads.remove(&key);
                self.redundant_read_batch.remove(&key);
            }
            if let Some(key) = result
                .meta
                .get("path")
                .and_then(serde_json::Value::as_str)
                .and_then(coverage_path_key)
            {
                self.read_coverage.remove(&key);
                self.redundant_reads.remove(&key);
                self.redundant_read_batch.remove(&key);
            }
            let hash = result.meta["content_sha256"]
                .as_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|s| u64::from_str_radix(&s[..16], 16).ok());
            self.record_mutation(path, hash);
        }
    }

    pub(crate) fn record_mutation(&mut self, path: &str, content_hash: Option<u64>) {
        let Some(path) = crate::quality::craft::advisory_path(path) else {
            return;
        };
        self.read_coverage.remove(&path);
        self.redundant_reads.remove(&path);
        self.redundant_read_batch.remove(&path);
        self.batch_had_effect = true;
        self.batches_without_effect = 0;
        self.steps_since_plan_complete = 0;
        // Bound both retained state and the scan at the end of each batch.
        if self.mutations.len() >= 128 && !self.mutations.contains_key(&path) {
            return;
        }
        let history = self.mutations.entry(path).or_default();
        let edits = &mut history.edits_since_check;
        if edits.count == 0 || edits.last_batch != self.batch {
            history.recent.rotate_right(1);
        }
        edits.record(self.batch);
        history.recent[0] = content_hash;
    }

    pub(crate) fn record_verification_check(&mut self) {
        // Retain only the checked baseline to recognize A -> B -> A.
        for history in self.mutations.values_mut() {
            history.edits_since_check = Frequency::default();
            history.recent[1..].fill(None);
        }
    }

    /// A new instruction can legitimately ask for a recheck. Keep the
    /// separate, turn-wide protections against repeated effects intact.
    pub(crate) fn reset_advice(&mut self) {
        // A steering nudge retires the guidance, never the plan under
        // observation: clearing `plan_items` here let any "continue" message
        // silently restart the stale-plan clock.
        self.prior_plan_steps = 0;
        self.silent_batches = 0;
        self.batch_failed = false;
        self.recovery = None;
        self.failed_batches = 0;
        self.batch_had_effect = false;
        self.batch_had_exploration = false;
        self.command_history.clear();
        self.mutations.clear();
        self.error_signatures.clear();
        self.batch_error_signatures.clear();
        self.last_repeated_error = None;
        self.edited_since_error = false;
        self.reset_command_advice();
    }

    /// Rebuild advisory history only. Never import effect permissions, an
    /// outstanding action or the previous turn's hard dispatch counters.
    pub(crate) fn resume_observations<'a>(
        &mut self,
        history: &'a [crate::journal::JournalEvent],
        mut previous: &'a str,
        hint: &mut String,
    ) {
        // Bound both the backwards scan and the number of bodies hashed.
        // An intervening user instruction or broken link ends the chain.
        let mut start = history.len();
        let mut receipts = 0;
        for (index, row) in history.iter().enumerate().rev().take(2048) {
            match row.kind() {
                Some("user") => break,
                Some("turn_start") => {
                    if row.get("turn_id").and_then(serde_json::Value::as_str) != Some(previous) {
                        return;
                    }
                    let Some(parent) = row
                        .get("continued_from_turn")
                        .and_then(serde_json::Value::as_str)
                    else {
                        break;
                    };
                    previous = parent;
                }
                Some("tool_result") => {
                    receipts += 1;
                    if receipts > 128 {
                        break;
                    }
                }
                _ => {}
            }
            start = index;
        }

        let mut recent = std::collections::VecDeque::with_capacity(4);
        for row in &history[start..] {
            if row.kind() == Some("provider_done") {
                self.batch += 1;
            }
            if row.kind() != Some("tool_result") {
                continue;
            }
            let Some(n) = row.n() else { continue };
            let Some(index) = row
                .get("action_id")
                .and_then(serde_json::Value::as_str)
                .and_then(|id| id.strip_prefix("ev:"))
                .and_then(|id| id.parse::<usize>().ok())
            else {
                continue;
            };
            let Some(action) = history.get(index) else {
                continue;
            };
            if index < start
                || index as u64 >= n
                || action.n() != Some(index as u64)
                || action.kind() != Some("action")
                || action.get("call_id") != row.get("call_id")
                || action.get("tool") != row.get("tool")
            {
                continue;
            }
            let Some(key) = action.get("args_hash").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let Ok(result) = serde_json::from_value::<ToolResult>(row.to_value()) else {
                continue;
            };
            // Only trusted vocabulary and journal sequence numbers may
            // appear in this short reminder. Bodies stay in the journal.
            let category = match result.name.as_str() {
                "read" | "list_dir" | "glob" | "grep" | "mcp_search" => {
                    self.record_inspection(key, &result);
                    if let Some(item) = self.inspections.get_mut(key) {
                        item.prior_receipt = Some(n);
                    } else {
                        continue;
                    }
                    "inspection"
                }
                "exec" if result.executed && result.meta["idempotent_replay"] != true => {
                    if let Some(cmd) = action.get("arguments").and_then(|a| a["cmd"].as_str()) {
                        self.record_command(cmd, &result);
                    }
                    if kepik_types::command::FileChecks::from_meta(&result.meta)
                        == kepik_types::command::FileChecks::Confirmed
                    {
                        self.reset_command_advice();
                    }
                    match result.status {
                        ToolStatus::Succeeded => "command completed",
                        ToolStatus::Failed => "command failed",
                        _ => "check command outcome",
                    }
                }
                _ if Self::published(&result) => {
                    self.reset_command_advice();
                    "file change"
                }
                _ => continue,
            };
            if recent.len() == 4 {
                recent.pop_front();
            }
            recent.push_back((n, category));
        }
        if !recent.is_empty() {
            self.batch += 1;
            hint.push_str(" Recent receipts (historical only):");
            for (n, category) in recent {
                hint.push_str(&format!(" ev:{n} {category}."));
            }
        }
        // Never import the previous turn's hard error-stall counters.
        self.batch_error_signatures.clear();
        self.edited_since_error = false;
    }

    /// Replay only the linked objective. Only completed provider replies count,
    /// so interrupted attempts and transport retries cannot age the plan.
    pub(crate) fn resume_plan<'a>(
        &mut self,
        plan: &PlanSnapshot,
        history: &'a [crate::journal::JournalEvent],
        mut previous: &'a str,
    ) {
        if plan.items.is_empty() {
            return;
        }
        let mut steps = 0u32;
        let mut latest = None;
        let mut since_update = None;
        for row in history.iter().rev() {
            match row.kind() {
                Some("user") => break,
                Some("turn_start") => {
                    if row.get("turn_id").and_then(serde_json::Value::as_str) != Some(previous) {
                        return;
                    }
                    let Some(parent) = row
                        .get("continued_from_turn")
                        .and_then(serde_json::Value::as_str)
                    else {
                        break;
                    };
                    previous = parent;
                }
                Some("provider_done") => steps = steps.saturating_add(1),
                Some("todo") => {
                    let items = row.get("items");
                    if latest.is_some() && items != latest {
                        break;
                    }
                    latest = items;
                    since_update = Some(steps);
                }
                _ => {}
            }
        }
        self.plan_items.clone_from(&plan.items);
        self.prior_plan_steps = since_update.unwrap_or(steps);
        self.plan_completed = plan_is_completed(plan);
        self.steps_since_plan_complete = 0;
    }

    /// Count logical steps, not HTTP attempts. Reposting the same checklist
    /// doesn't establish progress, and a long inspection isn't a failure.
    pub(crate) fn plan_age(&mut self, plan: &PlanSnapshot, step: u32) -> u32 {
        if self.plan_items != plan.items {
            self.plan_items.clone_from(&plan.items);
            self.plan_since = step;
            self.prior_plan_steps = 0;
            self.plan_completed = plan_is_completed(plan);
            self.steps_since_plan_complete = 0;
        }
        if plan.items.iter().any(|item| {
            matches!(
                item.status,
                PlanStepStatus::Active | PlanStepStatus::Pending
            )
        }) {
            step.saturating_sub(self.plan_since)
                .saturating_add(self.prior_plan_steps)
        } else {
            0
        }
    }

    /// Count batches, not parallel siblings. This is a soft checkpoint, never
    /// evidence of a stall. Fresh results still extend the adaptive window.
    /// The steps differ from the silence and command reminders (4, 8, 16), so
    /// one request never carries two of them.
    pub(super) fn synthesis_hint(&self) -> Option<String> {
        let n = self.batches_without_effect.saturating_add(1);
        if !matches!(n, 10 | 20)
            || self.plan_completed
            || self.batch_failed
            || !self.batch_had_exploration
            || self.batch_had_effect
        {
            return None;
        }
        Some(format!(
            "After {n} exploratory batches, reconcile earlier findings with the latest instructions. Reuse verified values, check only missing or conflicting evidence at its source, and carry each supported conclusion into the requested result."
        ))
    }

    fn reset_command_advice(&mut self) {
        self.inspections.clear();
        self.read_coverage.clear();
        self.redundant_reads.clear();
        self.redundant_read_batch.clear();
        self.command_batches = 0;
        self.command_seen = false;
        self.steps_since_plan_complete = 0;
        self.batches_without_effect = 0;
        self.consecutive_replan_blocks = 0;
        // Workspace mutations start a fresh edit cycle: clear consecutive
        // no-edit error counters so iterative edit-compile debugging never
        // accumulates across separate fixes.
        self.error_signatures.clear();
        self.batch_error_signatures.clear();
        self.last_repeated_error = None;
        self.edited_since_error = false;
    }

    /// Return `Some((sig, count))` when any normalized `exec` error signature
    /// has recurred across 10 or more consecutive batches with zero edits in between.
    pub(crate) fn repeated_error_stall(&self) -> Option<(String, usize)> {
        if let Some((sig, count)) = &self.last_repeated_error {
            if *count >= 10 && self.error_signatures.get(sig).copied().unwrap_or(0) >= 10 {
                return Some((sig.clone(), *count));
            }
        }
        self.error_signatures
            .iter()
            .filter(|(_, count)| **count >= 10)
            .max_by_key(|(_, count)| **count)
            .map(|(sig, count)| (sig.clone(), *count))
    }

    /// Hints last for one prepared request (including transport retries).
    /// Never quote a file, arguments, or provider text into instructions.
    pub(crate) fn finish_batch(&mut self, visible_text: bool) -> Option<String> {
        self.silent_batches = if visible_text {
            0
        } else {
            self.silent_batches.saturating_add(1)
        };
        // Retire cold advice, never the independent effect guard.
        if self.batch.is_multiple_of(128) {
            let recent = self.batch.saturating_sub(128);
            self.inspections
                .retain(|_, item| item.frequency.last_batch >= recent);
            self.command_history
                .retain(|_, item| item.last_batch >= recent);
            self.redundant_read_batch.retain(|_, last| *last >= recent);
            self.redundant_reads
                .retain(|path, _| self.redundant_read_batch.contains_key(path));
        }
        let repeated = self
            .inspections
            .values_mut()
            .filter(|item| {
                item.frequency.due(self.batch)
                    || (item.frequency.last_batch == self.batch && item.prior_receipt.is_some())
            })
            .max_by_key(|item| item.frequency.count);
        let runs = self
            .command_history
            .values()
            .filter(|item| item.due(self.batch))
            .map(|item| item.count)
            .max();
        let edits = self
            .mutations
            .iter()
            .filter(|(_, history)| {
                let freq = &history.edits_since_check;
                freq.due(self.batch)
                    || (freq.last_batch == self.batch && freq.count >= 2 && history.reversed())
            })
            .max_by_key(|(_, history)| history.edits_since_check.count);
        let redundant = self
            .redundant_reads
            .iter()
            .filter(|(path, count)| {
                **count >= 2
                    && (**count).is_multiple_of(2)
                    && self.redundant_read_batch.get(*path) == Some(&self.batch)
            })
            .max_by_key(|(_, count)| **count)
            .map(|(path, count)| (path.clone(), *count));
        let mut batch_repeated_error: Option<(String, usize)> = None;
        for sig in std::mem::take(&mut self.batch_error_signatures) {
            if self.error_signatures.len() >= 128 && !self.error_signatures.contains_key(&sig) {
                continue;
            }
            let count = self.error_signatures.entry(sig.clone()).or_default();
            *count = count.saturating_add(1);
            let total = *count;
            if total >= 2
                && batch_repeated_error
                    .as_ref()
                    .is_none_or(|(_, best)| total > *best)
            {
                batch_repeated_error = Some((sig, total));
            }
        }
        if let Some(repeated_err) = &batch_repeated_error {
            self.last_repeated_error = Some(repeated_err.clone());
        }
        let error_advisory = batch_repeated_error
            .as_ref()
            .filter(|(_, count)| matches!(*count, 2 | 4 | 6));
        self.batch = self.batch.saturating_add(1);
        let mut hint = String::new();
        if let Some((sig, count)) = error_advisory {
            hint = match *count {
                2 => format!(
                    "Diagnostic nudge: '{sig}' occurred {count} consecutive times with no file edits. Inspect the failing root cause rather than retrying the same command."
                ),
                4 => format!(
                    "Strategy Pivot Directive: '{sig}' occurred {count} consecutive times with no file edits. Record what failed as a ruled_out note in update_plan, read the primary source/logs, and switch to a genuinely different hypothesis."
                ),
                _ => format!(
                    "Reset / Alternative Path Directive: this approach has hit '{sig}' {count} times with no edits; either switch to a fundamentally different method or explain the external blocker clearly."
                ),
            };
        } else if let Some(item) = repeated {
            hint = format!(
                "{} identical {} outputs for the same arguments in separate batches. Reuse visible evidence if still relevant. Choose a different check or report the concrete blocker.",
                item.frequency.count, item.tool
            );
            if let Some(n) = item.prior_receipt.take() {
                hint.push_str(&format!(
                    " This matches the observation before resuming (ev:{n})."
                ));
            }
        } else if let Some(count) = runs {
            hint = format!("The same command ran in {count} batches. Compare the observations. Repeat only if a relevant input changed or a fresh check is needed.");
        }
        if let Some((path, history)) = edits {
            if !hint.is_empty() {
                hint.push(' ');
            }
            let count = history.edits_since_check.count;
            let reason = if history.reversed() {
                "Reverted edit"
            } else {
                "Repeated edits"
            };
            hint.push_str(&format!("{reason}: {count} edit batches for \"{path}\" since the last check or turn start. Stop guessing, inspect the root cause and run a verification check if available."));
        }
        // A long, productive investigation may also be silent. Ask for
        // visible evidence at widening intervals without interrupting it.
        if self.silent_batches >= 4 && self.silent_batches.is_power_of_two() {
            if !hint.is_empty() {
                hint.push(' ');
            }
            hint.push_str("Share a useful new finding in one plain sentence unless the user asked for silence. Otherwise continue without visible text.");
        }
        if std::mem::take(&mut self.command_seen) {
            self.command_batches = self.command_batches.saturating_add(1);
            if self.command_batches >= 8 && self.command_batches.is_power_of_two() {
                if !hint.is_empty() {
                    hint.push(' ');
                }
                hint.push_str("Several command batches without a confirmed file change. Commands may still have had effects. Reuse earlier results, check the original goal and remaining work. If a change was requested and justified, make and verify a focused change. Otherwise answer from evidence or name the missing fact. Avoid broad dumps and repeated promises.");
            }
        }
        self.failed_batches = if std::mem::take(&mut self.batch_failed) {
            self.failed_batches.saturating_add(1)
        } else {
            0
        };
        // Space out reminders on a failing sequence, even across tools.
        if let Some(step) = self
            .recovery
            .take()
            .filter(|_| self.failed_batches.is_power_of_two())
        {
            if !hint.is_empty() {
                hint.push(' ');
            }
            hint.push_str(step);
        } else if error_advisory.is_none()
            && self.failed_batches >= 2
            && self.failed_batches.is_power_of_two()
        {
            if !hint.is_empty() {
                hint.push(' ');
            }
            hint.push_str("Consecutive batches failed or were refused. Stop stacking workarounds or speculative patches: inspect primary evidence (files, logs, or docs/web via MCP if available) to diagnose the root cause, verify partial effects, and change strategy. Respect permission limits; if no supported path remains, report the blocker.");
        }
        if let Some((path, count)) = redundant.filter(|_| hint.is_empty()) {
            let display = crate::quality::craft::advisory_path(&path)
                .unwrap_or_else(|| "this file".to_owned());
            hint = format!(
                "You requested overlapping lines of {display} {count} times. Reuse any visible lines and read only what is missing."
            );
        }
        let batch_had_effect = std::mem::take(&mut self.batch_had_effect);
        let batch_had_exploration = std::mem::take(&mut self.batch_had_exploration);
        if batch_had_effect {
            self.steps_since_plan_complete = 0;
            self.batches_without_effect = 0;
        } else {
            if self.plan_completed {
                self.steps_since_plan_complete = self.steps_since_plan_complete.saturating_add(1);
            }
            if batch_had_exploration {
                self.batches_without_effect = self.batches_without_effect.saturating_add(1);
            }
        }
        if hint.is_empty()
            && self.plan_completed
            && self.steps_since_plan_complete >= 8
            && self.steps_since_plan_complete.is_multiple_of(8)
        {
            hint = format!(
                "All plan steps are already done, yet {} more exploration batches ran without edits. Answer the user directly now, or call update_plan if new work is genuinely needed.",
                self.steps_since_plan_complete
            );
        }
        if hint.is_empty()
            && self.batches_without_effect >= 24
            && self.batches_without_effect.is_multiple_of(8)
        {
            hint = format!(
                "You have run {} exploratory batches without concluding or making changes. Synthesize your verified findings and answer the user directly unless one specific missing fact is strictly required.",
                self.batches_without_effect
            );
        }
        (!hint.is_empty()).then_some(hint)
    }

    /// Count only calls that reach their dispatch boundary. Earlier siblings
    /// can change the workspace or invalidate the remainder of the batch.
    pub(crate) fn observe(&mut self, tool: &str, fingerprint: &str) -> Option<Repeat> {
        if !EFFECTFUL.contains(&tool) {
            return None;
        }
        let count = if tool == "exec" {
            &mut self
                .commands
                .entry(fingerprint.to_owned())
                .or_default()
                .count
        } else {
            self.seen.entry(fingerprint.to_owned()).or_default()
        };
        *count += 1;
        (*count > REPEAT_TOLERANCE).then(|| Repeat {
            fingerprint: fingerprint.to_owned(),
            tool: tool.to_owned(),
            repeats: *count,
            near: false,
        })
    }

    /// Count near-duplicates separately from exact repeats. A probe that only
    /// changes a timestamp, a counter or whitespace is the same investigation:
    /// the exact guard never sees it, so this one carries the loop signal.
    /// Only `exec` is masked; file bodies must stay byte-exact.
    pub(crate) fn observe_near(&mut self, tool: &str, fingerprint: &str) -> Option<Repeat> {
        if tool != "exec" {
            return None;
        }
        let key = near_key(fingerprint);
        let frequency = self.near.entry(key).or_default();
        frequency.record(self.batch);
        (frequency.count > NEAR_TOLERANCE).then(|| Repeat {
            fingerprint: fingerprint.to_owned(),
            tool: tool.to_owned(),
            repeats: frequency.count,
            near: true,
        })
    }

    /// Allow `exec` loops to recover with a replan hint up to
    /// `MAX_CONSECUTIVE_REPLAN_BLOCKS` consecutive blocked repeats;
    /// `consecutive_replan_blocks` resets on any successful tool call or edit.
    pub(crate) fn take_replan_hint(&mut self, repeat: &Repeat) -> Option<String> {
        if repeat.tool != "exec" {
            return None;
        }
        if self.consecutive_replan_blocks >= MAX_CONSECUTIVE_REPLAN_BLOCKS {
            return None;
        }
        self.consecutive_replan_blocks = self.consecutive_replan_blocks.saturating_add(1);
        if repeat.near {
            return Some(
                "Near-identical probes are not new evidence. Reuse the previous result or change strategy."
                    .into(),
            );
        }
        let previous = self
            .commands
            .get(&repeat.fingerprint)
            .and_then(|command| command.last_receipt.as_deref())
            .unwrap_or("the previous result");
        Some(format!(
            "Repeated exec blocked. Use {previous} or take a different step."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::model::TOOL_RESULT_PROTOCOL;
    use serde_json::json;

    fn observation(tool: &str, body: &str) -> ToolResult {
        serde_json::from_value(json!({
            "protocol": TOOL_RESULT_PROTOCOL, "call_id":"c", "tool":tool,
            "status":"succeeded", "executed":true, "text":body, "meta":{}
        }))
        .unwrap()
    }

    #[test]
    fn the_pressure_gauge_counts_results_since_the_last_new_evidence() {
        let mut window = ProgressWindow::default();
        // A fresh observation of new bytes is evidence: the gauge restarts.
        window.observe(
            0,
            "read-a",
            &json!({"path":"a"}),
            &observation("read", "first"),
        );
        assert_eq!(window.no_effect(0), 0);
        assert_eq!(window.last_progress(), 1);
        // Re-reading the same bytes is not evidence, however the step advances.
        window.observe(
            1,
            "read-a",
            &json!({"path":"a","limit":2}),
            &observation("read", "first"),
        );
        assert_eq!(window.no_effect(5), 4);
        // A published file change is evidence again.
        let mut change = observation("write", "published");
        change.meta = json!({"content_sha256":"b".repeat(64)});
        window.observe(6, "write-1", &json!({"path":"out"}), &change);
        assert_eq!(window.no_effect(6), 0);
        assert_eq!(window.last_progress(), 7);
    }

    #[test]
    fn adaptive_window_rejects_long_cycles_and_cosmetic_changes() {
        let mut window = ProgressWindow::default();
        for step in 0..241 {
            let index = step % 121;
            window.observe(
                step,
                &format!("call-{index}"),
                &json!({"path":"log"}),
                &observation("read", &format!("record {index}")),
            );
        }
        assert!(
            window.stalled(241),
            "cycling over 121 inputs must not earn new steps"
        );
        let mut window = ProgressWindow::default();
        for step in 0..121 {
            let args = json!({"path":"one","limit":step+1});
            window.observe(
                step,
                &format!("limit-{step}"),
                &args,
                &observation("read", "one line"),
            );
            window.observe(
                step,
                "changing-log",
                &args,
                &observation("read", &format!("tick-{step}")),
            );
        }
        // A published file at step 122 is new evidence, so the window restarts
        // from there. The stall therefore reappears one full window later, not
        // at the old 120-step default: assert the boundary, not the old number.
        assert!(window.stalled(121));
        let mut masked = observation("read", "hidden");
        masked.meta = json!({"redacted":true});
        window.observe(121, "masked", &json!({}), &masked);
        assert!(window.stalled(122));
        let mut change = observation("write", "published");
        change.meta = json!({"content_sha256":"a".repeat(64)});
        window.observe(122, "write1", &json!({"path":"a"}), &change);
        window.observe(200, "write2", &json!({"path":"b"}), &change);
        // A published file at step 122 is new evidence, so the window restarts
        // from that observation. Assert the boundary through the accessor
        // instead of recomputing the anchor by hand.
        let anchor = window.last_progress();
        assert!(
            !window.stalled(anchor + super::super::IDLE_STALL_STEPS - 1),
            "a fresh publication restarts the window"
        );
        assert!(window.stalled(anchor + super::super::IDLE_STALL_STEPS));
    }

    #[test]
    fn resume_skips_unlinked_receipts_and_unrelated_work() {
        let mut state = NoProgress::new();
        let row = |v: serde_json::Value| crate::journal::JournalEvent {
            fields: v.as_object().unwrap().clone(),
        };
        let history = vec![
            row(json!({"n":0,"kind":"turn_start","turn_id":"parent"})),
            row(json!({"n":1,"kind":"action","call_id":"c","tool":"read","args_hash":"key"})),
            row(
                json!({"n":2,"kind":"tool_result","protocol":"kepik.receipt.v1","call_id":"c","tool":"read","action_id":"ev:1","text":"old","executed":true,"status":"succeeded"}),
            ),
            row(json!({"n":3,"kind":"user","steer":true})),
            row(
                json!({"n":4,"kind":"tool_result","protocol":"kepik.receipt.v1","call_id":"c","tool":"read","action_id":"ev:1","text":"old","executed":true,"status":"succeeded"}),
            ),
        ];
        let mut hint = String::new();
        state.resume_observations(&history, "parent", &mut hint);
        state.resume_observations(&history[..3], "other", &mut hint);
        assert!(hint.is_empty());
        assert!(state.inspections.is_empty());
    }

    #[test]
    fn mutation_advice_is_per_file_sparse_and_counts_siblings_once() {
        let mut tracker = NoProgress::new();
        let mut due = Vec::new();
        for n in 1..=36 {
            tracker.record_mutation("src/lib.rs", Some(n));
            tracker.record_mutation("src\\lib.rs", Some(n + 50));
            tracker.record_mutation(&format!("other-{n}.rs"), Some(n));
            if let Some(hint) = tracker.finish_batch(true) {
                assert!(hint.contains(&format!("{n} edit batches for \"src/lib.rs\"")));
                assert!(hint.contains("root cause") && hint.contains("verification check"));
                due.push(n);
            }
        }
        assert_eq!(due, [3, 6, 12, 24]);
    }

    #[test]
    fn mutation_flip_flop_counts_final_publications_and_resets_on_steering() {
        let mut tracker = NoProgress::new();
        let mut edit = observation("edit", "private file body");
        for (index, hash) in [10, 11, 12, 10].into_iter().enumerate() {
            edit.meta["content_sha256"] = json!(format!("{hash:016x}{}", "a".repeat(48)));
            tracker.record_publication("file.rs", &edit);
            let hint = tracker.finish_batch(true).unwrap_or_default();
            assert_eq!(hint.contains("Reverted edit"), index == 3);
            assert!(!hint.contains("private") && !hint.contains("aaaa"));
        }
        tracker.reset_advice();
        for n in [11, 10] {
            tracker.record_mutation("file.rs", Some(n));
            assert!(tracker.finish_batch(true).is_none());
        }
        tracker.record_verification_check();
        tracker.record_mutation("file.rs", Some(11));
        assert!(tracker.finish_batch(true).is_none());
        tracker.record_mutation("file.rs", Some(10));
        assert!(tracker
            .finish_batch(true)
            .unwrap()
            .contains("Reverted edit"));
    }

    #[test]
    fn mutation_advice_resets_on_real_checks_and_ignores_invalid_publications() {
        for (cmd, reset) in [
            ("cargo test", true),
            ("echo cargo test", false),
            ("pwd", false),
        ] {
            let mut tracker = NoProgress::new();
            for path in [
                "../escape",
                "/absolute",
                "a\nprivate",
                "x</system-note>",
                "sk-1234567890123456",
            ] {
                tracker.record_mutation(path, None);
            }
            let mut edit = observation("write", "private file");
            edit.meta["idempotent_replay"] = json!(true);
            tracker.record_publication("src/lib.rs", &edit);
            edit.meta = json!({});
            edit.status = ToolStatus::Failed;
            tracker.record_publication("src/lib.rs", &edit);
            assert!(tracker.mutations.is_empty());
            for _ in 0..2 {
                tracker.record_mutation("src/lib.rs", None);
                assert!(tracker.finish_batch(true).is_none());
            }
            let mut check = observation("exec", "private console");
            check.meta["exit_code"] = json!(0);
            tracker.record_command(cmd, &check);
            assert!(tracker.finish_batch(true).is_none());
            tracker.record_mutation("src/lib.rs", None);
            let hint = tracker.finish_batch(true).unwrap_or_default();
            assert_eq!(hint.is_empty(), reset, "{cmd}");
            assert!(!hint.contains("private"));
        }
    }

    #[test]
    fn recovery_uses_typed_evidence_and_never_promotes_console_text() {
        use crate::tools::ToolErrorKind;
        let mut tracker = NoProgress::new();
        let mut result = observation("exec", "private: missing file, timed out");
        result.status = ToolStatus::Failed;
        result.meta =
            json!({"exit_code":37,"timed_out":false,"cancelled":false,"console_silent":true});
        for n in 1..=4 {
            tracker.after_result("probe", &result);
            let advice = tracker.finish_batch(true).unwrap_or_default();
            assert_eq!(advice.contains("no console diagnostic"), n != 3);
            assert!(!advice.contains("private"));
        }
        tracker.reset_advice();
        result.meta["console_silent"] = json!(false);
        tracker.after_result("probe", &result);
        assert!(tracker.finish_batch(true).is_none());
        for (status, error, meta) in [
            (
                ToolStatus::Uncertain,
                ToolErrorKind::Uncertain,
                json!({"supervision_failed":true}),
            ),
            (
                ToolStatus::Aborted,
                ToolErrorKind::Timeout,
                json!({"timed_out":true,"cancelled":true}),
            ),
        ] {
            tracker.reset_advice();
            result.status = status;
            result.error_kind = Some(error);
            result.meta = meta;
            tracker.after_result("probe", &result);
            assert!(tracker
                .finish_batch(true)
                .unwrap()
                .contains("partial effects"));
        }
        tracker.reset_advice();
        let mut missing = observation("read", "private");
        missing.status = ToolStatus::Failed;
        missing.meta = json!({"input_missing":true});
        tracker.after_result("lookup", &missing);
        assert!(tracker
            .finish_batch(true)
            .unwrap()
            .contains("parent directory"));
        assert!(tracker.finish_batch(true).is_none());
    }

    #[test]
    fn failure_advice_uses_receipts_across_tools_and_resets_after_success() {
        let mut tracker = NoProgress::new();
        for (tool, status, expected) in [
            ("read", ToolStatus::Failed, false),
            ("exec", ToolStatus::Rejected, true),
            ("spawn", ToolStatus::Denied, false),
            ("mcp_call", ToolStatus::Failed, true),
            ("read", ToolStatus::Succeeded, false),
            ("edit", ToolStatus::Failed, false),
        ] {
            let mut result = observation(tool, "private output");
            result.status = status;
            tracker.after_result("first", &result);
            tracker.after_result("second", &result);
            let advice = tracker.finish_batch(true).unwrap_or_default();
            assert_eq!(advice.contains("Consecutive batches"), expected);
            assert!(!advice.contains("private"));
        }
        tracker.reset_advice();
        assert!(tracker.finish_batch(true).is_none());
    }

    #[test]
    fn consecutive_failures_trigger_root_cause_nudge_and_reset_on_success() {
        let mut tracker = NoProgress::new();
        let mut failed = observation("exec", "stderr details");
        failed.status = ToolStatus::Failed;

        // Batch 1 failure: no consecutive-failure advisory yet.
        tracker.after_result("f1", &failed);
        assert!(tracker.finish_batch(true).is_none());

        // Batch 2 consecutive failure: fires anti-band-aid root-cause advisory.
        tracker.after_result("f2", &failed);
        let advice = tracker
            .finish_batch(true)
            .expect("second consecutive failure must emit root-cause advisory");
        assert!(advice.contains("Consecutive batches"));
        assert!(advice.contains("Stop stacking workarounds"));
        assert!(advice.contains("root cause"));
        assert!(advice.contains("change strategy"));

        // Batch 3 success: resets the consecutive failure counter.
        tracker.after_result("ok", &observation("read", "clean read"));
        assert!(tracker.finish_batch(true).is_none());

        // Batch 4 single failure after reset: silent again.
        tracker.after_result("f3", &failed);
        assert!(tracker.finish_batch(true).is_none());

        // Batch 5 second consecutive failure: fires again.
        tracker.after_result("f4", &failed);
        let advice_again = tracker
            .finish_batch(true)
            .expect("second consecutive failure after reset must emit advisory again");
        assert!(advice_again.contains("root cause"));
    }

    #[test]
    fn command_advice_counts_actual_runs_across_edits_without_blocking_them() {
        let mut tracker = NoProgress::new();
        let mut command = observation("exec", "private output");
        for n in 1..=12 {
            tracker.after_result("edit", &observation("edit", "changed"));
            let intent = format!("timeout-{n}");
            assert!(tracker.observe("exec", &intent).is_none());
            command.text = format!("private output {n}");
            tracker.record_command("private command", &command);
            tracker.record_command("private command", &command);
            tracker.after_result(&intent, &command);
            let advice = tracker.finish_batch(true).unwrap_or_default();
            assert_eq!(
                advice.contains("same command ran"),
                matches!(n, 3 | 6 | 12),
                "{n}"
            );
            assert!(!advice.contains("private") && !advice.contains("identical"));
        }
        tracker.reset_advice();
        for n in 0..4 {
            command.executed = n != 1;
            command.meta["idempotent_replay"] = json!(n == 2);
            tracker.record_command("private command", &command);
            assert!(tracker.finish_batch(true).is_none());
        }
    }

    #[test]
    fn changing_commands_get_sparse_advice_without_replaying_or_disclosing_output() {
        let mut tracker = NoProgress::new();
        for n in 1..=16 {
            for j in 0..2 {
                tracker.after_result(&format!("{n}-{j}"), &observation("exec", "private bytes"));
            }
            let hint = tracker.finish_batch(true);
            assert_eq!(hint.is_some(), n == 8 || n == 16);
            assert!(!hint.unwrap_or_default().contains("private bytes"));
        }
        tracker.reset_advice();
        for _ in 0..7 {
            tracker.after_result("x", &observation("exec", ""));
            assert!(tracker.finish_batch(true).is_none());
        }
        tracker.after_result("w", &observation("edit", "changed"));
        tracker.after_result("x", &observation("exec", ""));
        assert!(tracker.finish_batch(true).is_none());
    }

    #[test]
    fn advice_compares_fresh_results_across_mixed_batches_without_disclosing_them() {
        for tool in ["list_dir", "glob", "grep", "read"] {
            let mut tracker = NoProgress::new();
            let mut result = observation(tool, "old body");
            let command = observation("exec", "unrelated");
            for body in ["old body", "old body", "new body", "new body", "new body"] {
                result.text = body.to_owned();
                if tool == "read" {
                    result.executed = false;
                    result.status = ToolStatus::Slate;
                }
                tracker.after_result("query", &result);
                tracker.after_result(
                    "other-page",
                    &observation("read", &format!("page {}", tracker.batch)),
                );
                tracker.after_result("command", &command);
                let hint = tracker.finish_batch(true);
                if tracker.batch == 5 {
                    let hint = hint.unwrap();
                    assert!(hint.contains(&format!("3 identical {tool}")));
                    assert!(!hint.contains("body") && !hint.contains("query"));
                } else {
                    assert!(hint.is_none(), "unexpected {hint:?}");
                }
            }
        }
    }

    #[test]
    fn masked_failed_changed_and_resteered_reads_do_not_count_as_repeats() {
        let read = observation("read", "same");
        for interruption in [
            "edit",
            "exec",
            "redacted",
            "redacted_view",
            "truncated",
            "failed",
            "steer",
            "replay",
        ] {
            let mut tracker = NoProgress::new();
            for _ in 0..2 {
                tracker.after_result("read", &read);
                assert!(tracker.finish_batch(true).is_none());
            }
            let mut other = read.clone();
            match interruption {
                "edit" => other.name = "edit".into(),
                "exec" => {
                    other.name = "exec".into();
                    other.meta =
                        json!({"postcondition":"landed","path_evidence":[{"changed":true}]});
                }
                "redacted" => other.meta = json!({"redacted":[1]}),
                "redacted_view" => other.meta = json!({"redacted_view":true}),
                "truncated" => other.meta = json!({"truncated":true}),
                "failed" => other.status = ToolStatus::Failed,
                "steer" => tracker.reset_advice(),
                "replay" => other.meta = json!({"idempotent_replay":true}),
                _ => unreachable!(),
            }
            let key = if other.name == "read" {
                "read"
            } else {
                "mutation"
            };
            tracker.after_result(key, &other);
            assert!(tracker.finish_batch(true).is_none(), "{interruption}");
            tracker.after_result("read", &read);
            assert!(tracker.finish_batch(true).is_none(), "{interruption}");
        }
    }

    #[test]
    fn repeated_inspection_advice_is_sparse_and_counts_parallel_siblings_once() {
        let mut tracker = NoProgress::new();
        let result = observation("list_dir", "same");
        let mut checkpoints = Vec::new();
        for batch in 1..=36 {
            tracker.after_result("directory", &result);
            tracker.after_result("directory", &result);
            if let Some(hint) = tracker.finish_batch(true) {
                assert!(hint.starts_with(&format!("{batch} identical list_dir")));
                checkpoints.push(batch);
            }
        }
        assert_eq!(checkpoints, [3, 6, 12, 24]);
    }

    #[test]
    fn plan_age_survives_six_short_resumes_but_not_new_instructions() {
        let row = |v: serde_json::Value| crate::journal::JournalEvent {
            fields: v.as_object().unwrap().clone(),
        };
        let mut plan = PlanSnapshot {
            items: vec![PlanStep {
                id: "s1".into(),
                text: "Check".into(),
                status: PlanStepStatus::Active,
                done_when: None,
            }],
            ..Default::default()
        };
        let mut rows = vec![
            row(json!({"kind":"turn_start","turn_id":"t0"})),
            row(json!({"kind":"user"})),
            row(json!({"kind":"provider_done"})),
            row(json!({"kind":"todo","items":plan.items})),
        ];
        for index in 1..=6 {
            let previous = format!("t{}", index - 1);
            rows.push(row(json!({"kind":"retry"})));
            rows.push(row(json!({"kind":"provider_done"})));
            if index == 3 {
                rows.push(row(json!({"kind":"todo","items":plan.items,"notes":[]})));
            }
            rows.push(row(json!({"kind":"turn_end","turn_id":previous})));
            let mut state = NoProgress::new();
            state.resume_plan(&plan, &rows, &previous);
            assert_eq!(state.plan_age(&plan, 0), index);
            assert_eq!(state.plan_age(&plan, 1), index + 1);
            state.reset_advice();
            // Steering retires advice, not the plan clock: the age keeps
            // counting so drift cannot be hidden by a "continue" message.
            assert_eq!(state.plan_age(&plan, 2), 2);
            rows.push(row(json!({"kind":"turn_start","turn_id":format!("t{index}"),"continued_from_turn":previous})));
        }
        let mut unrelated = NoProgress::new();
        unrelated.resume_plan(&plan, &rows, "unrelated");
        assert_eq!(unrelated.plan_age(&plan, 0), 0);

        plan.items[0].status = PlanStepStatus::Pending;
        rows.push(row(json!({"kind":"todo","items":plan.items})));
        rows.push(row(json!({"kind":"provider_done"})));
        let mut updated = NoProgress::new();
        updated.resume_plan(&plan, &rows, "t6");
        assert_eq!(updated.plan_age(&plan, 0), 1);
        rows.push(row(json!({"kind":"user","steer":true})));
        let mut steered = NoProgress::new();
        steered.resume_plan(&plan, &rows, "t6");
        assert_eq!(steered.plan_age(&plan, 0), 0);
    }

    #[test]
    fn plan_age_tracks_real_changes_and_survives_steering() {
        let mut state = NoProgress::new();
        let mut plan = PlanSnapshot::default();
        assert_eq!(state.plan_age(&plan, 7), 0);
        plan.items.push(PlanStep {
            id: "a".into(),
            text: "Check".into(),
            status: PlanStepStatus::Pending,
            done_when: None,
        });
        assert_eq!(state.plan_age(&plan, 8), 0);
        assert_eq!(state.plan_age(&plan.clone(), 13), 5);
        plan.items[0].status = PlanStepStatus::Active;
        assert_eq!(state.plan_age(&plan, 14), 0);
        assert_eq!(state.plan_age(&plan, 20), 6);
        state.reset_advice();
        // A steering nudge retires guidance only. It must not restart the
        // stale-plan clock, or any "continue" message would hide drift.
        assert_eq!(state.plan_age(&plan, 21), 7);
        plan.items[0].status = PlanStepStatus::Done;
        assert_eq!(state.plan_age(&plan, 22), 0);
        assert_eq!(state.plan_age(&plan, 40), 0);
    }

    #[test]
    fn silent_feedback_is_sparse_and_independent_of_inspection_advice() {
        let mut tracker = NoProgress::new();
        let checkpoints: Vec<_> = (1..=36)
            .filter(|_| tracker.finish_batch(false).is_some())
            .collect();
        assert_eq!(checkpoints, [4, 8, 16, 32]);
        assert!(tracker.finish_batch(true).is_none());
        for _ in 0..3 {
            assert!(tracker.finish_batch(false).is_none());
        }
        tracker.reset_advice();
        assert!(tracker.finish_batch(false).is_none());
    }

    #[test]
    fn command_can_run_again_only_after_a_real_edit() {
        let mut tracker = NoProgress::new();
        let mut result: crate::tools::ToolResult = serde_json::from_value(serde_json::json!({
            "protocol":crate::tools::model::TOOL_RESULT_PROTOCOL,"call_id":"c",
            "tool":"edit","status":"succeeded","executed":true,"text":"","meta":{}
        }))
        .unwrap();
        for _ in 0..2 {
            assert!(tracker.observe("exec", "build").is_none());
            assert!(tracker.observe("edit", "patch").is_none());
        }
        result.meta["idempotent_replay"] = true.into();
        tracker.after_result("patch", &result);
        let blocked = tracker.observe("exec", "build").unwrap();
        assert!(tracker.take_replan_hint(&blocked).is_some());
        result.meta["idempotent_replay"] = false.into();
        result.executed = false;
        tracker.after_result("patch", &result);
        assert!(tracker.observe("exec", "build").is_some());
        result.executed = true;
        tracker.after_result("patch", &result);
        assert!(tracker.observe("exec", "build").is_none());
        assert!(tracker.observe("edit", "patch").is_some());
        assert!(tracker.observe("exec", "build").is_none());
        // After a real edit, consecutive_replan_blocks reset to 0 so replanning works again,
        // and only escalates to None after MAX_CONSECUTIVE_REPLAN_BLOCKS consecutive ignored blocks.
        for _ in 0..MAX_CONSECUTIVE_REPLAN_BLOCKS {
            let blocked = tracker.observe("exec", "build").unwrap();
            assert!(tracker.take_replan_hint(&blocked).is_some());
        }
        let blocked = tracker.observe("exec", "build").unwrap();
        assert!(tracker.take_replan_hint(&blocked).is_none());
    }

    #[test]
    fn a_first_effect_never_trips() {
        let mut tracker = NoProgress::new();
        assert_eq!(tracker.observe("edit", "fp-a"), None);
    }

    #[test]
    fn a_probe_that_only_changes_numbers_and_spacing_is_a_near_duplicate() {
        let mut tracker = NoProgress::new();
        for n in 0..NEAR_TOLERANCE {
            let probe = format!(r#"{{"cmd":"date -Is; journalctl --since '19:0{n}' | tail -6"}}"#);
            assert!(
                tracker.observe_near("exec", &probe).is_none(),
                "near-duplicate {n} must stay tolerated"
            );
            tracker.finish_batch(true);
        }
        // Same investigation: only a digit and a whitespace run changed.
        let blocked = tracker
            .observe_near(
                "exec",
                r#"{"cmd":"date  -Is; journalctl --since '19:09' | tail -6"}"#,
            )
            .expect("the sixth near-duplicate is the loop signal");
        assert!(blocked.near);
        assert_eq!(blocked.repeats, NEAR_TOLERANCE + 1);
        assert!(tracker.take_replan_hint(&blocked).is_some());
    }

    #[test]
    fn distinct_probes_never_become_a_near_duplicate() {
        let mut tracker = NoProgress::new();
        for cmd in [
            "ls -la", "pwd", "date -Is", "uname -a", "df -h", "free -m", "ps aux",
        ] {
            let probe = format!(r#"{{"cmd":"{cmd}"}}"#);
            assert!(tracker.observe_near("exec", &probe).is_none());
        }
    }

    #[test]
    fn near_duplicates_ignore_file_bodies() {
        let mut tracker = NoProgress::new();
        for _ in 0..(NEAR_TOLERANCE + 3) {
            assert!(tracker.observe_near("edit", "same-file-body").is_none());
            assert!(tracker.observe_near("write", "same-file-body").is_none());
        }
    }

    #[test]
    fn a_published_edit_resets_the_near_duplicate_count() {
        let mut tracker = NoProgress::new();
        for _ in 0..NEAR_TOLERANCE {
            assert!(tracker
                .observe_near("exec", r#"{"cmd":"probe 1"}"#)
                .is_none());
            tracker.finish_batch(true);
        }
        let edit: crate::tools::ToolResult = serde_json::from_value(serde_json::json!({
            "protocol":crate::tools::model::TOOL_RESULT_PROTOCOL,"call_id":"c",
            "tool":"edit","status":"succeeded","executed":true,"text":"","meta":{}
        }))
        .unwrap();
        tracker.after_result("patch", &edit);
        for _ in 0..NEAR_TOLERANCE {
            assert!(tracker
                .observe_near("exec", r#"{"cmd":"probe 2"}"#)
                .is_none());
            tracker.finish_batch(true);
        }
    }

    #[test]
    fn inspection_repeats_are_not_a_loop() {
        let mut tracker = NoProgress::new();
        for _ in 0..6 {
            assert_eq!(tracker.observe("read", "fp-read"), None);
        }
    }

    #[test]
    fn one_exact_repeat_is_tolerated_and_the_second_trips() {
        let mut tracker = NoProgress::new();
        assert_eq!(tracker.observe("edit", "fp-a"), None);
        assert_eq!(
            tracker.observe("edit", "fp-a"),
            None,
            "one exact repeat can be a transport artifact"
        );
        let repeat = tracker
            .observe("edit", "fp-a")
            .expect("the second exact repeat is a loop");
        assert_eq!(repeat.fingerprint, "fp-a");
        assert_eq!(repeat.tool, "edit");
        assert_eq!(repeat.repeats, 3);
    }

    #[test]
    fn a_retry_with_different_arguments_is_progress() {
        let mut tracker = NoProgress::new();
        for fingerprint in ["fp-a", "fp-b", "fp-c", "fp-d"] {
            assert_eq!(tracker.observe("exec", fingerprint), None);
        }
    }

    #[test]
    fn each_effect_family_can_trip() {
        for tool in ["write", "edit", "exec", "py", "proc"] {
            let mut tracker = NoProgress::new();
            tracker.observe(tool, "fp");
            tracker.observe(tool, "fp");
            let blocked = tracker.observe(tool, "fp").expect("repetition must trip");
            assert_eq!(
                tracker.take_replan_hint(&blocked).is_some(),
                tool == "exec",
                "tool {tool}"
            );
        }
    }

    #[test]
    fn distinct_repeated_commands_share_replan_budget_before_exhaustion() {
        let mut tracker = NoProgress::new();
        for _ in 0..2 {
            assert!(tracker.observe("exec", "first").is_none());
            assert!(tracker.observe("exec", "second").is_none());
        }
        let first = tracker.observe("exec", "first").unwrap();
        assert!(tracker.take_replan_hint(&first).is_some());
        // Consecutive ignored repeat without intervening progress escalates to None.
        let second = tracker.observe("exec", "second").unwrap();
        assert!(tracker.take_replan_hint(&second).is_none());
    }

    #[test]
    fn progress_window_ignores_cached_and_shifted_offset_reads_but_advances_on_new_ranges() {
        let mut window = ProgressWindow::default();

        // First slice 4056..=4135 (80 lines): genuinely new -> advances last_progress to 1.
        window.observe(
            0,
            "fp-4056",
            &json!({"path": "src/engine.rs", "offset": 4056, "limit": 80}),
            &observation("read", "slice 4056-4135"),
        );
        assert_eq!(window.last_progress(), 1);

        // Cached hit -> zero new evidence -> must NOT advance last_progress.
        let mut cached = observation("read", "[Cached in context: src/engine.rs ...]");
        cached.status = ToolStatus::Cached;
        cached.executed = false;
        cached.meta =
            json!({"cached": true, "path": "src/engine.rs", "start_line": 4056, "end_line": 4135});
        window.observe(
            1,
            "fp-cached",
            &json!({"path": "src/engine.rs", "offset": 4056, "limit": 80}),
            &cached,
        );
        assert_eq!(window.last_progress(), 1);

        // Shifted offset 4055..=4134 (79/80 already covered, >80% overlap) -> must NOT advance.
        window.observe(
            2,
            "fp-4055",
            &json!({"path": "src/engine.rs", "offset": 4055, "limit": 80}),
            &observation("read", "slice 4055-4134"),
        );
        assert_eq!(window.last_progress(), 1);

        // New range 1295..=1354 (60 lines): genuinely new -> advances to 4.
        window.observe(
            3,
            "fp-1295",
            &json!({"path": "src/engine.rs", "offset": 1295, "limit": 60}),
            &observation("read", "slice 1295-1354"),
        );
        assert_eq!(window.last_progress(), 4);

        // Shifted range 1290..=1359 (60/70 already covered, >85% overlap) -> must NOT advance.
        window.observe(
            4,
            "fp-1290",
            &json!({"path": "src/engine.rs", "offset": 1290, "limit": 70}),
            &observation("read", "slice 1290-1359"),
        );
        assert_eq!(window.last_progress(), 4);

        // Paging forward 1..=100 then 101..=200 -> both advance normally.
        window.observe(
            5,
            "fp-page-1",
            &json!({"path": "src/engine.rs", "offset": 1, "limit": 100}),
            &observation("read", "slice 1-100"),
        );
        assert_eq!(window.last_progress(), 6);
        window.observe(
            6,
            "fp-page-2",
            &json!({"path": "src/engine.rs", "offset": 101, "limit": 100}),
            &observation("read", "slice 101-200"),
        );
        assert_eq!(window.last_progress(), 7);

        // Published edit resets coverage for that path so re-reading after edit counts again.
        let mut edit = observation("edit", "edited src/engine.rs");
        edit.meta = json!({"content_sha256": "c".repeat(64)});
        window.observe(7, "fp-edit", &json!({"path": "src/engine.rs"}), &edit);
        assert_eq!(window.last_progress(), 8);
        window.observe(
            8,
            "fp-post-edit-page",
            &json!({"path": "src/engine.rs", "offset": 1, "limit": 100}),
            &observation("read", "post-edit slice 1-100"),
        );
        assert_eq!(window.last_progress(), 9);
    }

    #[test]
    fn evicting_a_read_keeps_overlapping_sources_and_other_files() {
        let mut tracker = NoProgress::new();
        let read = |id: &str, path: &str, start: usize, end: usize| {
            let mut r = observation("read", id);
            r.call_id = id.to_owned();
            r.meta = json!({"path":path,"start_line":start,"end_line":end});
            r
        };
        for r in [
            read("a", "one.rs", 1, 30),
            read("b", "one.rs", 20, 50),
            read("c", "two.rs", 1, 50),
            read("d", "two.rs", 1, 50),
            read("e", "one.rs", 1, 12),
        ] {
            tracker.record_redundant_read(&r);
            tracker.finish_batch(true);
        }
        tracker.evict_call_ids(&BTreeSet::from(["a".into(), "e".into()]));
        tracker.record_redundant_read(&read("f", "one.rs", 1, 12));
        assert!(tracker.finish_batch(true).is_none());
        assert!(!tracker.redundant_reads.contains_key("one.rs"));
        tracker.record_redundant_read(&read("g", "two.rs", 5, 15));
        assert!(tracker.finish_batch(true).unwrap().contains("two.rs"));
        tracker.record_redundant_read(&read("h", "one.rs", 21, 30));
        assert!(tracker.finish_batch(true).is_none());
        tracker.record_redundant_read(&read("i", "one.rs", 30, 44));
        assert!(tracker.finish_batch(true).unwrap().contains("one.rs"));
    }

    #[test]
    fn a_quiet_batch_only_invites_useful_updates() {
        let mut tracker = NoProgress::new();
        for _ in 0..3 {
            assert!(tracker.finish_batch(false).is_none());
        }
        let hint = tracker.finish_batch(false).unwrap();
        assert!(hint.contains("useful new finding") && hint.contains("asked for silence"));
        assert!(!hint.contains("batches"));
    }

    #[test]
    fn no_progress_emits_redundant_inspection_advice_on_cached_and_shifted_reads() {
        let mut tracker = NoProgress::new();
        let make_cached = |path: &str, start: usize, end: usize| {
            let mut res = observation("read", "[Cached in context]");
            res.status = ToolStatus::Cached;
            res.executed = false;
            res.meta = json!({
                "cached": true,
                "path": path,
                "start_line": start,
                "end_line": end,
            });
            res
        };

        // Cached read 1 -> count = 1, no advice yet.
        tracker.after_result("fp-c1", &make_cached("src/lib.rs", 1, 80));
        assert!(tracker.finish_batch(true).is_none());

        // Cached read 2 -> count = 2, fires advisory.
        tracker.after_result("fp-c2", &make_cached("src/lib.rs", 1, 80));
        let hint = tracker
            .finish_batch(true)
            .expect("second redundant cached read must advise");
        assert_eq!(
            hint,
            "You requested overlapping lines of src/lib.rs 2 times. Reuse any visible lines and read only what is missing."
        );

        // Unrelated batch without redundant read -> must not repeat advice.
        tracker.after_result("fp-other", &observation("list_dir", "dir listing"));
        assert!(tracker.finish_batch(true).is_none());

        // Cached read 3 -> odd count, silent; cached read 4 -> fires at count = 4.
        tracker.after_result("fp-c3", &make_cached("src/lib.rs", 1, 80));
        assert!(tracker.finish_batch(true).is_none());
        tracker.after_result("fp-c4", &make_cached("src/lib.rs", 1, 80));
        let hint4 = tracker
            .finish_batch(true)
            .expect("fourth redundant cached read must advise");
        assert_eq!(
            hint4,
            "You requested overlapping lines of src/lib.rs 4 times. Reuse any visible lines and read only what is missing."
        );

        // Edit resets redundant read counter and coverage for that path.
        let edit = observation("edit", "edited");
        tracker.record_publication("src/lib.rs", &edit);
        tracker.after_result("fp-edit", &edit);
        assert!(tracker.finish_batch(true).is_none());

        // Shifted-offset reads on src/engine.rs: 4056..4135 (fresh) -> 4055..4134 (redundant #1) -> 4054..4133 (redundant #2 -> fires!).
        let make_read = |path: &str, start: usize, end: usize, body: &str| {
            let mut res = observation("read", body);
            res.meta = json!({"path": path, "start_line": start, "end_line": end});
            res
        };
        tracker.after_result("fp-s0", &make_read("src/engine.rs", 4056, 4135, "s0"));
        assert!(tracker.finish_batch(true).is_none());
        tracker.after_result("fp-s1", &make_read("src/engine.rs", 4055, 4134, "s1"));
        assert!(tracker.finish_batch(true).is_none());
        tracker.after_result("fp-s2", &make_read("src/engine.rs", 4054, 4133, "s2"));
        let shifted_hint = tracker
            .finish_batch(true)
            .expect("second shifted-offset redundant read must advise");
        assert_eq!(
            shifted_hint,
            "You requested overlapping lines of src/engine.rs 2 times. Reuse any visible lines and read only what is missing."
        );
    }

    #[test]
    fn mcp_search_repeats_trigger_inspection_advice() {
        let mut tracker = NoProgress::new();
        let search = observation("mcp_search", "private catalog entries");
        for batch in 1..=3 {
            tracker.after_result("mcp_search:docs:query", &search);
            let hint = tracker.finish_batch(true);
            if batch == 3 {
                let hint = hint.expect("third identical mcp_search must trigger inspection advice");
                assert!(hint.contains("3 identical mcp_search"), "{hint}");
                assert!(!hint.contains("private") && !hint.contains("docs"));
            } else {
                assert!(hint.is_none(), "unexpected hint on batch {batch}: {hint:?}");
            }
        }

        // Failed or unexecuted mcp_search calls must not count as repeats.
        tracker.reset_advice();
        let mut failed = search.clone();
        failed.status = ToolStatus::Failed;
        for _ in 0..3 {
            tracker.after_result("mcp_search:docs:query", &failed);
            let hint = tracker.finish_batch(true).unwrap_or_default();
            assert!(!hint.contains("identical mcp_search"), "{hint}");
        }
        tracker.reset_advice();
        let mut unexecuted = search.clone();
        unexecuted.executed = false;
        for _ in 0..3 {
            tracker.after_result("mcp_search:docs:query", &unexecuted);
            assert!(tracker.finish_batch(true).is_none());
        }

        // ProgressWindow also deduplicates repeated mcp_search calls.
        let mut window = ProgressWindow::default();
        window.observe(
            0,
            "mcp_search:docs:query",
            &json!({"server": "docs", "query": "query"}),
            &search,
        );
        assert_eq!(window.last_progress(), 1);
        window.observe(
            1,
            "mcp_search:docs:query",
            &json!({"server": "docs", "query": "query"}),
            &search,
        );
        assert_eq!(window.last_progress(), 1);
    }

    #[test]
    fn completed_plan_nudges_model_to_conclude_after_extra_exploration() {
        let mut tracker = NoProgress::new();
        let done_plan = PlanSnapshot {
            items: vec![
                PlanStep {
                    id: "s1".into(),
                    text: "Inspect".into(),
                    status: PlanStepStatus::Done,
                    done_when: None,
                },
                PlanStep {
                    id: "s2".into(),
                    text: "Verify".into(),
                    status: PlanStepStatus::Done,
                    done_when: None,
                },
            ],
            ..Default::default()
        };

        assert_eq!(tracker.plan_age(&done_plan, 0), 0);
        for step in 1..=16 {
            assert_eq!(tracker.plan_age(&done_plan, step), 0);
            tracker.after_result(
                &format!("read-{step}"),
                &observation("read", &format!("evidence {step}")),
            );
            let hint = tracker.finish_batch(true);
            if step == 8 || step == 16 {
                let hint = hint.expect("completed plan must nudge every 8 exploration batches");
                assert_eq!(
                    hint,
                    format!(
                        "All plan steps are already done, yet {step} more exploration batches ran without edits. Answer the user directly now, or call update_plan if new work is genuinely needed."
                    )
                );
            } else {
                assert!(hint.is_none(), "unexpected hint at step {step}: {hint:?}");
            }
        }

        // A published edit resets the counter without firing on the edit batch.
        let edit = observation("edit", "updated file");
        tracker.after_result("edit-1", &edit);
        assert!(tracker.finish_batch(true).is_none());
        for step in 17..=23 {
            tracker.after_result(
                &format!("read-{step}"),
                &observation("read", &format!("evidence {step}")),
            );
            assert!(tracker.finish_batch(true).is_none());
        }
        tracker.after_result("read-24", &observation("read", "evidence 24"));
        assert!(tracker
            .finish_batch(true)
            .expect("eighth exploration batch after edit must nudge again")
            .contains("yet 8 more exploration batches"));

        // Steering resets the post-completion exploration counter.
        tracker.reset_advice();
        for step in 25..=31 {
            tracker.after_result(
                &format!("read-{step}"),
                &observation("read", &format!("evidence {step}")),
            );
            assert!(tracker.finish_batch(true).is_none());
        }

        // Reopening the plan with an active step clears plan_completed.
        let active_plan = PlanSnapshot {
            items: vec![PlanStep {
                id: "s3".into(),
                text: "Follow-up".into(),
                status: PlanStepStatus::Active,
                done_when: None,
            }],
            ..Default::default()
        };
        assert_eq!(tracker.plan_age(&active_plan, 32), 0);
        for step in 33..=40 {
            tracker.after_result(
                &format!("read-{step}"),
                &observation("read", &format!("evidence {step}")),
            );
            assert!(tracker.finish_batch(true).is_none());
        }
    }

    #[test]
    fn prolonged_pure_exploration_emits_convergence_nudge() {
        let mut tracker = NoProgress::new();
        for n in 1..=32 {
            tracker.after_result(
                &format!("read-{n}"),
                &observation("read", &format!("distinct observation {n}")),
            );
            let hint = tracker.finish_batch(true);
            if n == 24 || n == 32 {
                let hint = hint.expect("prolonged exploration must emit convergence nudge");
                assert_eq!(
                    hint,
                    format!(
                        "You have run {n} exploratory batches without concluding or making changes. Synthesize your verified findings and answer the user directly unless one specific missing fact is strictly required."
                    )
                );
            } else {
                assert!(hint.is_none(), "unexpected hint on batch {n}: {hint:?}");
            }
        }

        // Published edit resets the pure-exploration counter.
        tracker.after_result("write-1", &observation("write", "saved"));
        assert!(tracker.finish_batch(true).is_none());
        for n in 1..=23 {
            tracker.after_result(
                &format!("grep-{n}"),
                &observation("grep", &format!("match {n}")),
            );
            assert!(tracker.finish_batch(true).is_none());
        }
        tracker.after_result("grep-24", &observation("grep", "match 24"));
        assert!(tracker
            .finish_batch(true)
            .expect("24th batch after edit must emit convergence nudge")
            .contains("You have run 24 exploratory batches"));

        // Confirmed exec mutation also resets the counter.
        let mut confirmed = observation("exec", "built");
        confirmed.meta = json!({"postcondition": "landed", "path_evidence": [{"changed": true}]});
        tracker.after_result("exec-confirmed", &confirmed);
        assert!(tracker.finish_batch(true).is_none());
        for n in 1..=23 {
            tracker.after_result(
                &format!("mcp-{n}"),
                &observation("mcp_search", &format!("doc {n}")),
            );
            assert!(tracker.finish_batch(true).is_none());
        }

        // User steering via reset_advice resets the counter too.
        tracker.reset_advice();
        for n in 1..=23 {
            tracker.after_result(
                &format!("glob-{n}"),
                &observation("glob", &format!("files {n}")),
            );
            assert!(tracker.finish_batch(true).is_none());
        }
    }

    #[test]
    fn repeated_error_signature_advises_at_three_and_stalls_at_five_even_with_varied_flags_and_masked_exit(
    ) {
        // Direct signature extraction covers Android/ADB and runtime/OS/build error classes.
        assert_eq!(
            extract_exec_error_signature(
                "Performing Streamed Install\nadb: failed to install app.apk: Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled by user]",
                Some(0),
            ),
            Some("INSTALL_FAILED_USER_RESTRICTED".to_owned())
        );
        assert_eq!(
            extract_exec_error_signature(
                "Failure [INSTALL_PARSE_FAILED_NO_CERTIFICATES: missing sig]",
                Some(0),
            ),
            Some("INSTALL_PARSE_FAILED_NO_CERTIFICATES".to_owned())
        );
        assert_eq!(
            extract_exec_error_signature("Failure [DELETE_FAILED_INTERNAL_ERROR]", Some(0)),
            Some("DELETE_FAILED_INTERNAL_ERROR".to_owned())
        );
        assert_eq!(
            extract_exec_error_signature("Failure [CUSTOM_ADB_BLOCK: denied]", Some(0)),
            Some("CUSTOM_ADB_BLOCK".to_owned())
        );
        assert_eq!(
            extract_exec_error_signature(
                "android.content.res.Resources$NotFoundException: String resource ID #0x7f110001",
                Some(0),
            ),
            Some("Resources$NotFoundException".to_owned())
        );
        assert_eq!(
            extract_exec_error_signature(
                "ModuleNotFoundError: No module named 'pydantic'",
                Some(0),
            ),
            Some("ModuleNotFoundError: No module named 'pydantic'".to_owned())
        );
        assert_eq!(
            extract_exec_error_signature("error[E0425]: cannot find value `x`", Some(0)),
            None
        );
        assert_eq!(
            extract_exec_error_signature("error[E0425]: cannot find value `x`", Some(101)),
            Some("error[E0425]".to_owned())
        );
        assert_eq!(
            extract_exec_error_signature("CommandNotFoundException", Some(0)),
            None
        );
        assert_eq!(
            extract_exec_error_signature("CommandNotFoundException", Some(1)),
            Some("CommandNotFoundException".to_owned())
        );
        assert_eq!(
            extract_exec_error_signature("mv: bad '/sdcard/a': cross-device", Some(0)),
            Some("mv: bad".to_owned())
        );

        let mut tracker = NoProgress::new();
        let commands = [
            "Write-Host 'try 1'; adb install -r app.apk 2>&1 | Out-String",
            "adb install -r -d app.apk 2>&1 | Out-String",
            "adb install -t -r app.apk 2>&1 | Out-String",
            "adb -s emulator-5554 install -g app.apk 2>&1 | Out-String",
            "cmd /c adb install --bypass-low-target-sdk-block app.apk 2>&1 | Out-String",
        ];
        let masked_adb_error = |attempt: usize| {
            let mut res = observation(
                "exec",
                &format!(
                    "Attempt {attempt}\nadb: failed to install app.apk: Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled by user]"
                ),
            );
            // PowerShell `2>&1 | Out-String` masks exit_code to 0 and status to Succeeded.
            res.status = ToolStatus::Succeeded;
            res.meta = json!({"exit_code": 0});
            res
        };

        // Batch 1: two sibling calls in the same batch deduplicate to +1.
        let r1 = masked_adb_error(1);
        tracker.record_command(commands[0], &r1);
        tracker.record_command("adb install -r -t app.apk 2>&1 | Out-String", &r1);
        tracker.after_result("fp-1a", &r1);
        tracker.after_result("fp-1b", &r1);
        assert!(tracker.finish_batch(true).is_none());
        assert_eq!(tracker.repeated_error_stall(), None);

        // An intervening clean exec WITHOUT a file edit (e.g. `adb devices`)
        // must NOT reset the repeated error counter.
        let mut devices = observation("exec", "List of devices attached\nemulator-5554\tdevice\n");
        devices.meta = json!({"exit_code": 0});
        tracker.record_command("adb devices", &devices);
        tracker.after_result("fp-dev", &devices);
        assert!(tracker.finish_batch(true).is_none());

        // Batch 2 -> count = 2 -> concise diagnostic nudge, no stall yet.
        let r2 = masked_adb_error(2);
        tracker.record_command(commands[1], &r2);
        tracker.after_result("fp-2", &r2);
        let hint2 = tracker
            .finish_batch(true)
            .expect("count 2 must emit diagnostic nudge");
        assert!(hint2.contains("Diagnostic nudge:"), "{hint2}");
        assert!(
            hint2.contains("'INSTALL_FAILED_USER_RESTRICTED' occurred 2 consecutive times"),
            "{hint2}"
        );
        assert_eq!(tracker.repeated_error_stall(), None);

        // Batch 3 -> count = 3 -> no repeated-error advisory (quiet between 2 and 4).
        let r3 = masked_adb_error(3);
        tracker.record_command(commands[2], &r3);
        tracker.after_result("fp-3", &r3);
        assert!(tracker.finish_batch(true).is_none());
        assert_eq!(tracker.repeated_error_stall(), None);

        // Batch 4 -> count = 4 -> Strategy Pivot Directive, no stall yet.
        let r4 = masked_adb_error(4);
        tracker.record_command(commands[3], &r4);
        tracker.after_result("fp-4", &r4);
        let hint4 = tracker
            .finish_batch(true)
            .expect("count 4 must emit Strategy Pivot Directive");
        assert!(hint4.contains("Strategy Pivot Directive:"), "{hint4}");
        assert!(hint4.contains("ruled_out note in update_plan"), "{hint4}");
        assert_eq!(tracker.repeated_error_stall(), None);

        // Batch 5 -> count = 5 -> no stall yet.
        let r5 = masked_adb_error(5);
        tracker.record_command(commands[4], &r5);
        tracker.after_result("fp-5", &r5);
        assert!(tracker.finish_batch(true).is_none());
        assert_eq!(tracker.repeated_error_stall(), None);

        // Batch 6 -> count = 6 -> Reset / Alternative Path Directive, no stall yet.
        let r6 = masked_adb_error(6);
        tracker.record_command(
            "adb install -r --abi armeabi-v7a app.apk 2>&1 | Out-String",
            &r6,
        );
        tracker.after_result("fp-6", &r6);
        let hint6 = tracker
            .finish_batch(true)
            .expect("count 6 must emit Reset / Alternative Path Directive");
        assert!(
            hint6.contains("Reset / Alternative Path Directive:"),
            "{hint6}"
        );
        assert_eq!(tracker.repeated_error_stall(), None);

        // Batches 7..=9 -> no stall yet; Batch 10 -> hard stall fires!
        for attempt in 7..=9 {
            let r = masked_adb_error(attempt);
            tracker.record_command(&format!("adb install --try-{attempt} app.apk"), &r);
            tracker.after_result(&format!("fp-{attempt}"), &r);
            let _ = tracker.finish_batch(true);
            assert_eq!(tracker.repeated_error_stall(), None);
        }
        let r10 = masked_adb_error(10);
        tracker.record_command("adb install --try-10 app.apk", &r10);
        tracker.after_result("fp-10", &r10);
        let _ = tracker.finish_batch(true);
        assert_eq!(
            tracker.repeated_error_stall(),
            Some(("INSTALL_FAILED_USER_RESTRICTED".to_owned(), 10))
        );

        // A real file edit immediately clears the no-edit error-signature state.
        let edit = observation("edit", "patched build.gradle");
        tracker.after_result("fp-edit", &edit);
        assert!(tracker.finish_batch(true).is_none());
        assert_eq!(tracker.repeated_error_stall(), None);

        // User steering (`reset_advice`) also clears immediately.
        for i in 0..10 {
            let r = masked_adb_error(20 + i);
            tracker.record_command(&format!("adb install --flag-{i} app.apk"), &r);
            tracker.after_result(&format!("fp-s-{i}"), &r);
            let _ = tracker.finish_batch(true);
        }
        assert_eq!(
            tracker.repeated_error_stall(),
            Some(("INSTALL_FAILED_USER_RESTRICTED".to_owned(), 10))
        );
        tracker.reset_advice();
        assert_eq!(tracker.repeated_error_stall(), None);
    }

    #[test]
    fn clean_source_grep_mentioning_error_string_does_not_trip_error_signature() {
        let mut tracker = NoProgress::new();
        let source_lines = "no_progress.rs:12: INSTALL_FAILED_USER_RESTRICTED | Permission denied | Resources$NotFoundException | ModuleNotFoundError: No module named 'foo' | No such file or directory";
        let read_cmds = [
            "Select-String -Path crates\\kepik-core\\src\\engine\\no_progress.rs -Pattern INSTALL_FAILED",
            "Get-Content crates\\kepik-core\\src\\engine\\no_progress.rs",
            "rg INSTALL_FAILED_USER_RESTRICTED crates/",
            "grep -rn \"Permission denied\" crates/",
            "Get-Content src/lib.rs | Select-String INSTALL_FAILED",
            "git grep INSTALL_FAILED_USER_RESTRICTED",
        ];
        for (i, cmd) in read_cmds.iter().enumerate() {
            let mut res = observation("exec", source_lines);
            res.meta = json!({"exit_code": 0});
            tracker.record_command(cmd, &res);
            tracker.after_result(&format!("fp-grep-{i}"), &res);
            assert!(
                tracker.finish_batch(true).is_none(),
                "clean source read must not trigger error-signature advice: {cmd}"
            );
            assert_eq!(
                tracker.repeated_error_stall(),
                None,
                "clean source read must not trip error stall: {cmd}"
            );
        }

        // Non-zero exit from a grep/cat on a missing path IS a real failure and still tracks.
        let mut failed_grep = observation("exec", "grep: missing.rs: No such file or directory");
        failed_grep.status = ToolStatus::Failed;
        failed_grep.meta = json!({"exit_code": 2});
        for i in 0..10 {
            tracker.record_command(&format!("grep foo missing_{i}.rs"), &failed_grep);
            tracker.after_result(&format!("fp-miss-{i}"), &failed_grep);
            let _ = tracker.finish_batch(true);
        }
        assert_eq!(
            tracker.repeated_error_stall(),
            Some(("No such file or directory".to_owned(), 10))
        );

        // A non-read command piped into Select-String (masked exit 0) still tracks.
        tracker.reset_advice();
        let mut masked_pipe = observation(
            "exec",
            "Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled by user]",
        );
        masked_pipe.meta = json!({"exit_code": 0});
        for i in 0..10 {
            tracker.record_command(
                &format!("adb install -r --try-{i} app.apk 2>&1 | Select-String INSTALL_FAILED"),
                &masked_pipe,
            );
            tracker.after_result(&format!("fp-pipe-{i}"), &masked_pipe);
            let _ = tracker.finish_batch(true);
        }
        assert_eq!(
            tracker.repeated_error_stall(),
            Some(("INSTALL_FAILED_USER_RESTRICTED".to_owned(), 10))
        );
    }

    #[test]
    fn progress_window_advances_on_post_edit_cargo_test_distinct_exec_tools_and_file_reverts() {
        let mut window = ProgressWindow::default();

        // Non-test exec commands (cargo check, adb push, git diff, python repro.py) advance progress.
        let mut check_fail = observation("exec", "error[E0425]: cannot find value `x`");
        check_fail.status = ToolStatus::Failed;
        check_fail.meta = json!({"exit_code": 101});
        window.observe(
            0,
            "exec:cargo-check",
            &json!({"cmd": "cargo check"}),
            &check_fail,
        );
        assert_eq!(window.last_progress(), 1);

        let mut cargo_test_fail = observation("exec", "test foo ... FAILED");
        cargo_test_fail.status = ToolStatus::Failed;
        cargo_test_fail.meta = json!({"exit_code": 101});
        window.observe(
            1,
            "exec:cargo-test",
            &json!({"cmd": "cargo test"}),
            &cargo_test_fail,
        );
        assert_eq!(window.last_progress(), 2);

        // Identical zero-delta exec with no edits does NOT advance progress.
        window.observe(
            2,
            "exec:cargo-test-repeat",
            &json!({"cmd": "cargo  test"}),
            &cargo_test_fail,
        );
        assert_eq!(window.last_progress(), 2);

        // Distinct exec steps (adb push, git diff) advance progress.
        let mut adb_push = observation("exec", "1 file pushed");
        adb_push.meta = json!({"exit_code": 0});
        window.observe(
            3,
            "exec:adb-push",
            &json!({"cmd": "adb push app.apk /data/local/tmp/"}),
            &adb_push,
        );
        assert_eq!(window.last_progress(), 4);

        // An edit increments edit_epoch, so re-running cargo test (even failing again) advances progress!
        let mut edit = observation("edit", "patched");
        edit.meta = json!({"content_sha256": "1".repeat(64)});
        window.observe(4, "edit-1", &json!({"path": "src/lib.rs"}), &edit);
        assert_eq!(window.last_progress(), 5);

        window.observe(
            5,
            "exec:cargo-test-after-edit",
            &json!({"cmd": "cargo test"}),
            &cargo_test_fail,
        );
        assert_eq!(window.last_progress(), 6);

        // Identical consecutive no-op write is ignored, but reverting A -> B -> A counts as progress.
        let mut write_a = observation("write", "state A");
        write_a.meta = json!({"content_sha256": "a".repeat(64)});
        window.observe(6, "write-a1", &json!({"path": "src/main.rs"}), &write_a);
        assert_eq!(window.last_progress(), 7);
        window.observe(7, "write-a-noop", &json!({"path": "src/main.rs"}), &write_a);
        assert_eq!(window.last_progress(), 7);

        let mut write_b = observation("write", "state B");
        write_b.meta = json!({"content_sha256": "b".repeat(64)});
        window.observe(8, "write-b", &json!({"path": "src/main.rs"}), &write_b);
        assert_eq!(window.last_progress(), 9);
        window.observe(
            9,
            "write-revert-a",
            &json!({"path": "src/main.rs"}),
            &write_a,
        );
        assert_eq!(window.last_progress(), 10);

        // mcp_call, web, spawn, and update_plan advance on Succeeded with new args/output, not on exact duplicates.
        window.observe(
            10,
            "mcp_call:docs:1",
            &json!({"tool": "search", "q": "foo"}),
            &observation("mcp_call", "result 1"),
        );
        assert_eq!(window.last_progress(), 11);
        window.observe(
            11,
            "mcp_call:docs:1",
            &json!({"tool": "search", "q": "foo"}),
            &observation("mcp_call", "result 1"),
        );
        assert_eq!(window.last_progress(), 11);

        window.observe(
            12,
            "web:fetch:1",
            &json!({"url": "https://example.com"}),
            &observation("web", "page body"),
        );
        assert_eq!(window.last_progress(), 13);

        window.observe(
            13,
            "spawn:sub_1",
            &json!({"objective": "check module"}),
            &observation("spawn", "subagent report"),
        );
        assert_eq!(window.last_progress(), 14);

        window.observe(
            14,
            "update_plan:1",
            &json!({"steps": ["step 1"]}),
            &observation("update_plan", "ok"),
        );
        assert_eq!(window.last_progress(), 15);
    }

    #[test]
    fn editing_between_compile_errors_clears_error_signatures() {
        let mut tracker = NoProgress::new();
        let mut compile_err = observation("exec", "error[E0425]: cannot find value `x`");
        compile_err.status = ToolStatus::Failed;
        compile_err.meta = json!({"exit_code": 101});

        for i in 0..12 {
            tracker.record_command("cargo check", &compile_err);
            tracker.after_result(&format!("check-{i}"), &compile_err);
            let _ = tracker.finish_batch(true);
            assert_eq!(tracker.repeated_error_stall(), None);

            // An edit between compile checks clears consecutive error_signatures.
            let mut edit = observation("edit", "fixed typo");
            edit.meta = json!({"content_sha256": format!("{i:064x}")});
            tracker.record_publication("src/lib.rs", &edit);
            tracker.after_result(&format!("edit-{i}"), &edit);
            if let Some(hint) = tracker.finish_batch(true) {
                assert!(
                    !hint.contains("same error") && !hint.contains("Strategy Pivot"),
                    "editing must clear error advisories: {hint}"
                );
            }
        }
        assert_eq!(tracker.repeated_error_stall(), None);
    }

    #[test]
    fn replan_resets_after_progress_and_allows_file_reverts_while_stopping_stubborn_loops() {
        let mut tracker = NoProgress::new();

        // Legitimate A -> B -> A revert does not trip ContinuationExhausted.
        let mut write_a = observation("write", "A");
        write_a.meta = json!({"content_sha256": "a".repeat(64)});
        let mut write_b = observation("write", "B");
        write_b.meta = json!({"content_sha256": "b".repeat(64)});

        assert!(tracker.observe("write", "fp-A").is_none());
        tracker.after_result("fp-A", &write_a);
        assert!(tracker.observe("write", "fp-B").is_none());
        tracker.after_result("fp-B", &write_b);
        assert!(tracker.observe("write", "fp-A").is_none());
        tracker.after_result("fp-A", &write_a);

        // Consecutive replan blocks reset after any successful tool call across a long session.
        for cycle in 0..3 {
            let fp = format!("fp-exec-{cycle}");
            for _ in 0..2 {
                assert!(tracker.observe("exec", &fp).is_none());
            }
            for attempt in 0..MAX_CONSECUTIVE_REPLAN_BLOCKS {
                let repeat = tracker.observe("exec", &fp).unwrap();
                assert!(
                    tracker.take_replan_hint(&repeat).is_some(),
                    "cycle {cycle} attempt {attempt} must return replan hint"
                );
            }
            // A successful read resets consecutive_replan_blocks to 0.
            tracker.after_result("read-recover", &observation("read", "fresh context"));
            tracker.after_result("fp-other", &write_b);
        }

        // Stubbornly slamming the blocked call back-to-back past the consecutive limit escalates to None.
        for _ in 0..2 {
            assert!(tracker.observe("exec", "fp-stubborn").is_none());
        }
        for _ in 0..MAX_CONSECUTIVE_REPLAN_BLOCKS {
            let repeat = tracker.observe("exec", "fp-stubborn").unwrap();
            assert!(tracker.take_replan_hint(&repeat).is_some());
        }
        let next = tracker.observe("exec", "fp-stubborn").unwrap();
        assert!(tracker.take_replan_hint(&next).is_none());
    }

    #[test]
    fn recovered_exec_in_same_batch_clears_throwaway_failure_nag() {
        let mut tracker = NoProgress::new();
        for n in 0..3 {
            let mut failed_probe = observation("exec", "");
            failed_probe.status = ToolStatus::Failed;
            failed_probe.meta = json!({"exit_code": 1, "console_silent": true});
            tracker.after_result(&format!("probe-{n}"), &failed_probe);

            let mut ok_exec = observation("exec", "ok");
            ok_exec.meta = json!({"exit_code": 0});
            tracker.after_result(&format!("ok-{n}"), &ok_exec);

            assert!(
                tracker.finish_batch(true).is_none(),
                "recovered throwaway exec must not trigger failure/recovery nag on batch {n}"
            );
        }
    }
}
