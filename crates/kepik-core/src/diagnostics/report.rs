//! GitHub-issue-ready report for a failed or stuck session.
//!
//! The module is deliberately inert: it turns journal metadata into (a) a
//! Markdown body and (b) a prefilled `github.com/dy2is/kepik/issues/new` URL.
//! It performs no network call, reads no credential, and submits nothing — the
//! user reviews the text and decides whether to open the link.
//!
//! # Allowlist, not scrubbing
//!
//! The report is NOT produced by running [`redact_for_diagnostics`] over raw
//! journal text. That function misses short passwords, connection strings,
//! e-mail addresses, absolute paths, and never inspects payload *keys*. Instead
//! every field below is parsed out of the journal rows and formatted
//! individually; anything not named here never enters the body:
//!
//! | field | source | rule |
//! |---|---|---|
//! | `version`, `arch` | caller | flattened, bounded |
//! | `os` | caller | mapped to `windows` / `linux` / `macos` / `unknown` |
//! | `model_family` | `model` | text before the first `:` or `/`; the rest is dropped |
//! | `event_count` | `events.len()` | number |
//! | `last_turn_end` | last `turn_end` row | `reason` only, redacted, 120 chars max |
//! | `last_error` | last `error` row | `stage` + `classification` only (never the message) |
//! | `last_rows` | last 50 rows | one compact line: `n<first>..n<last>: kind,kind,…` |
//! | `session_fingerprint` | `session_id` | FNV-1a 32, 8 lowercase hex chars |
//!
//! Prompts, tool arguments, tool results, payload values, payload keys, `cwd`,
//! absolute paths, timestamps, and provider names are never emitted.
//!
//! # Fail-closed gate
//!
//! After the Markdown is assembled it is checked with BOTH
//! [`contains_secret_pattern`] and [`redact_for_diagnostics`]. The two
//! detectors provably disagree on some inputs, so either one firing means the
//! report is [`ReportOutcome::Refused`]: no Markdown and no URL are returned.
//!
//! The URL body is percent-encoded locally (unreserved set only) and capped at
//! [`MAX_URL_BODY_CHARS`] with an explicit marker. The security notice sits at
//! the TOP of the body because truncation removes the tail.

use crate::journal::JournalEvent;
use crate::storage::redaction::{contains_secret_pattern, redact_for_diagnostics};
use serde_json::{json, Value};

/// Base URL of the Kepik issue tracker. Nothing here ever contacts it.
pub const ISSUE_NEW_URL: &str = "https://github.com/dy2is/kepik/issues/new";

/// Ceiling for the percent-encoded `body=` query value, in characters.
pub const MAX_URL_BODY_CHARS: usize = 4000;

/// Number of journal rows the tail keeps (numbers and kinds only).
pub const MAX_JOURNAL_ROWS: usize = 50;

/// Ceiling for the last `turn_end` reason, in characters.
pub const MAX_REASON_CHARS: usize = 120;

/// Labels the prefilled issue carries. They must exist on the repository: an
/// unknown label can make GitHub answer `404` instead of opening the form.
const ISSUE_LABELS: &str = "session-report,bug";

/// The issue form the prefilled URL opens. It must exist on the default branch;
/// form fields are prefilled by their `id`.
const ISSUE_TEMPLATE: &str = "bug_report.yml";

/// Marker appended when the encoded body hits [`MAX_URL_BODY_CHARS`].
const TRUNCATION_MARKER: &str = "… [truncated]";

const MAX_VERSION_CHARS: usize = 48;
const MAX_ARCH_CHARS: usize = 32;
const MAX_MODEL_FAMILY_CHARS: usize = 40;
const MAX_KIND_CHARS: usize = 48;
const MAX_ERROR_FIELD_CHARS: usize = 64;

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

/// Kept at the top of the body so truncation can never remove it.
const NOTICE: &str = concat!(
    "> Generated locally by Kepik — **nothing was sent**. No prompts, tool results,\n",
    "> file paths or timestamps.",
);

const REFUSED_PATTERN: &str =
    "fail-closed: assembled report still matches a credential pattern, so nothing was emitted";

const REFUSED_UNSTABLE: &str =
    "fail-closed: assembled report is not stable under diagnostics redaction, so nothing was emitted";

