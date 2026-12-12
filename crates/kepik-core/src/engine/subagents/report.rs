//! M8d-d1-scout — the h128 (dossier C2) structured report contract: parse,
//! distill, the one bounded reformat turn, and the capped raw fallback.
//! Folded from `kern/engine/subagents.py` `_parse_report`, `_distilled_report`,
//! `_REPORT_HEADING_RE`, `_ANSWER_INLINE_CAP`, and the wait-path
//! `_report_reply`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Answer ceiling inlined to the parent (`_ANSWER_INLINE_CAP`): ~500 words.
pub(crate) const ANSWER_INLINE_CAP: usize = 6000;
/// Chars inlined on the capped raw fallback (`_report_reply` `CAP`).
pub(crate) const REPORT_FALLBACK_CAP: usize = 20_000;
/// One-line artifact-pointer ceiling (`_distilled_report`).
pub(crate) const ARTIFACT_LINE_CAP: usize = 400;

static REPORT_HEADING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?im)^[ \t]{0,3}#{1,3}[ \t]*(answer|evidence|artifacts|confidence|open[ \t]*questions)[ \t]*:?[ \t]*(.*)$",
    )
    .expect("subagent report heading regex is a compile-time constant")
});

/// `re.sub(r"[ \t]+", " ", key)` over the section name.
fn collapse_ws(key: &str) -> String {
    key.split([' ', '\t'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse a child's final reply as the fixed-section report (`_parse_report`).
/// Tolerant: heading level 1-3, any case, optional trailing colon, optional
/// same-line remainder; FIRST occurrence wins (a duplicated heading is
/// tolerated, not merged). Returns order-preserving `(section_lower, body)`
/// pairs, or `None` when `## Answer` is absent (the contract-failure signal).
pub(crate) fn parse_report(text: &str) -> Option<Vec<(String, String)>> {
    if text.trim().is_empty() {
        return None;
    }
    let matches: Vec<regex::Captures<'_>> = REPORT_HEADING_RE.captures_iter(text).collect();
    if matches.is_empty() {
        return None;
    }
    let mut sections: Vec<(String, String)> = Vec::new();
    for (index, caps) in matches.iter().enumerate() {
        let key = collapse_ws(
            caps.get(1)
                .expect("heading name is group 1 of the regex")
                .as_str(),
        )
        .to_ascii_lowercase();
        let start = caps
            .get(0)
            .expect("whole match is group 0 of the regex")
            .end();
        let end = matches
            .get(index + 1)
            .and_then(|next| next.get(0))
            .map_or(text.len(), |m| m.start());
        let remainder = caps.get(2).map_or("", |m| m.as_str());
        let mut body = text[start..end].trim().to_owned();
        if !remainder.trim().is_empty() {
            body = format!("{}\n{}", remainder.trim(), body.trim())
                .trim()
                .to_owned();
        }
        // setdefault: first occurrence wins; a duplicate is tolerated.
        if sections.iter().any(|(existing, _)| existing == &key) {
            continue;
        }
        sections.push((key, body));
    }
    if !sections.iter().any(|(key, _)| key == "answer") {
        return None;
    }
    Some(sections)
}

/// `_report_retry_enabled`: the operator kill-switch for the one automatic
/// reformat turn (`KEPIK_SUBAGENT_REPORT_RETRY=0`). Default ON.
pub(crate) fn report_retry_enabled(setting: Option<&str>) -> bool {
    !matches!(
        setting
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("0") | Some("false") | Some("no")
    )
}

/// The reformat turn's prompt, verbatim (`_refit`).
pub(crate) fn reformat_prompt() -> &'static str {
    "Your final reply did not use the required report format (no '## Answer' \
     section). Re-render your result as your final message: Markdown, exactly \
     these sections in order — ## Answer, ## Evidence, ## Artifacts, \
     ## Confidence, ## Open questions. Carry over your findings; do not redo \
     work. Only the report, nothing else."
}

/// The reformat turn runs with `min(4, steps_cap)` max steps.
pub(crate) fn reformat_steps_cap(steps_cap: usize) -> usize {
    steps_cap.min(4)
}

/// `_distilled_report`: the ONLY text that enters the parent context from a
/// completed child — Answer (capped), Confidence, Open questions, plus
/// pointers. Evidence/Artifacts stay behind the full-report pointer.
pub(crate) fn distilled_report(handle: &str, parsed: &[(String, String)], path: &str) -> String {
    let section = |name: &str| -> Option<&str> {
        parsed
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, body)| body.as_str())
    };
    let answer = section("answer").unwrap_or("(no answer provided)");
    let mut out = String::new();
    if path.is_empty() {
        out.push_str(&format!(
            "subagent {handle} completed report (distilled — full report: on disk):\n\n"
        ));
    } else {
        out.push_str(&format!(
            "subagent {handle} completed report (distilled — full report: {path}):\n\n"
        ));
    }
    // Answer: capped inline with the elision marker; full text stays in the
    // report file.
    let char_count = answer.chars().count();
    if char_count > ANSWER_INLINE_CAP {
        let head: String = answer.chars().take(ANSWER_INLINE_CAP).collect();
        let grouped = fmt_grouped(char_count);
        out.push_str(&format!(
            "## Answer\n{head}\n…[answer truncated: {grouped} chars total — full text in the report]\n"
        ));
    } else {
        out.push_str(&format!("## Answer\n{answer}\n"));
    }
    // Confidence and Open questions ride inline (they are short by design).
    if let Some(confidence) = section("confidence") {
        out.push_str(&format!("\n## Confidence\n{confidence}\n"));
    }
    if let Some(open) = section("open questions") {
        out.push_str(&format!("\n## Open questions\n{open}\n"));
    }
    // Artifacts: one-line pointers, 400-capped.
    if let Some(artifacts) = section("artifacts") {
        let line: String = artifacts
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let mut line = line.chars().take(ARTIFACT_LINE_CAP).collect::<String>();
        if artifacts.chars().count() > ARTIFACT_LINE_CAP {
            line.push('…');
        }
        if line.is_empty() {
            out.push_str("\n## Artifacts\n(none)\n");
        } else {
            out.push_str(&format!("\nArtifacts (pointers): {line}\n"));
        }
    }
    // Evidence NEVER rides inline — the pointer line is the whole point.
    out.push_str(
        "\n(Evidence and full section bodies live in the report file — read it if you need the citations.)\n",
    );
    out
}

