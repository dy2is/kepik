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
//! | `last_rows` | last 50 rows | `{"n": <index>, "kind": "<kind>"}` only |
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
    "> **Security notice — read before publishing.** This report was generated locally from\n",
    "> allowlisted journal metadata and nothing was sent anywhere. It contains no prompts, no\n",
    "> tool arguments, no tool results, no file paths, and no timestamps. Opening the prefilled\n",
    "> issue link is your decision: Kepik never posts it for you.",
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

    /// Three lines of human summary, then the allowlisted facts as JSON.
    fn render(&self) -> String {
        let version = self.version.as_str();
        let os = self.os;
        let arch = self.arch.as_str();
        let count = self.event_count;

        let mut out = String::with_capacity(1536);
        out.push_str(NOTICE);
        out.push_str("\n\n");
        let noun = if count == 1 { "event" } else { "events" };
        out.push_str(&format!(
            "1. Kepik `{version}` on `{os}`/`{arch}` logged {count} journal {noun}.\n"
        ));
        out.push_str("2. ");
        out.push_str(&self.turn_end_sentence());
        out.push('\n');
        out.push_str("3. ");
        out.push_str(&self.error_sentence());
        out.push_str("\n\n```json\n");
        out.push_str(&self.json_block());
        out.push_str("\n```\n");
        out
    }

    fn turn_end_sentence(&self) -> String {
        match &self.last_turn_end {
            Some(reason) => format!("The last turn ended with reason `{reason}`."),
            None => {
                "No `turn_end` row was recorded, so the session may be stuck mid-turn.".to_owned()
            }
        }
    }

    fn error_sentence(&self) -> String {
        match &self.last_error {
            Some(error) => {
                let stage = error.stage.as_deref().unwrap_or("unknown");
                let classification = error.classification.as_deref().unwrap_or("unknown");
                format!(
                    "The last error came from stage `{stage}` with classification `{classification}`."
                )
            }
            None => "No `error` row was recorded.".to_owned(),
        }
    }

    fn json_block(&self) -> String {
        let last_rows: Vec<Value> = self
            .last_rows
            .iter()
            .map(|row| json!({"n": row.n, "kind": row.kind.as_str()}))
            .collect();
        let last_turn_end = match &self.last_turn_end {
            Some(reason) => json!({ "reason": reason.as_str() }),
            None => Value::Null,
        };
        let last_error = match &self.last_error {
            Some(error) => json!({
                "stage": error.stage.as_deref(),
                "classification": error.classification.as_deref(),
            }),
            None => Value::Null,
        };
        let facts = json!({
            "version": self.version.as_str(),
            "os": self.os,
            "arch": self.arch.as_str(),
            "model_family": self.model_family.as_str(),
            "event_count": self.event_count,
            "last_turn_end": last_turn_end,
            "last_error": last_error,
            "last_rows": last_rows,
            "session_fingerprint": self.session_fingerprint.as_str(),
        });
        // Plain strings and numbers always serialize; keep a valid object
        // rather than panicking if that ever changes.
        serde_json::to_string_pretty(&facts).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Title is derived only from values already present in the gated body.
    fn title(&self) -> String {
        format!(
            "Kepik session report: {} on {} ({})",
            self.model_family, self.os, self.version
        )
    }

    fn issue_url(&self, markdown: &str) -> String {
        format!(
            "{ISSUE_NEW_URL}?title={}&body={}",
            percent_encode(&self.title()),
            encode_body_capped(markdown)
        )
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