/// The facts a caller can supply without handing over session content.
#[derive(Debug, Clone, Copy)]
pub struct ReportInput<'a> {
    pub version: &'a str,
    pub os: &'a str,
    pub arch: &'a str,
    pub model: &'a str,
    pub session_id: &'a str,
    pub events: &'a [JournalEvent],
}

/// Either a finished, safe report or the fail-closed refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportOutcome {
    Ready { markdown: String, issue_url: String },
    Refused { reason: String },
}

/// Builds the report. Pure: no I/O, no clock, no environment, no network.
pub fn build(input: ReportInput<'_>) -> ReportOutcome {
    let facts = Facts::from_input(&input);
    let markdown = facts.render();

    // Fail closed BEFORE any URL exists: both detectors must agree the body is
    // clean, and they disagree on some inputs, so both are consulted.
    if contains_secret_pattern(&markdown) {
        return ReportOutcome::Refused {
            reason: REFUSED_PATTERN.to_owned(),
        };
    }
    if redact_for_diagnostics(&markdown) != markdown {
        return ReportOutcome::Refused {
            reason: REFUSED_UNSTABLE.to_owned(),
        };
    }

    let issue_url = facts.issue_url(&markdown);
    ReportOutcome::Ready {
        markdown,
        issue_url,
    }
}

/// One `error` row reduced to the two fields the allowlist keeps.
#[derive(Debug, Clone)]
struct ErrorFacts {
    stage: Option<String>,
    classification: Option<String>,
}

/// One journal row reduced to its number and kind. Payloads never travel.
#[derive(Debug, Clone)]
struct RowFacts {
    n: u64,
    kind: String,
}

/// Everything that is allowed to leave the process.
#[derive(Debug, Clone)]
struct Facts {
    version: String,
    os: &'static str,
    arch: String,
    model_family: String,
    event_count: usize,
    last_turn_end: Option<String>,
    last_error: Option<ErrorFacts>,
    last_rows: Vec<RowFacts>,
    session_fingerprint: String,
}

impl Facts {
    fn from_input(input: &ReportInput<'_>) -> Self {
        Self {
            version: bound(&scalar(input.version), MAX_VERSION_CHARS),
            os: normalize_os(input.os),
            // Never case-fold free text: folding an `AKIA…` value to lowercase
            // would destroy the detector match and publish the credential.
            arch: bound(&scalar(input.arch), MAX_ARCH_CHARS),
            model_family: model_family(input.model),
            event_count: input.events.len(),
            last_turn_end: last_turn_end(input.events),
            last_error: last_error(input.events),
            last_rows: last_rows(input.events),
            session_fingerprint: session_fingerprint(input.session_id),
        }
    }

    /// A short notice, a two-column summary, then the machine-readable facts.
    ///
    /// The JSON is compact on purpose: GitHub rejects request targets over
    /// ~8 KB, so the percent-encoded `body` must stay well under that. A
    /// pretty-printed block would be truncated mid-value in the browser.
    fn render(&self) -> String {
        let mut out = String::with_capacity(1024);
        out.push_str(NOTICE);
        out.push_str("\n\n| Field | Value |\n|---|---|\n");
        out.push_str(&format!(
            "| Kepik | `{}` · `{}` / `{}` |\n",
            self.version, self.os, self.arch
        ));
        out.push_str(&format!("| Model | `{}` |\n", self.model_family));
        out.push_str(&format!("| Events | {} |\n", self.event_count));
        out.push_str(&format!(
            "| Last turn end | {} |\n",
            self.last_turn_end
                .as_deref()
                .map(|reason| format!("`{reason}`"))
                .unwrap_or_else(|| "none".to_owned())
        ));
        out.push_str(&format!(
            "| Last error | {} |\n",
            self.last_error
                .as_ref()
                .map(|error| format!(
                    "`{}` / `{}`",
                    error.stage.as_deref().unwrap_or("unknown"),
                    error.classification.as_deref().unwrap_or("unknown")
                ))
                .unwrap_or_else(|| "none".to_owned())
        ));
        out.push_str(&format!("| Session | `{}` |\n", self.session_fingerprint));
        out.push_str("\n<details><summary>Structured facts</summary>\n\n```json\n");
        out.push_str(&self.json_block());
        out.push_str("\n```\n\n</details>\n");
        out
    }