/// The capped raw fallback (`_report_reply` failed-contract route): head
/// summary, tail conclusions, a thousands-grouped truncation marker, and the
/// on-disk pointer. Full text always stays behind the `read()`-able path.
pub(crate) fn capped_report_fallback(handle: &str, result: &str, path: &str) -> String {
    let char_count = result.chars().count();
    let body = if char_count > REPORT_FALLBACK_CAP {
        let head_chars = REPORT_FALLBACK_CAP / 2;
        let tail_chars = REPORT_FALLBACK_CAP - head_chars;
        let head: String = result.chars().take(head_chars).collect();
        let tail: String = result.chars().skip(char_count - tail_chars).collect();
        let elided = char_count - REPORT_FALLBACK_CAP;
        format!(
            "{head}\n[report truncated: {} chars total; {} middle chars elided]\n{tail}",
            fmt_grouped(char_count),
            fmt_grouped(elided)
        )
    } else {
        result.to_owned()
    };
    let mut out = format!(
        "subagent {handle} completed report (no structured sections — raw reply):\n\n{body}"
    );
    if !path.is_empty() {
        out.push_str(&format!("\n(Full report: {path})"));
    }
    out
}

/// The accepted outcome of the h128 fold.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReportOutcome {
    pub parsed: Option<Vec<(String, String)>>,
    /// The accepted reply (post-reformat when the reformat turn was accepted).
    pub reply: String,
    pub reformatted: bool,
    pub contract_ok: bool,
    /// What the parent wait surface serves: the distilled view when the
    /// contract held, else the capped raw route.
    pub parent_view: String,
}

/// The h128 fold: parse the reply; an honest reply without `## Answer` gets
/// ONE bounded reformat turn (the caller injects the single chat step); then
/// either the distilled view or the capped fallback. An error-looking reply
/// never distills and never burns the reformat turn (P6 — salvage is the
/// sibling fold's job).
pub(crate) fn evaluate_report(
    handle: &str,
    reply: &str,
    steps_cap: usize,
    retry_setting: Option<&str>,
    report_path: &str,
    reformat: &mut dyn FnMut(&str, usize) -> String,
) -> ReportOutcome {
    // P6: an error-looking reply never distills and never burns the turn.
    if super::salvage::looks_like_error(reply) {
        return ReportOutcome {
            parsed: None,
            reply: reply.to_owned(),
            reformatted: false,
            contract_ok: false,
            parent_view: reply.to_owned(),
        };
    }
    let mut reply = reply.to_owned();
    let mut reformatted = false;
    if parse_report(&reply).is_none() && report_retry_enabled(retry_setting) {
        let second = reformat(reformat_prompt(), reformat_steps_cap(steps_cap));
        // The reformat turn is only accepted when it is BOTH honest and
        // well-formed: an error-looking (or empty) second reply is not a
        // deliverable — the oracle requires `reply2 and not
        // _looks_like_error(reply2)` before it even parses it, so a 502 that
        // happens to contain an `## Answer` heading can never be canonized
        // as the child's result.
        if !super::salvage::looks_like_error(&second) && parse_report(&second).is_some() {
            reply = second;
            reformatted = true;
        }
    }
    match parse_report(&reply) {
        Some(parsed) => {
            let parent_view = distilled_report(handle, &parsed, report_path);
            ReportOutcome {
                parsed: Some(parsed),
                reply,
                reformatted,
                contract_ok: true,
                parent_view,
            }
        }
        None => {
            let parent_view = capped_report_fallback(handle, &reply, report_path);
            ReportOutcome {
                parsed: None,
                reply,
                reformatted,
                contract_ok: false,
                parent_view,
            }
        }
    }
}

/// Thousands-grouping for the Python `{n:,}` counters the truncation markers
/// use (e.g. `7,000`, `1,234,567`).
pub(crate) fn fmt_grouped(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (index, ch) in s.chars().enumerate() {
        if index > 0 && (s.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

// ===========================================================================
// Sub-Agents vNext — Evidence-Carrying Report Verification
// ===========================================================================

/// Minimum hex prefix length accepted for a SHA-256 digest in an inline
/// `[file:... sha256:...]` evidence anchor (8 hex chars = 32 bits minimum,
/// up to full 64 hex chars).
pub(crate) const MIN_SHA256_PREFIX_LEN: usize = 8;

/// Matches inline evidence anchors:
/// - `[file:<path>:<start>-<end> sha256:<hex>]`
/// - `[file:<path>:<line> sha256:<hex>]`
/// - `[file:<path>:<start>-<end> sha256:<hex> receipt:<id>]`
/// - `[file:<path>:<start>-<end> receipt:<id>]`
static EVIDENCE_ANCHOR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[file:([^\s:\]]+):(\d+)(?:-(\d+))?([^\]]*)\]")
        .expect("evidence anchor regex is a compile-time constant")
});

/// A parsed structured evidence reference extracted from a subagent report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EvidenceRef {
    /// Normalized workspace-relative file path.
    pub path: String,
    /// 1-indexed inclusive start line.
    pub start_line: usize,
    /// 1-indexed inclusive end line (`>= start_line`).
    pub end_line: usize,
    /// Expected lowercase hex SHA-256 digest (full 64 chars or >= 8 char
    /// prefix) over the cited line span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Optional durable tool/test receipt ID backing this claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
}