    fn json_block(&self) -> String {
        let facts = json!({
            "version": self.version.as_str(),
            "os": self.os,
            "arch": self.arch.as_str(),
            "model_family": self.model_family.as_str(),
            "event_count": self.event_count,
            "last_turn_end": self
                .last_turn_end
                .as_deref()
                .map(|reason| json!({ "reason": reason })),
            "last_error": self.last_error.as_ref().map(|error| json!({
                "stage": error.stage.as_deref(),
                "classification": error.classification.as_deref(),
            })),
            "session_fingerprint": self.session_fingerprint.as_str(),
            "journal_rows": self.journal_rows(),
        });
        // Plain strings and numbers always serialize; keep a valid object
        // rather than panicking if that ever changes.
        serde_json::to_string(&facts).unwrap_or_else(|_| "{}".to_owned())
    }

    /// The tail as one compact line: `n30..n79: meta,turn_start,…`.
    ///
    /// Row numbers are implicit but exact (position + first `n`), which keeps
    /// fifty rows inside a few hundred characters instead of a pretty table.
    fn journal_rows(&self) -> String {
        let (Some(first), Some(last)) = (self.last_rows.first(), self.last_rows.last()) else {
            return String::new();
        };
        let span = if first.n == last.n {
            format!("n{}", first.n)
        } else {
            format!("n{}..n{}", first.n, last.n)
        };
        let kinds: Vec<&str> = self.last_rows.iter().map(|row| row.kind.as_str()).collect();
        format!("{span}: {}", kinds.join(","))
    }

    /// Title is derived only from values already present in the gated body.
    fn title(&self) -> String {
        let reason = self.last_turn_end.as_deref().unwrap_or("no turn_end");
        format!(
            "[report] {reason} · {} · Kepik {}",
            self.model_family, self.version
        )
    }

    fn issue_url(&self, markdown: &str) -> String {
        let mut url = format!(
            "{ISSUE_NEW_URL}?template={}&title={}&labels={}",
            percent_encode(ISSUE_TEMPLATE),
            percent_encode(&self.title()),
            percent_encode(ISSUE_LABELS)
        );
        // Form fields are prefilled by their `id`; a dropdown takes the exact
        // option label, so an unknown platform is omitted rather than guessed.
        if let Some(platform) = self.platform() {
            url.push_str("&platform=");
            url.push_str(&percent_encode(platform));
        }
        url.push_str("&version=");
        url.push_str(&percent_encode(&self.version));
        url.push_str("&model=");
        url.push_str(&percent_encode(&self.model_family));
        url.push_str("&issue=");
        url.push_str(&percent_encode(&self.summary()));
        url.push_str("&logs=");
        url.push_str(&encode_body_capped(markdown));
        url
    }

    fn platform(&self) -> Option<&'static str> {
        match self.os {
            "windows" => Some("Windows"),
            "linux" => Some("Linux"),
            "macos" => Some("macOS"),
            _ => None,
        }
    }

    /// One line for the form's required `Issue` field, so the operator does not
    /// have to restate facts the report already carries.
    fn summary(&self) -> String {
        let reason = self.last_turn_end.as_deref().unwrap_or("no turn_end row");
        let error = self
            .last_error
            .as_ref()
            .map(|error| {
                format!(
                    "{} / {}",
                    error.stage.as_deref().unwrap_or("unknown"),
                    error.classification.as_deref().unwrap_or("unknown")
                )
            })
            .unwrap_or_else(|| "none".to_owned());
        format!("The last turn ended with `{reason}`. The last error came from `{error}`.")
    }
}

/// Last recorded `turn_end` row, reduced to a redacted `reason`.
fn last_turn_end(events: &[JournalEvent]) -> Option<String> {
    let event = events
        .iter()
        .rev()
        .find(|event| event.kind() == Some("turn_end"))?;
    let raw = event
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // The reason is free text, so it is the one field that is scrubbed — after
    // being flattened to a single line, then bounded to the allowlist ceiling.
    let scrubbed = redact_for_diagnostics(&one_line(raw));
    Some(bound(&scalar(&scrubbed), MAX_REASON_CHARS))
}