/// Reason a single [`EvidenceRef`] or report failed deterministic verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum EvidenceVerificationFailure {
    #[error("report contains no evidence references; unbacked claims cannot be accepted")]
    MissingEvidenceRefs,
    #[error("evidence anchor '{raw}' is malformed: {reason}")]
    MalformedAnchor { raw: String, reason: String },
    #[error("evidence path '{path}' escapes workspace root or is invalid")]
    InvalidPath { path: String },
    #[error("evidence span {start_line}-{end_line} for '{path}' is invalid (expected 1 <= start <= end)")]
    InvalidLineSpan {
        path: String,
        start_line: usize,
        end_line: usize,
    },
    #[error("evidence ref for '{path}:{start_line}-{end_line}' has neither sha256 digest nor receipt id")]
    UnbackedRef {
        path: String,
        start_line: usize,
        end_line: usize,
    },
    #[error("evidence file '{path}' could not be read: {reason}")]
    FileUnreadable { path: String, reason: String },
    #[error("evidence span {start_line}-{end_line} exceeds '{path}' line count ({total_lines})")]
    SpanOutOfBounds {
        path: String,
        start_line: usize,
        end_line: usize,
        total_lines: usize,
    },
    #[error(
        "sha256 mismatch for '{path}:{start_line}-{end_line}': expected prefix '{expected}', actual '{actual}'"
    )]
    DigestMismatch {
        path: String,
        start_line: usize,
        end_line: usize,
        expected: String,
        actual: String,
    },
    #[error("receipt '{receipt_id}' cited for '{path}:{start_line}-{end_line}' is not in verified receipts")]
    UnknownReceipt {
        path: String,
        start_line: usize,
        end_line: usize,
        receipt_id: String,
    },
}

/// Journal-friendly per-reference verification verdict (`subagent_finish.evidence_refs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct VerifiedEvidenceRef {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<EvidenceVerificationFailure>,
}

/// Deterministic report verification outcome returned before parent admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EvidenceVerificationReport {
    pub refs: Vec<VerifiedEvidenceRef>,
    pub verified_count: usize,
    pub unverified_count: usize,
    pub failures: Vec<EvidenceVerificationFailure>,
}

impl EvidenceVerificationReport {
    pub(crate) fn is_accepted(&self) -> bool {
        self.failures.is_empty() && self.verified_count > 0 && self.unverified_count == 0
    }
}

/// Canonical SHA-256 hex digest of a 1-indexed inclusive line span of `content`.
///
/// Lines are split via `.lines()` and rejoined with `"\n"` so CRLF vs LF
/// differences do not cause spurious mismatches while preserving exact line
/// content. Returns `None` if `start_line == 0`, `end_line < start_line`, or
/// `end_line` exceeds the file's line count.
pub(crate) fn compute_span_sha256(
    content: &str,
    start_line: usize,
    end_line: usize,
) -> Option<String> {
    if start_line == 0 || end_line < start_line {
        return None;
    }
    let lines: Vec<&str> = content.lines().collect();
    if end_line > lines.len() {
        return None;
    }
    let slice = lines[start_line - 1..end_line].join("\n");
    Some(format!("{:x}", Sha256::digest(slice.as_bytes())))
}