/// Last recorded `error` row: `stage` and `classification` only. The message
/// carries paths, hostnames, and URLs, so it is never read.
fn last_error(events: &[JournalEvent]) -> Option<ErrorFacts> {
    let event = events
        .iter()
        .rev()
        .find(|event| event.kind() == Some("error"))?;
    Some(ErrorFacts {
        stage: text_field(event, "stage"),
        classification: text_field(event, "classification"),
    })
}

fn text_field(event: &JournalEvent, key: &str) -> Option<String> {
    let value = event.get(key).and_then(Value::as_str)?;
    Some(bound(&scalar(value), MAX_ERROR_FIELD_CHARS))
}

/// Last [`MAX_JOURNAL_ROWS`] rows in journal order, reduced to `{n, kind}`.
fn last_rows(events: &[JournalEvent]) -> Vec<RowFacts> {
    let start = events.len().saturating_sub(MAX_JOURNAL_ROWS);
    events[start..]
        .iter()
        .enumerate()
        .map(|(offset, event)| RowFacts {
            // Fall back to the row's position when the journal has no `n`.
            n: event.n().unwrap_or((start + offset) as u64),
            kind: bound(&scalar(event.kind().unwrap_or_default()), MAX_KIND_CHARS),
        })
        .collect()
}

/// `model_family` keeps only the text before the first `:` or `/`, because the
/// raw id (e.g. `ft:gpt-4o:acme-internal::9xYz`) names the customer.
fn model_family(model: &str) -> String {
    let flat = scalar(model);
    let family = flat
        .split([':', '/'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    if family.is_empty() {
        return "unknown".to_owned();
    }
    bound(&family, MAX_MODEL_FAMILY_CHARS)
}

/// The allowlist keeps exactly three OS values, so nothing else can carry text.
fn normalize_os(os: &str) -> &'static str {
    let lower = os.trim().to_ascii_lowercase();
    // `darwin` contains `win`: check Apple first, or a Mac is reported as
    // Windows. `osx` covers the legacy spelling.
    if lower.contains("darwin") || lower.contains("mac") || lower.contains("osx") {
        "macos"
    } else if lower.contains("win") {
        "windows"
    } else if lower.contains("linux") {
        "linux"
    } else {
        "unknown"
    }
}

/// Stable 8-hex-char fingerprint. FNV-1a is local on purpose: no dependency,
/// no cryptographic claim, and the raw session id never leaves the process.
fn session_fingerprint(session_id: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in session_id.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

/// Collapses whitespace so a multi-line value cannot break the 3-line summary
/// or smuggle a fenced block into the Markdown.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Flattened, trimmed, and never empty.
fn scalar(text: &str) -> String {
    let flat = one_line(text);
    let trimmed = flat.trim();
    if trimmed.is_empty() {
        "unknown".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Hard character ceiling, applied on char boundaries.
fn bound(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

/// RFC 3986 percent-encoding for the unreserved set only. Local on purpose:
/// the query has to be byte-exact and must not depend on a dependency's policy.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char);
            }
            _ => {
                out.push('%');
                out.push(HEX_UPPER[(byte >> 4) as usize] as char);
                out.push(HEX_UPPER[(byte & 0x0f) as usize] as char);
            }
        }
    }
    out
}

/// Encodes the body and caps the encoded value at [`MAX_URL_BODY_CHARS`],
/// appending an explicit marker inside the budget. The marker is placed after
/// the cut, so the encoded value never exceeds the ceiling and never ends in a
/// half-written `%XX` escape.
fn encode_body_capped(body: &str) -> String {
    let encoded = percent_encode(body);
    if encoded.len() <= MAX_URL_BODY_CHARS {
        return encoded;
    }
    let marker = percent_encode(TRUNCATION_MARKER);
    let budget = MAX_URL_BODY_CHARS.saturating_sub(marker.len());
    let cut = escape_safe_cut(&encoded, budget);
    let mut out = encoded[..cut].to_owned();
    out.push_str(&marker);
    out
}

/// Walks the cut point back so it never splits a `%XX` escape.
fn escape_safe_cut(encoded: &str, budget: usize) -> usize {
    let bytes = encoded.as_bytes();
    let mut cut = budget.min(encoded.len());
    while cut > 0 {
        if cut >= 1 && bytes[cut - 1] == b'%' {
            cut -= 1;
        } else if cut >= 2 && bytes[cut - 2] == b'%' {
            cut -= 2;
        } else {
            break;
        }
    }
    cut
}