/// Normalize a workspace-relative evidence path. Rejects absolute paths,
/// parent-directory traversal (`..`), NUL bytes, and empty paths.
fn normalize_evidence_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if !s.is_empty() {
                    parts.push(s.to_owned());
                }
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn is_valid_sha256_hex(hex: &str) -> bool {
    (MIN_SHA256_PREFIX_LEN..=64).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parse all inline `[file:<path>:<start>(-<end>)? ...]` anchors from report
/// text. Returns `(parsed_refs, parse_failures)` deterministically in document
/// order.
pub(crate) fn parse_evidence_refs(
    text: &str,
) -> (Vec<EvidenceRef>, Vec<EvidenceVerificationFailure>) {
    let mut refs = Vec::new();
    let mut failures = Vec::new();

    for caps in EVIDENCE_ANCHOR_RE.captures_iter(text) {
        let raw_anchor = caps.get(0).map_or("", |m| m.as_str()).to_owned();
        let raw_path = caps.get(1).map_or("", |m| m.as_str());
        let start_str = caps.get(2).map_or("", |m| m.as_str());
        let end_str = caps.get(3).map_or(start_str, |m| m.as_str());
        let attrs = caps.get(4).map_or("", |m| m.as_str());

        let Some(norm_path) = normalize_evidence_path(raw_path) else {
            failures.push(EvidenceVerificationFailure::InvalidPath {
                path: raw_path.to_owned(),
            });
            continue;
        };

        let Ok(start_line) = start_str.parse::<usize>() else {
            failures.push(EvidenceVerificationFailure::MalformedAnchor {
                raw: raw_anchor,
                reason: "invalid start line".to_owned(),
            });
            continue;
        };
        let Ok(end_line) = end_str.parse::<usize>() else {
            failures.push(EvidenceVerificationFailure::MalformedAnchor {
                raw: raw_anchor,
                reason: "invalid end line".to_owned(),
            });
            continue;
        };
        if start_line == 0 || end_line < start_line {
            failures.push(EvidenceVerificationFailure::InvalidLineSpan {
                path: norm_path,
                start_line,
                end_line,
            });
            continue;
        }

        let mut sha256: Option<String> = None;
        let mut receipt_id: Option<String> = None;
        let mut malformed_attr: Option<String> = None;

        for token in attrs.split_whitespace() {
            if let Some(hex) = token.strip_prefix("sha256:") {
                let lower = hex.to_ascii_lowercase();
                if !is_valid_sha256_hex(&lower) {
                    malformed_attr = Some(format!(
                        "invalid sha256 digest '{hex}' (expected {MIN_SHA256_PREFIX_LEN}-64 hex chars)"
                    ));
                    break;
                }
                sha256 = Some(lower);
            } else if let Some(id) = token.strip_prefix("receipt:") {
                if id.is_empty() {
                    malformed_attr = Some("empty receipt id".to_owned());
                    break;
                }
                receipt_id = Some(id.to_owned());
            } else {
                malformed_attr = Some(format!("unexpected attribute '{token}'"));
                break;
            }
        }

        if let Some(reason) = malformed_attr {
            failures.push(EvidenceVerificationFailure::MalformedAnchor {
                raw: raw_anchor,
                reason,
            });
            continue;
        }

        if sha256.is_none() && receipt_id.is_none() {
            failures.push(EvidenceVerificationFailure::UnbackedRef {
                path: norm_path,
                start_line,
                end_line,
            });
            continue;
        }

        refs.push(EvidenceRef {
            path: norm_path,
            start_line,
            end_line,
            sha256,
            receipt_id,
        });
    }

    (refs, failures)
}

/// Verify a list of [`EvidenceRef`] entries deterministically against an
/// injectable file reader and known-verified receipt set.
///
/// - When `require_at_least_one` is `true` and `refs` is empty (and no prior
///   parse failures were recorded), returns [`EvidenceVerificationFailure::MissingEvidenceRefs`].
/// - Every `EvidenceRef` with a `sha256` must match the exact SHA-256 of the
///   cited line span in the workspace (prefix match permitted for digests of
///   length `8..=64`).
/// - Every `EvidenceRef` with a `receipt_id` must appear in `verified_receipts`.
/// - Fails closed on missing files, unreadable files, out-of-bounds spans,
///   mismatched digests, or unknown receipt IDs.
pub(crate) fn verify_evidence_refs<F>(
    refs: &[EvidenceRef],
    verified_receipts: &BTreeSet<String>,
    require_at_least_one: bool,
    mut read_file: F,
) -> Result<EvidenceVerificationReport, EvidenceVerificationReport>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let mut verified_refs = Vec::with_capacity(refs.len());
    let mut failures = Vec::new();
    let mut verified_count = 0usize;
    let mut unverified_count = 0usize;

    if refs.is_empty() && require_at_least_one {
        failures.push(EvidenceVerificationFailure::MissingEvidenceRefs);
        return Err(EvidenceVerificationReport {
            refs: verified_refs,
            verified_count: 0,
            unverified_count: 0,
            failures,
        });
    }

    for ev in refs {
        let Some(norm_path) = normalize_evidence_path(&ev.path) else {
            let err = EvidenceVerificationFailure::InvalidPath {
                path: ev.path.clone(),
            };
            failures.push(err.clone());
            unverified_count += 1;
            verified_refs.push(VerifiedEvidenceRef {
                path: ev.path.clone(),
                start_line: ev.start_line,
                end_line: ev.end_line,
                expected_sha256: ev.sha256.clone(),
                actual_sha256: None,
                receipt_id: ev.receipt_id.clone(),
                verified: false,
                failure: Some(err),
            });
            continue;
        };

        if ev.start_line == 0 || ev.end_line < ev.start_line {
            let err = EvidenceVerificationFailure::InvalidLineSpan {
                path: norm_path.clone(),
                start_line: ev.start_line,
                end_line: ev.end_line,
            };
            failures.push(err.clone());
            unverified_count += 1;
            verified_refs.push(VerifiedEvidenceRef {
                path: norm_path,
                start_line: ev.start_line,
                end_line: ev.end_line,
                expected_sha256: ev.sha256.clone(),
                actual_sha256: None,
                receipt_id: ev.receipt_id.clone(),
                verified: false,
                failure: Some(err),
            });
            continue;
        }

        if ev.sha256.is_none() && ev.receipt_id.is_none() {
            let err = EvidenceVerificationFailure::UnbackedRef {
                path: norm_path.clone(),
                start_line: ev.start_line,
                end_line: ev.end_line,
            };
            failures.push(err.clone());
            unverified_count += 1;
            verified_refs.push(VerifiedEvidenceRef {
                path: norm_path,
                start_line: ev.start_line,
                end_line: ev.end_line,
                expected_sha256: None,
                actual_sha256: None,
                receipt_id: None,
                verified: false,
                failure: Some(err),
            });
            continue;
        }

        // Check receipt membership first if cited.
        if let Some(receipt_id) = &ev.receipt_id {
            if !verified_receipts.contains(receipt_id) {
                let err = EvidenceVerificationFailure::UnknownReceipt {
                    path: norm_path.clone(),
                    start_line: ev.start_line,
                    end_line: ev.end_line,
                    receipt_id: receipt_id.clone(),
                };
                failures.push(err.clone());
                unverified_count += 1;
                verified_refs.push(VerifiedEvidenceRef {
                    path: norm_path,
                    start_line: ev.start_line,
                    end_line: ev.end_line,
                    expected_sha256: ev.sha256.clone(),
                    actual_sha256: None,
                    receipt_id: Some(receipt_id.clone()),
                    verified: false,
                    failure: Some(err),
                });
                continue;
            }
        }

        // Check file digest if cited.
        let mut actual_sha256: Option<String> = None;
        if let Some(expected_raw) = &ev.sha256 {
            let expected = expected_raw.to_ascii_lowercase();
            if !is_valid_sha256_hex(&expected) {
                let err = EvidenceVerificationFailure::MalformedAnchor {
                    raw: format!("{norm_path}:{}-{} sha256:{expected_raw}", ev.start_line, ev.end_line),
                    reason: format!(
                        "invalid sha256 digest '{expected_raw}' (expected {MIN_SHA256_PREFIX_LEN}-64 hex chars)"
                    ),
                };
                failures.push(err.clone());
                unverified_count += 1;
                verified_refs.push(VerifiedEvidenceRef {
                    path: norm_path,
                    start_line: ev.start_line,
                    end_line: ev.end_line,
                    expected_sha256: Some(expected),
                    actual_sha256: None,
                    receipt_id: ev.receipt_id.clone(),
                    verified: false,
                    failure: Some(err),
                });
                continue;
            }

            let content = match read_file(&norm_path) {
                Ok(text) => text,
                Err(reason) => {
                    let err = EvidenceVerificationFailure::FileUnreadable {
                        path: norm_path.clone(),
                        reason,
                    };
                    failures.push(err.clone());
                    unverified_count += 1;
                    verified_refs.push(VerifiedEvidenceRef {
                        path: norm_path,
                        start_line: ev.start_line,
                        end_line: ev.end_line,
                        expected_sha256: Some(expected),
                        actual_sha256: None,
                        receipt_id: ev.receipt_id.clone(),
                        verified: false,
                        failure: Some(err),
                    });
                    continue;
                }
            };

            let total_lines = content.lines().count();
            let Some(actual) = compute_span_sha256(&content, ev.start_line, ev.end_line) else {
                let err = EvidenceVerificationFailure::SpanOutOfBounds {
                    path: norm_path.clone(),
                    start_line: ev.start_line,
                    end_line: ev.end_line,
                    total_lines,
                };
                failures.push(err.clone());
                unverified_count += 1;
                verified_refs.push(VerifiedEvidenceRef {
                    path: norm_path,
                    start_line: ev.start_line,
                    end_line: ev.end_line,
                    expected_sha256: Some(expected),
                    actual_sha256: None,
                    receipt_id: ev.receipt_id.clone(),
                    verified: false,
                    failure: Some(err),
                });
                continue;
            };

            if !actual.starts_with(&expected) {
                let err = EvidenceVerificationFailure::DigestMismatch {
                    path: norm_path.clone(),
                    start_line: ev.start_line,
                    end_line: ev.end_line,
                    expected: expected.clone(),
                    actual: actual.clone(),
                };
                failures.push(err.clone());
                unverified_count += 1;
                verified_refs.push(VerifiedEvidenceRef {
                    path: norm_path,
                    start_line: ev.start_line,
                    end_line: ev.end_line,
                    expected_sha256: Some(expected),
                    actual_sha256: Some(actual),
                    receipt_id: ev.receipt_id.clone(),
                    verified: false,
                    failure: Some(err),
                });
                continue;
            }
            actual_sha256 = Some(actual);
        }

        verified_count += 1;
        verified_refs.push(VerifiedEvidenceRef {
            path: norm_path,
            start_line: ev.start_line,
            end_line: ev.end_line,
            expected_sha256: ev.sha256.as_ref().map(|s| s.to_ascii_lowercase()),
            actual_sha256,
            receipt_id: ev.receipt_id.clone(),
            verified: true,
            failure: None,
        });
    }

    let report = EvidenceVerificationReport {
        refs: verified_refs,
        verified_count,
        unverified_count,
        failures,
    };
    if report.failures.is_empty() {
        Ok(report)
    } else {
        Err(report)
    }
}

/// End-to-end deterministic report verification against an on-disk workspace
/// root and verified receipt set.
///
/// Parses inline `[file:...]` anchors from `report_text`, rejects symlinks and
/// workspace-escaping paths, computes SHA-256 digests over cited line spans, and
/// returns `Ok(report)` only when every anchor is backed and verified (and at
/// least one anchor exists when `require_at_least_one` is `true`).
pub(crate) fn verify_report_against_workspace(
    report_text: &str,
    workspace_root: &Path,
    verified_receipts: &BTreeSet<String>,
    require_at_least_one: bool,
) -> Result<EvidenceVerificationReport, EvidenceVerificationReport> {
    let (parsed_refs, parse_failures) = parse_evidence_refs(report_text);
    let canonical_root = match fs::canonicalize(workspace_root) {
        Ok(root) => root,
        Err(err) => {
            let mut failures = parse_failures;
            failures.push(EvidenceVerificationFailure::FileUnreadable {
                path: ".".to_owned(),
                reason: err.to_string(),
            });
            return Err(EvidenceVerificationReport {
                refs: Vec::new(),
                verified_count: 0,
                unverified_count: failures.len(),
                failures,
            });
        }
    };

    let result = verify_evidence_refs(
        &parsed_refs,
        verified_receipts,
        require_at_least_one && parse_failures.is_empty(),
        |rel_path| {
            let full = canonical_root.join(rel_path);
            // Reject symlinked target and ensure canonical target remains inside root.
            let sym_meta = fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
            if !sym_meta.file_type().is_file() {
                return Err("target is not a regular file".to_owned());
            }
            let canon = fs::canonicalize(&full).map_err(|e| e.to_string())?;
            if !canon.starts_with(&canonical_root) {
                return Err("resolved path escapes workspace root".to_owned());
            }
            fs::read_to_string(&canon).map_err(|e| e.to_string())
        },
    );

    if parse_failures.is_empty() {
        return result;
    }

    let mut report = match result {
        Ok(r) | Err(r) => r,
    };
    let extra = parse_failures.len();
    let mut combined = parse_failures;
    combined.extend(report.failures);
    report.failures = combined;
    report.unverified_count += extra;
    Err(report)
}
