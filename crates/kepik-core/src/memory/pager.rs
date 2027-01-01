//! F4b — pure pager `materialize` port (history projection, probe-only).
//!
//! An exact, render-only port of Python `pager.materialize`
//! (`kern/pager.py:1028-1328`) over canonical journal events plus an INJECTED
//! scratch writer. It produces the append-only history messages (anchor head +
//! summary/facts + episodes + dialogue + volatile work-state tail); it does NOT
//! compose the StaticPrefix/VolatileTail (that is F4c) and it does NOT run
//! micro-compact or the degradation ladder (F4d).
//!
//! Staged-safety / purity (C13, I7, F4 origin gate):
//! * The journal is NEVER mutated — `materialize` takes `&[Value]` and only
//!   SELECTS byte ranges. Every offloaded body gets a VERIFIED content-addressed
//!   scratch pointer BEFORE replacement; a failed spill keeps the body inline
//!   (fail-open). The scratch writer is injected: this module performs no
//!   filesystem, journal, environment, health, or clock access itself.
//! * No effect path, no provider call, no memory write. `RejectingToolHost`
//!   stays the default engine host (untouched here).
//!
//! Intentional differences (documented in `docs/history/kern-python/RUST-PORT-STATUS.md`):
//! * Anchor/slate are INJECTED pre-rendered F3 blocks (`MaterializeInputs`)
//!   rather than rendered inline from a live session WorkState fold. Python
//!   renders them via `session`; Rust renders them via `TaskProjection` (F3) at
//!   the caller and injects the bytes. The rendered view is byte-identical for
//!   the seeded fixtures (F3 renderer parity).
//! * The internal dedup key uses SHA-256 (already a dependency) instead of
//!   Python's MD5 (`_rhash`, `pager.py:459`). The key is INTERNAL and never
//!   rendered — only the first event number appears in the collapse stub — so
//!   the collapse DECISIONS (identical-text equality) are identical. The
//!   `len < 200 -> ""` short-body rule is preserved exactly. Zero new deps.
//! * `evidence_block`/`receipts` (`context.py:348`) is owned by the pure
//!   `memory::evidence` module (S1). `materialize` itself stays history-only:
//!   the assembled live path (`context_assembly`) renders the block after the
//!   dialogue and seats it as `Projection.evidence`; every F4b corpus fixture
//!   is all-resolved, so the oracle block renders `""` and no existing golden
//!   changes. The folded cutoff is shared through [`cutoff_n`] so the pager
//!   and the evidence seat can never drift.
//! * The window-scaled retention budget is the D4 intentional difference owned
//!   by `context_budget::ToolRetentionBudget` (F4a); this port consumes a
//!   `tool_budget` value and reproduces the fixed-budget parity floor exactly.
//! * Native tool receipts retain the full budgeted body. Identical read
//!   and discovery observations share the newest copy within the cutoff.
//!   Verified previews may trade repeated handle text for whole receipts
//!   within the same byte envelope and the unused inline allowance.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::memory::recall::tokenize;
use crate::memory::tool_retention::{select_inline_tool_results, spill_holds, STALE_MIN};

/// Inline squash head/tail window and big-body threshold (`pager.py:16-18`).
pub const HEAD: usize = 1500;
pub const TAIL: usize = 1500;
pub const BIG: usize = 4000;
/// The ONE ranked episode inline cap and per-index gist cap (`pager.py:238-239`).
pub const EPISODE_INLINE_CAP: usize = 1200;
pub const EPISODE_GIST_CAP: usize = 100;
/// Python's fixed inline budget (`pager.py:368`). The window-scaled derivation
/// is the D4 intentional difference (F4a governor); this is the parity default.
pub const RECENT_TOOL_BUDGET: u64 = 32000;

/// The honest missing-receipt placeholder (`pager.py:1487`). This projection
/// NEVER claims a missing receipt means the effect did not occur.
pub const NO_RECEIPT: &str = "No receipt recorded — this call may not have started, or it may have partially executed. Check the actual state before retrying; a blind retry could double the effect.";

/// Injected scratch writer (the caller performs all I/O at the boundary).
///
/// Mirrors `session.offload(tag, content)` (`journal.py:807-848`): content-
/// addressed `scratch/{tag}-{sha256(content)[:24]}.txt`, reusing the first
/// existing file. `stored_bytes` mirrors the `stat()` behind `_spill_holds`
/// (`pager.py:372-389`): the on-disk byte length, or `None` when missing. The
/// pure pager never touches the filesystem itself (C13/I7).
pub trait ScratchWriter {
    /// Offload `content` under `tag`; return the scratch path, or `None` on
    /// failure (fail-open: the body then stays inline).
    fn offload(&self, tag: &str, content: &str) -> Option<String>;
    /// On-disk byte length of a spill path, or `None` when the file is missing.
    fn stored_bytes(&self, path: &str) -> Option<u64>;

    /// Confirm the session can still read this exact content address.
    fn verified_source(&self, _handle: &str) -> bool {
        false
    }

    /// A persisted episode must bind one exact JSON array. A transient
    /// projection may instead return an index of verified, reusable parts.
    fn episode_source(&self, tag: &str, rows: &[&Value]) -> Option<String> {
        let raw = crate::storage::persisted_episode::encode_span(rows).ok()?;
        let source = self.offload(tag, &raw)?;
        (self.stored_bytes(&source)? >= raw.len() as u64).then_some(source)
    }
}

/// Pre-rendered F3 blocks injected into the projection (see module docs).
#[derive(Debug, Clone, Default)]
pub struct MaterializeInputs<'a> {
    /// The byte-stable `<work-anchor>` block (F3 `render_anchor_body` +
    /// `context_engine::render_anchor`). Empty/`None` => no anchor head.
    pub anchor: Option<&'a str>,
    /// The volatile `<work-state>` block (F3 `render_state` + wrapper). Seated
    /// LAST when an anchor is present (the default `last` layout).
    pub slate: Option<&'a str>,
    /// Call ids whose bodies must survive this materialization. The caller
    /// distinguishes recovered pages from inputs needed to reapply a
    /// journaled economic clearance during the subsequent pressure pass.
    pub protected_call_ids: std::collections::HashSet<String>,
}

/// One projected IR message (`{role, text, tool_calls?, tool_call_id?, media?}`).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PagerMessage {
    pub role: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_signature: Option<String>,
    /// Provenance: true only for messages materialized from genuine
    /// journal `user` rows (never synthetic pager seats, which also
    /// carry role `user`). Skipped on the wire.
    #[serde(skip)]
    pub user_row: bool,
    /// Journal boundary of an actual user or assistant message. Never
    /// derive a cut from the text of synthetic seats or wire call IDs.
    #[serde(skip)]
    pub event_n: Option<u64>,
}

impl PagerMessage {
    pub(crate) fn user(text: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            text: text.into(),
            ..Default::default()
        }
    }
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            text: text.into(),
            ..Default::default()
        }
    }
    fn tool(call_id: &str, text: impl Into<String>) -> Self {
        Self {
            role: "tool".into(),
            text: text.into(),
            tool_call_id: Some(call_id.to_owned()),
            ..Default::default()
        }
    }
}

// ---- small Python-shaped helpers -----------------------------------------

fn kind(ev: &Value) -> &str {
    ev.get("kind").and_then(Value::as_str).unwrap_or("")
}
fn ev_n(ev: &Value, index: usize) -> u64 {
    ev.get("n").and_then(Value::as_u64).unwrap_or(index as u64)
}
pub(crate) fn text_of(ev: &Value) -> &str {
    ev.get("text").and_then(Value::as_str).unwrap_or("")
}
fn char_len(text: &str) -> u64 {
    text.chars().count() as u64
}
pub(crate) fn truncate_chars(text: &str, cap: usize) -> String {
    text.chars().take(cap).collect()
}

/// Head+tail truncation for episode prose: the digest's forced latest
/// instructions sit at the END of the chronological selection, so a
/// head-only cut at the inline cap would evict exactly the rows the
/// digest reserved space for. Total stays within `cap` chars.
pub(crate) fn truncate_head_tail_chars(text: &str, cap: usize) -> String {
    if text.chars().count() <= cap {
        return text.to_owned();
    }
    let marker = " …[elided]… ";
    let budget = cap.saturating_sub(marker.chars().count());
    // 40/60 split: the tail must reliably hold the digest's forced
    // latest-instruction lines (<= ~270 chars each) plus the minimal
    // ledger footer appended after them in the projected prose.
    let head = budget * 2 / 5;
    let tail = budget - head;
    let total = text.chars().count();
    let head_text: String = text.chars().take(head).collect();
    let tail_text: String = text.chars().skip(total - tail).collect();
    format!("{head_text}{marker}{tail_text}")
}
/// Python `str(float)`: shortest round-trip digits, fixed notation for
/// decimal exponents `-4 <= e10 < 16`, scientific otherwise, with the
/// exponent ALWAYS signed and padded to at least two digits. The DIGITS come
/// from serde_json's `Number` spelling (zmij), which shares Python dtoa's
/// shortest-tie choice; Rust std's `LowerExp`/`Display` can differ on a rare
/// tie (e.g. bits `431d663b5b3478d9`: Python/zmij `...526.2`, std `...526.3`).
/// zmij's NOTATION differs in exactly two ways — fixed range `-5..=15` and an
/// unpadded exponent (`e-6`, `e-7`) — so only the notation is rebuilt.
fn py_float_str(value: f64) -> String {
    if !value.is_finite() {
        // JSON cannot carry non-finite numbers (serde_json rejects them);
        // keep a total function for direct callers.
        return format!("{value}");
    }
    let negative = value.is_sign_negative();
    let magnitude = value.abs();
    if magnitude == 0.0 {
        return if negative { "-0.0" } else { "0.0" }.to_owned();
    }
    // Recover the shortest digit string and the decimal exponent of its first
    // digit (`value = d.ddd x 10^e10`) from zmij's spelling.
    let spelling = serde_json::Number::from_f64(magnitude)
        .expect("finite f64")
        .to_string();
    let (digits, exponent): (String, i32) = match spelling.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => {
            let mut digits: String = mantissa.chars().filter(|ch| *ch != '.').collect();
            let mut exponent: i32 = exponent.parse().expect("zmij exponent");
            let leading = digits.chars().take_while(|ch| *ch == '0').count();
            if leading > 0 {
                digits = digits[leading..].to_owned();
                exponent -= leading as i32;
            }
            let trimmed = digits.trim_end_matches('0').to_owned();
            (
                if trimmed.is_empty() {
                    "0".into()
                } else {
                    trimmed
                },
                exponent,
            )
        }
        None => {
            let (integer, fraction) = spelling.split_once('.').unwrap_or((&spelling, ""));
            let combined = format!("{integer}{fraction}");
            let first = combined
                .find(|ch: char| ch != '0')
                .expect("nonzero magnitude");
            let exponent = integer.len() as i32 - first as i32 - 1;
            let digits = combined[first..].trim_end_matches('0').to_owned();
            (digits, exponent)
        }
    };
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if !(-4..16).contains(&exponent) {
        // Python scientific: one leading digit, optional fraction, signed
        // exponent with at least two digits (`1e-05`, `1.5e+16`, `5e-324`).
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exponent.unsigned_abs()));
        return out;
    }
    // Fixed notation: the point lands after `exponent + 1` digits; pad zeros
    // on whichever side is short, and keep at least one fractional digit.
    let point = exponent + 1;
    let (integer, fraction) = if point <= 0 {
        (
            "0".to_owned(),
            format!("{}{}", "0".repeat((-point) as usize), digits),
        )
    } else if (point as usize) < digits.len() {
        (
            digits[..point as usize].to_owned(),
            digits[point as usize..].to_owned(),
        )
    } else {
        let mut integer = digits.clone();
        integer.push_str(&"0".repeat(point as usize - digits.len()));
        (integer, String::new())
    };
    out.push_str(&integer);
    out.push('.');
    if fraction.is_empty() {
        out.push('0');
    } else {
        out.push_str(&fraction);
    }
    out
}

/// Python `str(number)`: integers keep their plain digits; a JSON float uses
/// [`py_float_str`]. A journal value `1` is an `int` in Python and `1.0` a
/// `float`; serde_json preserves that distinction.
pub(crate) fn py_number_str(number: &serde_json::Number) -> String {
    if number.is_f64() {
        py_float_str(number.as_f64().expect("is_f64"))
    } else {
        number.to_string()
    }
}

/// Python `f"{value}"` for the scalar shapes the pager renders.
pub(crate) fn py_display(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.to_owned(),
        Some(Value::Number(n)) => py_number_str(n),
        Some(other) => other.to_string(),
    }
}
/// Python truthiness (`bool(value)`) for the JSON shapes the journal carries.
/// The live journal ALWAYS writes assistant `tool_calls=[]` (`loop.py:892`)
/// and tool_result `media=null`/`coverage=null` (`loop.py:1678/1680`); Python
/// gates those optional fields on TRUTHINESS, so empty/null must be omitted,
/// never rendered as `"tool_calls":[]`, `"media":null`, or a `[None]` suffix.
pub(crate) fn py_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
/// Python `f"{value:,}"` thousands grouping.
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
/// Python `str.isspace()` / regex `\s`: the Unicode `White_Space` property
/// PLUS U+001C..U+001F (the information separators, which Python's
/// `isspace()`/`\s`/`split()` treat as whitespace but Rust's
/// `char::is_whitespace` — the bare property — excludes). ONE predicate for
/// every Python-space seam (F4c M3/M4): ledger sentence/artifact boundaries,
/// pin normalization, and pager whitespace collapse.
pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Regex spelling of [`is_py_space`] for a character class: `\s\x1c-\x1f`
/// (the regex crate's `\s` is the same White_Space set as
/// `char::is_whitespace`). Compose into a class with quotes: a boundary is
/// `(?:^|[CLASS'"`])` — the Python `[\s'"`]` set.
pub const PY_SPACE_CLASS: &str = r"\s\x1c-\x1f";

/// Regex spelling of Python `str`'s `\w`: `str.isalnum()` plus `_`, i.e. the
/// Unicode general categories L, Nd, Nl and No plus ASCII `_`
/// (`str.isalpha()` is category L only; numeric is Nd/Nl/No). This is NOT
/// Rust's `\w`, which is Alphabetic + M + Nd + Pc + Join_Control and therefore
/// differs on combining marks (Mn/Mc/Me), connector punctuation, join controls
/// (ZWJ/ZWNJ) and other numbers. The verdict patterns must spell the Python
/// set explicitly (H1): a digest that INVENTS a verdict is worse than one that
/// misses (`pager.py:58-64`).
pub const PY_WORD_CLASS: &str = r"\p{L}\p{Nd}\p{Nl}\p{No}_";

/// Python `\b` at the START of a word-leading token, spelled as a consuming
/// class because the Rust `regex` crate has no look-around. Every use is an
/// `is_match` probe, so consuming the boundary character is harmless.
pub(crate) fn py_word_start() -> String {
    format!("(?:^|[^{PY_WORD_CLASS}])")
}

/// Python `\b` at the END of a word-final token (`FAILED`, `passed`,
/// `ALL_OK`, a digit run): the next char must be non-word or end-of-text.
pub(crate) fn py_word_end() -> String {
    format!("(?:$|[^{PY_WORD_CLASS}])")
}

/// The CPython `re.IGNORECASE` fold of ASCII `i`/`I`, spelled out (C2): the
/// Rust regex crate's simple case folding has no entry for U+0130 (dotted
/// capital I) or U+0131 (dotless i), while CPython folds both onto `i`/`I`.
/// Every `(?i)` pattern that contains a literal `i`/`I` on the PYTHON side
/// must spell this class instead, or Turkish-i text silently stops matching.
/// (U+017F and U+212A already fold onto s/k in both engines.)
pub const PY_I_CLASS: &str = "[iI\u{130}\u{131}]";

/// The content-addressed offload filename (`session.offload`): the tag, the
/// sha256[:24] prefix and `.txt`. ONE format for the production writer and
/// every test double (T16: the filename contract must be pinned in tested
/// library code, never only against a double).
pub fn offload_file_name(tag: &str, digest_hex: &str) -> String {
    let prefix: String = digest_hex.chars().take(24).collect();
    format!("{tag}-{prefix}.txt")
}

/// Python `" ".join(text.split())`: split on [`is_py_space`], drop empties,
/// join ONE space. Byte-identical to Python's pin normalization
/// (`context.py:1424`) and to `re.sub(r"\s+", " ", text).strip()` for
/// non-empty input, so one helper serves both seams.
pub fn py_split_normalize(text: &str) -> String {
    text.split(is_py_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Python `str.strip()` (the same [`is_py_space`] set).
pub fn py_strip(text: &str) -> String {
    text.trim_matches(is_py_space).to_owned()
}

/// Python `re.sub(r"\s+", " ", text).strip()`. Python's `\s` also matches
/// U+001C..U+001F (the information separators), which Rust's `White_Space`
/// property excludes.
fn collapse_whitespace(text: &str) -> String {
    py_split_normalize(text)
}

/// F4c M5: the request `session` is a PATH SEGMENT for the probe scratch root.
/// These are the SAME rules `Journal::open_existing` enforces
/// (`storage/journal.rs::validate_session_id`: nonempty, at most
/// `SESSION_ID_MAX` = 120 chars, `[A-Za-z0-9_-]` only); the storage helper is
/// private and its module is not editable from this slice, so the rule is
/// mirrored here for the probe boundary. Never accept '/', '\\', '.', or '..'.
pub fn validate_probe_session(session: &str) -> std::io::Result<()> {
    let invalid = session.is_empty()
        || session.chars().count() > 120
        || !session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if invalid {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "session id must be 1..=120 chars of [A-Za-z0-9_-] (path traversal is rejected)",
        ));
    }
    Ok(())
}
/// Python `str.isprintable()` for the Unicode shapes the pager renders: the
/// Cc/Cf/Zs/Zl/Zp categories are non-printable (space U+0020 is the exception).
/// Covers the control ranges plus the format/separator codepoints Python
/// escapes (U+200B, U+0085, U+00A0, U+2028, ...). Co (private use) is
/// ASSIGNED, and Python isprintable() is False for it — Nerd Font glyphs live
/// at U+E000..=U+F8FF and the supplementary private-use planes U+F0000.. and
/// U+100000.., so repr escapes them (``, `\U000f0000`). Cn (unassigned)
/// codepoints are outside the journal contract and pass through (documented
/// approximation, zero new dependencies).
fn py_char_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() {
        return false;
    }
    !matches!(c as u32,
        // Co — private use (BMP + supplementary planes 15/16).
        0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD
        | 0x00A0 | 0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F
        | 0x0890..=0x0891 | 0x08E2 | 0x1680 | 0x180E
        | 0x2000..=0x200A | 0x200B..=0x200F | 0x2028..=0x202E
        | 0x202F | 0x205F | 0x2060..=0x2064 | 0x2066..=0x206F
        | 0x3000 | 0xFEFF | 0xFFF9..=0xFFFB
        | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}
/// Python `repr()` for a string (single quotes preferred; double when the body
/// contains a single quote and no double quote). Used for the cleared `Head:`.
/// Non-printable codepoints escape as `\xXX` / `\uXXXX` / `\UXXXXXXXX`, exactly
/// like Python (`U+200B` -> `​`, `U+0085` -> `\x85`).
fn python_repr(s: &str) -> String {
    let has_single = s.contains('\'');
    let has_double = s.contains('"');
    let quote = if has_single && !has_double { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if !py_char_printable(c) => {
                let cp = c as u32;
                if cp < 0x100 {
                    out.push_str(&format!("\\x{:02x}", cp));
                } else if cp < 0x10000 {
                    out.push_str(&format!("\\u{:04x}", cp));
                } else {
                    out.push_str(&format!("\\U{:08x}", cp));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `_squash` (`pager.py:453-456`): bodies over BIG keep head+tail with an
/// elided-byte marker; smaller bodies pass through unchanged.
pub fn squash(text: &str) -> String {
    let n = text.chars().count();
    if n <= BIG {
        return text.to_owned();
    }
    let head: String = text.chars().take(HEAD).collect();
    let tail: String = text.chars().skip(n - TAIL).collect();
    format!(
        "{head}\n\n…[{} bytes elided]…\n\n{tail}",
        thousands((n - HEAD - TAIL) as u64)
    )
}

// ---- F4d: verdict digest + micro-compact (pager.py:99-156, 1331-1414) -----

/// Verdict digest contract (`pager.py:65-66`): at most 3 lines, 240 chars each.
pub const VERDICT_CAP: usize = 3;
pub const VERDICT_CHARS: usize = 240;
/// A clear is worth making only when the placeholder costs at most this
/// fraction of the body it replaces (`pager.py:71`, strict `>` gate).
pub const CLEAR_MIN_RATIO: f64 = 0.75;
/// The micro-compact idempotence marker (`pager.py:24`).
pub const MARK_CLEARED: &str = "Old tool result content cleared";
/// Bodies at or below this many chars have no bulk to save (`micro_compact`
/// default `min_chars`).
pub const MICRO_COMPACT_MIN_CHARS: usize = 240;

/// Structural non-evictability shared by the pager passes and the
/// protected-set estimator: bodies at/below the clear floor, bodies
/// already rendered as pointers (re-clearing them would spill a
/// pointer), and bodies too small for a placeholder to ever earn its
/// keep under the ratio gate (~480 chars is the practical floor).
pub fn body_structurally_unclearable(text: &str, min_chars: usize) -> bool {
    // The effective floor is max(min_chars, 480): below ~480 chars the
    // placeholder (path + head + digest + recovery hint) cannot satisfy
    // the pager's CLEAR_MIN_RATIO gate, so such bodies are never
    // actually clearable. Mutualized here so the protected-set
    // estimator and the pager agree exactly.
    text.chars().count() <= min_chars.max(480)
        || text.contains(MARK_CLEARED)
        || text.contains("[old tool result cleared:")
        || text.starts_with("[identical to tool result #")
}

fn source_echo_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        // Python `\s` includes U+001C..U+001F; PY_SPACE_CLASS restores that.
        // `except\b`/`raise\b` use PY_WORD boundaries: a trailing Mn/Pc/join
        // control is a NON-word char in Python, so `raise<mark>` is source echo.
        regex::Regex::new(&format!(
            "^(?:[{cls}])*(?:[-+>](?:[{cls}])*)?(?:except{wend}|raise{wend}|try:|def[{cls}]|class[{cls}]|import[{cls}]|from[{cls}]|#[{cls}]|\\}}|\\)|assert[{cls}])",
            cls = PY_SPACE_CLASS,
            wend = py_word_end()
        ))
        .expect("source-echo regex")
    })
}
fn metavar_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"<[^>]{1,40}>").expect("metavar regex"))
}
fn exc_line_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        // `\w` is PY_WORD_CLASS, never Rust's `\w`: a combining mark or
        // connector punctuation breaks the class name in Python, so
        // `Value<mark>Error: x` is NOT an exception line.
        regex::Regex::new(&format!(
            "^(?:[A-Za-z_][{word}.]*\\.)?[A-Za-z_][{word}]*(?:Error|Exception|Failure)[{cls}]*:[{cls}]*[^{cls}]",
            cls = PY_SPACE_CLASS,
            word = PY_WORD_CLASS
        ))
        .expect("exception-line regex")
    })
}
fn fail_line_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        // Python `\b(?:FAIL(?:ED)?|ERROR:)\b` with PY_WORD boundaries. The two
        // alternatives end differently: `FAIL(?:ED)?` ends on a word char
        // (boundary => next is non-word/end), while `ERROR:` ends on the
        // non-word ':' (boundary => next char must be a WORD char), so
        // `ERROR: bad` and a bare `ERROR:` never match.
        regex::Regex::new(&format!(
            "{wstart}(?:FAIL(?:ED)?{wend}|ERROR:[{word}])",
            word = PY_WORD_CLASS,
            wstart = py_word_start(),
            wend = py_word_end()
        ))
        .expect("fail-line regex")
    })
}
fn summary_line_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(&format!(
            "{wstart}\\d+[{cls}]+(?:passed|failed|errors?){wend}|{wstart}ALL_OK{wend}|{wstart}PROBE[{cls}]+[^{cls}]+[{cls}]+(?:PASS|FAIL){wend}",
            cls = PY_SPACE_CLASS,
            wstart = py_word_start(),
            wend = py_word_end()
        ))
        .expect("summary-line regex")
    })
}
fn code_line_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(&format!(
            "^\\d+:[{cls}]|{wstart}print[{cls}]*\\(|{wstart}assert[{cls}]",
            cls = PY_SPACE_CLASS,
            wstart = py_word_start()
        ))
        .expect("code-line regex")
    })
}
fn e_gutter_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(&format!("^E[{cls}]{{2,}}", cls = PY_SPACE_CLASS))
            .expect("pytest E-gutter regex")
    })
}

/// Python `str.splitlines()`: universal-newline boundaries are `\n`, `\r`,
/// `\r\n`, `\v`, `\f`, U+001C..U+001E, U+0085, U+2028 and U+2029 — but NOT
/// U+001F. Rust `str::lines()` only splits `\n`, so the verdict scan (and any
/// other Python-shaped line seam) must use this.
pub fn py_splitlines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let boundary = matches!(
            c,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if boundary {
            out.push(std::mem::take(&mut current));
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// `verdict_digest` (`pager.py:99-149`): the lines of `text` that REPORT an
/// outcome. Exceptions beat failures beat summaries; a wholesale bucket wins.
/// Deterministic, 0 LLM calls, returns `[]` when the body carries no verdict
/// (the caller then behaves exactly as before). Dedup happens on the untrimmed
/// line, longest first (stable), then each line is char-trimmed to `width`.
pub fn verdict_digest(text: &str) -> Vec<String> {
    let mut exc: Vec<String> = Vec::new();
    let mut fail: Vec<String> = Vec::new();
    let mut summary: Vec<String> = Vec::new();
    for raw in py_splitlines(text) {
        let mut line = py_strip(&raw);
        line = line.trim_start_matches(['│', '|', ' ']).to_owned();
        line = py_strip(&line);
        if line.is_empty() || source_echo_re().is_match(&raw) {
            continue;
        }
        // pytest's own gutter marker on the exception line.
        let line = e_gutter_re().replace(&line, "").into_owned();
        if exc_line_re().is_match(&line) {
            exc.push(line);
            continue;
        }
        if metavar_re().is_match(&line) {
            continue; // documentation, not an outcome
        }
        if fail_line_re().is_match(&line) && !code_line_re().is_match(&line) {
            fail.push(line);
        } else if summary_line_re().is_match(&line) && !code_line_re().is_match(&line) {
            summary.push(line);
        }
    }
    let picked = if !exc.is_empty() {
        exc
    } else if !fail.is_empty() {
        fail
    } else if !summary.is_empty() {
        summary
    } else {
        return Vec::new();
    };
    // dict.fromkeys: dedupe keeping the first occurrence, then a STABLE sort
    // by descending char length (ties keep first-appearance order).
    let mut unique: Vec<String> = Vec::new();
    for line in picked {
        if !unique.contains(&line) {
            unique.push(line);
        }
    }
    unique.sort_by_key(|line| std::cmp::Reverse(line.chars().count()));
    unique
        .into_iter()
        .take(VERDICT_CAP)
        .map(|line| line.chars().take(VERDICT_CHARS).collect())
        .collect()
}

/// `_digest_suffix` (`pager.py:152-156`): empty for no verdict, else
/// `" · VERDICT: "` + `" · "`-joined lines.
pub fn digest_suffix(verdicts: &[String]) -> String {
    if verdicts.is_empty() {
        return String::new();
    }
    let body: Vec<String> = verdicts
        .iter()
        .map(|line| line.replace('\n', " "))
        .collect();
    format!(" · VERDICT: {}", body.join(" · "))
}

/// One micro-compact pass report. `cleared_chars` and `first_cleared` feed the
/// Rust-side G8 amortization gate (`context_assembly::micro_compact_amortization`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct MicroCompactResult {
    pub cleared: usize,
    pub cleared_chars: u64,
    pub placeholder_chars: u64,
    pub first_cleared: Option<usize>,
    /// Call ids cleared by this pass, in view order (economic selection
    /// journaling reads these; empty for the historical pass consumers
    /// that only aggregate counts).
    pub cleared_call_ids: Vec<String>,
}

/// Python `int()` for the journal's numeric shapes.
fn py_int(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.trunc() as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

/// Python truthiness for an optional JSON value.
fn truthy(value: Option<&Value>) -> bool {
    value.map(py_truthy).unwrap_or(false)
}

/// Port of `pager.micro_compact` (`pager.py:1331-1414`): deterministic clearing
/// of OLD tool-result bodies inside the projected view. The full body is
/// spilled to scratch first (`_spill`, memoised; a failed spill is fail-open and
/// keeps the body inline); already-pointer bodies are skipped, so re-projection
/// is idempotent; `protect_n` (the newest fold span end) is working memory and
/// is never cleared; a placeholder larger than `CLEAR_MIN_RATIO` of the body is
/// refused (clearing must earn its keep). The journal is NEVER mutated: this is
/// a render-only projection. Returns the number of cleared messages and the
/// cleared char mass for the G8 gate.
///
/// Age keys on the ACTION event's `n` (one less than the matching receipt's n),
/// exactly like the oracle — keying on the tool_result n silently clears the
/// newest result (the classic port bug).
pub fn micro_compact(
    msgs: &mut [PagerMessage],
    events: &[Value],
    scratch: &dyn ScratchWriter,
    protect_n: i64,
    min_chars: usize,
) -> MicroCompactResult {
    micro_compact_inner(
        msgs,
        events,
        scratch,
        protect_n,
        min_chars,
        None,
        &std::collections::HashSet::new(),
        &std::collections::HashSet::new(),
    )
}

/// Historic clearing with an explicit protection set (the physical
/// pressure pass): every eligible unprotected body clears, exactly like
/// [`micro_compact`], but protected call ids are always kept inline.
pub fn micro_compact_protected(
    msgs: &mut [PagerMessage],
    events: &[Value],
    scratch: &dyn ScratchWriter,
    protect_n: i64,
    min_chars: usize,
    protected_ids: &std::collections::HashSet<String>,
) -> MicroCompactResult {
    micro_compact_inner(
        msgs,
        events,
        scratch,
        protect_n,
        min_chars,
        None,
        &std::collections::HashSet::new(),
        protected_ids,
    )
}

/// Economic variant: clear eligible bodies oldest-first until the total
/// message text (UTF-8 bytes — the unit the pressure estimator prices)
/// fits `stop_total_bytes` (or candidates run out). Bodies whose call_id
/// is in `forced` (the previously journaled economic selection) are
/// always re-cleared, so the selection is stable across assemblies and
/// only extends when the already-compacted projection re-crosses the
/// trigger — the hysteresis the assembly layer relies on.
#[allow(clippy::too_many_arguments)]
pub fn micro_compact_to_target(
    msgs: &mut [PagerMessage],
    events: &[Value],
    scratch: &dyn ScratchWriter,
    protect_n: i64,
    min_chars: usize,
    stop_total_bytes: u64,
    forced: &std::collections::HashSet<String>,
    protected_ids: &std::collections::HashSet<String>,
) -> MicroCompactResult {
    micro_compact_inner(
        msgs,
        events,
        scratch,
        protect_n,
        min_chars,
        Some(stop_total_bytes),
        forced,
        protected_ids,
    )
}

/// Call IDs of the latest 4 succeeded `load_skill` tool results so
/// specialist playbooks stay inline across `tool_chars` and micro-compact eviction.
pub(crate) fn protected_skill_call_ids(events: &[Value]) -> HashSet<String> {
    let mut ids = HashSet::new();
    for ev in events.iter().rev() {
        if kind(ev) != "tool_result" {
            continue;
        }
        let tool_name = ev
            .get("tool")
            .or_else(|| ev.get("name"))
            .and_then(Value::as_str);
        if tool_name == Some("load_skill")
            && ev.get("status").and_then(Value::as_str) == Some("succeeded")
        {
            if let Some(cid) = ev
                .get("call_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                ids.insert(cid.to_owned());
                if ids.len() >= 4 {
                    break;
                }
            }
        }
    }
    ids
}

fn extract_kepik_output_handles(text: &str) -> Vec<&str> {
    const PREFIX: &str = "kepik-output://";
    let mut handles = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(PREFIX) {
        let after = &rest[pos..];
        let tail = &after[PREFIX.len()..];
        let len = PREFIX.len()
            + tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
                .unwrap_or(tail.len());
        let handle = &after[..len];
        if handle.len() > PREFIX.len() && !handles.contains(&handle) {
            handles.push(handle);
            if handles.len() >= 2 {
                break;
            }
        }
        rest = &after[len..];
    }
    handles
}

#[allow(clippy::too_many_arguments)]
fn micro_compact_inner(
    msgs: &mut [PagerMessage],
    events: &[Value],
    scratch: &dyn ScratchWriter,
    protect_n: i64,
    min_chars: usize,
    stop_total_bytes: Option<u64>,
    forced: &std::collections::HashSet<String>,
    protected_ids: &std::collections::HashSet<String>,
) -> MicroCompactResult {
    let mut result = MicroCompactResult::default();
    if protect_n <= 0 || msgs.is_empty() {
        return result;
    }
    // call_id -> (event n, tool name, arguments): names/args live on the
    // `action` event; the view's tool message only carries tool_call_id.
    let mut info: HashMap<String, (i64, String, Value)> = HashMap::new();
    for ev in events {
        if !truthy(ev.get("call_id")) {
            continue;
        }
        let cid = py_display(ev.get("call_id"));
        // Native rows carry the tool under `tool` on BOTH the action and
        // the receipt; legacy rows use `name`. Resolve `name` then `tool`
        // for every row kind, so the action-installed info entry (which
        // shadows the later receipt) never degrades to `?`.
        let name_field = ev
            .get("name")
            .filter(|v| truthy(Some(v)))
            .or_else(|| ev.get("tool").filter(|v| truthy(Some(v))));
        let name = name_field.map_or_else(|| "?".to_owned(), |v| py_display(Some(v)));
        match kind(ev) {
            "action" => {
                let args = if truthy(ev.get("arguments")) {
                    ev.get("arguments").cloned().unwrap_or(Value::Null)
                } else {
                    Value::Object(Map::new())
                };
                info.insert(cid, (py_int(ev.get("n")), name, args));
            }
            "tool_result" if !info.contains_key(&cid) => {
                info.insert(cid, (py_int(ev.get("n")), name, Value::Object(Map::new())));
            }
            _ => {}
        }
    }
    let pages = scratch_pages(events);
    let mut total_bytes: u64 = msgs.iter().map(|m| m.text.len() as u64).sum();
    let skill_protected = protected_skill_call_ids(events);
    for (index, message) in msgs.iter_mut().enumerate() {
        if message.role != "tool" {
            continue;
        }
        // Python `str(m.get("tool_call_id") or "")`: a missing/None/empty id
        // normalizes to the empty string.
        let cid = match message.tool_call_id.as_deref() {
            Some(value) if !value.is_empty() => value.to_owned(),
            _ => String::new(),
        };
        let Some((n, name, args)) = info.get(&cid) else {
            continue; // cannot prove age: never clear
        };
        if *n >= protect_n {
            continue;
        }
        // Enriched/media results, recently recovered bodies, and loaded skills
        // are never evicted: their intact re-rendering is not guaranteed by a
        // text placeholder, and just-recovered content / skills are working set.
        if message.media.is_some() || protected_ids.contains(&cid) || skill_protected.contains(&cid)
        {
            continue;
        }
        let text = message.text.clone();
        let text_chars = text.chars().count();
        // A body that is already a pointer (eviction / dedup collapse) has no
        // bulk left to save: clearing it again would spill the pointer.
        if body_structurally_unclearable(&text, min_chars) {
            continue;
        }
        // Economic stop: once at/under the byte target, only bodies from
        // the previously journaled selection (forced) still clear — new
        // evictions wait until the compacted projection re-crosses the
        // trigger. This is the hysteresis the assembly layer relies on.
        let forced_clear = forced.contains(&cid);
        if !forced_clear && stop_total_bytes.is_some_and(|stop| total_bytes <= stop) {
            continue;
        }
        let placeholder = if let Some(cue) = pages.cue(message, scratch) {
            format!("[{MARK_CLEARED} (ev:{n}) — read the original page with {cue}]")
        } else {
            let tag = format!("t{n}");
            let Some(path) = spill_verified(scratch, &tag, &text) else {
                continue; // fail-open: keep the body inline
            };
            let target = ["path", "cmd", "url"]
                .iter()
                .find_map(|key| args.get(*key).filter(|value| py_truthy(value)))
                .map(|value| py_display(Some(value)))
                .unwrap_or_default();
            let head = collapse_whitespace(&truncate_chars(&text, 120));
            let mut placeholder =
                format!("[{MARK_CLEARED} (path/cmd preserved, ev:{n}) — tool `{name}`");
            if !target.is_empty() {
                placeholder.push_str(&format!(" target `{}`", truncate_chars(&target, 160)));
            }
            placeholder.push_str(&format!(
                " — {} bytes -> {path}. Head: {}. ",
                thousands(text.len() as u64),
                python_repr(&head)
            ));
            placeholder.push_str(&digest_suffix(&verdict_digest(&text)));
            if name == "exec" {
                let handles = extract_kepik_output_handles(&text);
                if !handles.is_empty() {
                    placeholder.push_str(&format!(" Output handle: {}.", handles.join(", ")));
                }
            }
            placeholder.push_str(&format!(
                " read(path='{path}', offset=1, limit=400) brings any part back.]"
            ));
            placeholder
        };
        // h194-n: clearing must EARN its keep; strict `>` and char lengths.
        let placeholder_chars = placeholder.chars().count() as u64;
        if (placeholder_chars as f64) > (text_chars as f64) * CLEAR_MIN_RATIO {
            continue;
        }
        if result.first_cleared.is_none() {
            result.first_cleared = Some(index);
        }
        result.cleared += 1;
        result.cleared_chars += text_chars as u64;
        result.placeholder_chars += placeholder_chars;
        result.cleared_call_ids.push(cid.clone());
        total_bytes = total_bytes
            .saturating_sub(text.len() as u64)
            .saturating_add(placeholder.len() as u64);
        *message = PagerMessage::tool(&cid, placeholder);
    }
    result
}

/// `_rhash` (`pager.py:459-464`): the internal dedup key. Empty for bodies under
/// 200 chars. SHA-256 replaces MD5 (internal, never rendered; equality semantics
/// identical — see module docs).
fn rhash(text: &str) -> String {
    if text.chars().count() < 200 {
        return String::new();
    }
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// `_spill_verified` (`pager.py:428-450`): offload + the on-disk size check.
/// Only a verified pointer may replace an inline body (I2/C13).
fn spill_verified(scratch: &dyn ScratchWriter, tag: &str, text: &str) -> Option<String> {
    let path = scratch.offload(tag, text)?;
    let stored = scratch.stored_bytes(&path);
    let need = text.len() as u64;
    if spill_holds(stored, need) {
        Some(path)
    } else {
        None
    }
}

// ---- episode rendering ----------------------------------------------------

fn tf(tokens: &[String]) -> HashMap<String, u64> {
    let mut out: HashMap<String, u64> = HashMap::new();
    for t in tokens {
        *out.entry(t.clone()).or_insert(0) += 1;
    }
    out
}

/// `_bm25_rank` (`pager.py:242-282`): rank episodes against the objective with
/// BM25 over `recall.tokenize`. Ties: episode n descending, then start asc.
/// A degenerate (empty-term) objective falls back to recency.
fn bm25_rank<'a>(episodes: &[&'a Value], query: &str) -> Vec<&'a Value> {
    if episodes.is_empty() {
        return Vec::new();
    }
    let q_terms = tokenize(query);
    let start_of = |ep: &Value| ep.get("start").and_then(Value::as_u64).unwrap_or(0);
    if q_terms.is_empty() {
        let mut eps: Vec<&Value> = episodes.to_vec();
        eps.sort_by(|a, b| {
            ev_n(b, 0)
                .cmp(&ev_n(a, 0))
                .then(start_of(a).cmp(&start_of(b)))
        });
        return eps;
    }
    let counts: Vec<HashMap<String, u64>> = episodes
        .iter()
        .map(|ep| tf(&tokenize(text_of(ep))))
        .collect();
    let mut df: HashMap<String, u64> = HashMap::new();
    for tf_map in &counts {
        for t in &q_terms {
            if tf_map.contains_key(t) {
                *df.entry(t.clone()).or_insert(0) += 1;
            }
        }
    }
    let total: u64 = counts.iter().map(|m| m.values().sum::<u64>()).sum();
    let avg_len = total as f64 / (counts.len().max(1)) as f64;
    let n = episodes.len() as f64;
    let (k1, b) = (1.5_f64, 0.75_f64);
    let mut scored: Vec<(f64, u64, &Value)> = Vec::new();
    for (ep, tf_map) in episodes.iter().zip(&counts) {
        let doc_len: u64 = tf_map.values().sum();
        let mut score = 0.0_f64;
        for t in &q_terms {
            let f = *tf_map.get(t).unwrap_or(&0) as f64;
            if f == 0.0 {
                continue;
            }
            let df_t = *df.get(t).unwrap_or(&0) as f64;
            let idf = (1.0 + (n - df_t + 0.5) / (df_t + 0.5)).ln().max(0.0);
            let norm =
                f * (k1 + 1.0) / (f + k1 * (1.0 - b + b * (doc_len as f64 / avg_len.max(1.0))));
            score += idf * norm;
        }
        scored.push((score, ev_n(ep, 0), *ep));
    }
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.1.cmp(&a.1))
            .then(start_of(a.2).cmp(&start_of(b.2)))
    });
    scored.into_iter().map(|t| t.2).collect()
}

/// Coerce a probe `tool_budget` JSON value like Python
/// `max(0, int(tool_budget))` (`pager.py:1059`): `None`/null keeps the fixed
/// parity default, negatives clamp to 0, floats truncate toward zero,
/// integers pass through verbatim. Non-numeric shapes keep the default (the
/// probe contract carries numbers; Python would raise on a non-numeric str).
pub fn python_tool_budget(value: Option<&Value>) -> Option<u64> {
    let n = value?.as_number()?;
    if let Some(u) = n.as_u64() {
        return Some(u);
    }
    if let Some(i) = n.as_i64() {
        return Some(i.max(0) as u64);
    }
    let f = n.as_f64()?;
    if !f.is_finite() {
        return None;
    }
    // `as u64` saturates at u64::MAX for out-of-range floats; the probe budget
    // domain is u64, and Python's unbounded int has no wire shape above it.
    Some(f.trunc().max(0.0) as u64)
}

/// `_anchor_objective` (`pager.py:931-947`) as the LIVE WorkState fold keys it
/// (`workstate.py:426-440`): the last non-empty `objective` event text wins,
/// else the FIRST meaningful user text. The anchor objective is STABLE (§4.1):
/// later user turns stay in the dialogue; folding them into the objective
/// rewrote the anchor every step and re-shuffled episode ranking. The pure
/// port has no live fold, so it derives the same query from the events —
/// matching `TaskProjection.objective` (the rendered anchor) exactly.
pub fn anchor_objective(events: &[Value]) -> String {
    let mut objective = String::new();
    for ev in events {
        if kind(ev) == "objective" {
            let t = py_strip(text_of(ev));
            if !t.is_empty() {
                objective = t;
            }
        }
    }
    if !objective.is_empty() {
        return objective;
    }
    for ev in events {
        if kind(ev) == "user" {
            let t = py_strip(text_of(ev));
            if !t.is_empty() {
                return t;
            }
        }
    }
    String::new()
}

/// `_episode_field` (`pager.py:289-313`): unwrap one level of nested JSON.
/// Python is `str(value or "")` — a MISSING/null (or otherwise falsy) field
/// yields "" and the prose line is SKIPPED; it must never fabricate "None".
fn episode_field(value: Option<&Value>) -> String {
    let v = match value {
        Some(v) if py_truthy(v) => py_display(Some(v)).trim().to_owned(),
        _ => String::new(),
    };
    if !v.starts_with('{') {
        return v;
    }
    if let Ok(inner) = serde_json::from_str::<Value>(&v) {
        if let Some(obj) = inner.as_object() {
            for key in [
                "intent",
                "completed",
                "claimed",
                "pending",
                "decisions",
                "constraints",
                "uncertainties",
            ] {
                // First PRESENT (truthy) inner value — a missing inner key is
                // "" in Python, never the string "None".
                let iv = match obj.get(key) {
                    Some(iv) if py_truthy(iv) => py_display(Some(iv)).trim().to_owned(),
                    _ => String::new(),
                };
                if !iv.is_empty() {
                    return iv;
                }
            }
        }
    }
    // Regex salvage of a nested intent document (`_NESTED_INTENT_RX`).
    // Python's `\s` also matches U+001C..U+001F (information separators), which
    // Rust's Unicode `\s` excludes — extend the class so a document truncated
    // around those separators still salvages (R2).
    let rx = regex::Regex::new(
        r#""(?:intent|completed|pending|decisions|constraints|uncertainties)"[\s\x1c-\x1f]*:[\s\x1c-\x1f]*"((?:[^"\\]|\\.)*)"#,
    )
    .expect("valid nested-intent regex");
    if let Some(caps) = rx.captures(&v) {
        let raw = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        if let Ok(Value::String(unescaped)) = serde_json::from_str::<Value>(&format!("\"{raw}\"")) {
            return unescaped.trim().to_owned();
        }
        return raw.trim().to_owned();
    }
    v
}

/// `_episode_prose` (`pager.py:316-357`): render kern's episode JSON blob as
/// readable prose; a non-episode payload passes through verbatim.
/// The ledger footer line episode_prose appends (empty when no ledger
/// array is populated). Shared with the digest producer so its
/// inline-cap reserve counts the REAL footer, not an approximation.
pub(crate) fn episode_ledger_footer(ledger: &Value) -> String {
    let Some(led) = ledger.as_object() else {
        return String::new();
    };
    let mut keys: Vec<&String> = led.keys().collect();
    keys.sort();
    let counts: Vec<String> = keys
        .iter()
        .filter_map(|k| {
            led[*k]
                .as_array()
                .filter(|a| !a.is_empty())
                .map(|a| format!("{} {}", a.len(), k))
        })
        .collect();
    if counts.is_empty() {
        String::new()
    } else {
        format!(
            "(structured facts folded into work-state: {})",
            counts.join(", ")
        )
    }
}

fn episode_prose(raw: &str) -> String {
    let data: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => return raw.to_owned(),
    };
    let obj = match data.as_object() {
        Some(o) => o,
        None => return raw.to_owned(),
    };
    let summaries = match obj.get("summaries").and_then(Value::as_array) {
        Some(a) => a,
        None => return raw.to_owned(),
    };
    let mut lines: Vec<String> = Vec::new();
    for s in summaries {
        if let Some(so) = s.as_object() {
            for key in [
                "intent",
                "decisions",
                "completed",
                "claimed",
                "pending",
                "constraints",
                "uncertainties",
            ] {
                let v = episode_field(so.get(key));
                if !v.is_empty() && v.chars().any(|c| c.is_alphanumeric() || c == '_') {
                    lines.push(format!("{key}: {v}"));
                }
            }
        } else {
            let s_str = py_display(Some(s));
            if !s_str.trim().is_empty() {
                lines.push(s_str.trim().to_owned());
            }
        }
    }
    let footer = episode_ledger_footer(obj.get("ledger").unwrap_or(&Value::Null));
    if !footer.is_empty() {
        lines.push(footer);
    }
    let joined = lines.join("\n");
    if joined.is_empty() {
        raw.to_owned()
    } else {
        joined
    }
}

/// The interrupted-action `<system-note>` (`pager.py:1115-1121, 1205-1211`).
fn interrupted_note(ev: &Value) -> String {
    let name = match ev.get("name") {
        None => "?".to_owned(),
        Some(v) => py_display(Some(v)),
    };
    let cid = py_display(ev.get("call_id"));
    format!(
        "<system-note>⚠ action '{name}' (call {cid}) was dispatched but no result was recorded — the run was interrupted in between. Its effect may have partially or fully happened, so check the actual state with read/exec before retrying; a blind retry could double it.</system-note>"
    )
}

// ---- the projection -------------------------------------------------------

/// Port of the fold-cutoff derivation (`pager.py:1042-1050`) shared by
/// `materialize` and the evidence seat (S1) so the two can NEVER drift:
/// the max episode `end`, then the LAST `compact` event's `upto_n` (falling
/// back to `covers`) maximum with it.
///
/// One already-shipped Rust difference is preserved: `upto_n` present-but-null
/// falls through to `covers` (Python would `max(int, None)` and raise). This
/// extraction is behavior-preserving for every existing pager test.
pub fn cutoff_n(events: &[Value]) -> u64 {
    let episode_cutoff = events
        .iter()
        .filter(|ev| kind(ev) == "episode")
        .map(|ev| ev.get("end").and_then(Value::as_u64).unwrap_or(0))
        .max()
        .unwrap_or(0);
    for ev in events.iter().rev() {
        if kind(ev) == "compact" {
            let upto = ev
                .get("upto_n")
                .and_then(Value::as_u64)
                .or_else(|| ev.get("covers").and_then(Value::as_u64))
                .unwrap_or(0);
            return episode_cutoff.max(upto);
        }
    }
    episode_cutoff
}

const REPEATED_OBSERVATION: &str = "[Same observation repeated later. Earlier copy omitted.]";

fn native_result(ev: &Value) -> bool {
    ev["protocol"] == crate::tools::model::TOOL_RESULT_PROTOCOL
}

/// Reopen the original artifact, never a new archive of a formatted page.
/// Only the native read receipt can supply a cursor. Text may be untrusted.
fn scratch_page(ev: &Value, scratch: &dyn ScratchWriter) -> Option<String> {
    let meta = &ev["meta"];
    if kind(ev) != "tool_result"
        || !native_result(ev)
        || ev["tool"] != "read"
        || ev["status"] != "succeeded"
        || ev["executed"] != true
        || meta["scratch"] != true
        || meta["capability_id"] != "session:scratch"
    {
        return None;
    }
    let handle = meta["handle"].as_str()?;
    let offset = meta["offset"].as_u64()?;
    if offset == 0 || !scratch.verified_source(handle) {
        return None;
    }
    let limit = meta["next_offset"]
        .as_u64()
        .and_then(|next| next.checked_sub(offset))
        .filter(|&n| n > 0)
        .map(|n| format!(", limit={n}"))
        .unwrap_or_default();
    Some(format!(
        "read(path='kepik-scratch://{handle}', offset={offset}{limit})"
    ))
}

pub(super) struct ScratchPages<'a>(HashMap<(&'a str, &'a str), &'a Value>);

pub(super) fn scratch_pages(events: &[Value]) -> ScratchPages<'_> {
    ScratchPages(
        events
            .iter()
            .filter(|ev| ev["meta"]["scratch"] == true && kind(ev) == "tool_result")
            .filter_map(|ev| Some(((ev["call_id"].as_str()?, text_of(ev)), ev)))
            .collect(),
    )
}

impl ScratchPages<'_> {
    pub(super) fn cue(&self, msg: &PagerMessage, scratch: &dyn ScratchWriter) -> Option<String> {
        if msg.role != "tool" || self.0.is_empty() {
            return None;
        }
        let ev = self
            .0
            .get(&(msg.tool_call_id.as_deref()?, msg.text.as_str()))?;
        scratch_page(ev, scratch)
    }
}

/// Only shorten an old *observation*, never a new receipt. Compare the
/// complete served text (including the path/range), not a fingerprint of
/// the arguments. Newest wins even after the first copy leaves the window.
fn observation(ev: &Value) -> Option<(&str, &str)> {
    let tool = ev["tool"].as_str()?;
    let text = text_of(ev);
    (native_result(ev)
        && matches!(tool, "read" | "mcp_search")
        && matches!(ev["status"].as_str(), Some("succeeded" | "slate"))
        && text.len() >= 200
        && !truthy(ev.get("media")))
    .then_some((tool, text))
}

/// Keep valid JSON and the catalog diagnostics under pressure. A focused
/// search by name recovers the schema from the cached catalog.
pub(super) fn mcp_inventory(text: &str) -> Option<String> {
    if text.len() > 256 * 1024 {
        return None;
    }
    let mut catalog = serde_json::from_str::<Value>(text).ok()?;
    for tool in catalog.get_mut("tools")?.as_array_mut()? {
        tool.as_object_mut()?
            .retain(|key, _| matches!(key.as_str(), "name" | "server"));
    }
    catalog["schemas_omitted"] = Value::Bool(true);
    catalog["schema_lookup"] = Value::String("Use mcp_search with a tool name as query.".into());
    let compact = catalog.to_string();
    (compact.len() <= BIG && compact.len() < text.len()).then_some(compact)
}

/// Keep a contiguous prefix of a numbered file page under pressure. A
/// head/tail splice with the original next offset skips the missing middle.
fn shortened_result(ev: &Value, limit: u64) -> String {
    let text = text_of(ev);
    if !native_result(ev) || char_len(text) <= BIG as u64 {
        return squash(text);
    }
    if ev["tool"] == "mcp_search" {
        if let Some(compact) = mcp_inventory(text) {
            return compact;
        }
    }
    // Redaction can change line counts. Keep its original notice and
    // avoid inferring a continuation from redacted text.
    if ev["tool"] != "read"
        || !ev["meta"]["redacted"].is_null()
        || !matches!(ev["status"].as_str(), Some("succeeded" | "slate"))
    {
        return squash(text);
    }
    let Some((lo, hi, _)) = crate::tools::fs::read_range(text) else {
        return squash(text);
    };
    let footer = crate::tools::redact::UNTRUSTED_FOOTER;
    let footer = if text.ends_with(footer) { footer } else { "" };
    let mut lines = text.lines();
    let mut prefix = lines.next().unwrap_or_default().to_owned();
    let mut remaining = limit
        .max((HEAD + TAIL) as u64)
        .saturating_sub(char_len(&prefix) + 100 + char_len(footer));
    for line_no in lo..=hi {
        let Some(line) = lines.next() else { break };
        let cost = char_len(line) + 1;
        if cost > remaining {
            if line_no == lo {
                // A single line may itself exceed the window. Do not send
                // the model back to that same offset in an endless loop.
                return format!(
                    "{}\n[Line {lo} exceeds the display budget. Narrow the search with grep.]",
                    squash(text)
                );
            }
            if let Some((header, _)) = prefix.split_once('\n') {
                if let Some(start) = header.strip_suffix(&format!("-{hi})")) {
                    prefix.replace_range(start.len()..header.len(), &format!("-{})", line_no - 1));
                }
            }
            return format!(
                "{prefix}\n[Context shortened before line {line_no}. Next offset: {line_no}]{footer}"
            );
        }
        remaining -= cost;
        prefix.push('\n');
        prefix.push_str(line);
    }
    squash(text)
}

struct SpillPreview<'a> {
    slot: usize,
    body: &'a str,
    compact: String,
    folded: bool,
}

/// A short pointer cannot replace file evidence or the directions for
/// retrieving a retained output. Check both receipt metadata and served text.
fn plain_success(event: &Value, text: &str) -> bool {
    let meta = &event["meta"];
    native_result(event)
        && event["status"] == "succeeded"
        && !truthy(meta.get("path_evidence"))
        && meta["output_handle"].is_null()
        && !truthy(meta.get("output_truncated"))
        && !truthy(meta.get("excerpt_truncated"))
        && !text.contains("kepik-output://")
        && !text.contains("kepik-scratch://")
}

/// A large result can end the newest-first walk with unused capacity.
/// Spend only that slack, and only when shorter verified pointers pay for
/// the complete UTF-8 body. Never trade away an inline result or failure.
fn restore_small_results(
    messages: &mut [PagerMessage],
    mut previews: Vec<SpillPreview<'_>>,
    mut remaining_chars: u64,
) {
    let mut savings: usize = previews
        .iter()
        .map(|p| messages[p.slot].text.len() - p.compact.len())
        .sum();
    // Lowest extra byte cost first. Prefer newer receipts on ties.
    let cost = |p: &SpillPreview<'_>| p.body.len().saturating_sub(p.compact.len());
    previews.sort_unstable_by_key(|p| (cost(p), std::cmp::Reverse(p.slot)));
    let mut needed = 0usize;
    previews.retain(|p| {
        if cost(p) > savings || char_len(p.body) > remaining_chars {
            return true;
        }
        savings -= cost(p);
        remaining_chars -= char_len(p.body);
        let text = &mut messages[p.slot].text;
        needed += p.body.len().saturating_sub(text.len());
        p.body.clone_into(text);
        false
    });
    // Keep the richer previews unless a whole receipt fits or the
    // folded history needs room. A compact cue still opens the original.
    for p in previews.into_iter().rev() {
        if needed == 0 && !p.folded {
            continue;
        }
        let text = &mut messages[p.slot].text;
        needed = needed.saturating_sub(text.len() - p.compact.len());
        *text = p.compact;
    }
}

/// Pure port of `pager.materialize` (`pager.py:1028-1328`). Render-only: the
/// journal events are never mutated; offloaded bodies get verified content-
/// addressed scratch pointers before replacement; a failed spill keeps the body
/// inline. The anchor/slate are injected pre-rendered F3 blocks. `tool_budget`
/// `None` uses the fixed parity default; the window-scaled derivation is F4a/D4.
pub fn materialize(
    events: &[Value],
    scratch: &dyn ScratchWriter,
    tool_budget: Option<u64>,
    inputs: &MaterializeInputs<'_>,
) -> Vec<PagerMessage> {
    materialize_with_history(events, scratch, tool_budget, inputs, false)
}

pub(super) fn materialize_with_history(
    events: &[Value],
    scratch: &dyn ScratchWriter,
    tool_budget: Option<u64>,
    inputs: &MaterializeInputs<'_>,
    reserve_history: bool,
) -> Vec<PagerMessage> {
    // ---- cutoff derivation (1042-1050), shared with the evidence seat ----
    let episodes: Vec<&Value> = events.iter().filter(|e| kind(e) == "episode").collect();
    let compact_ev: Option<&Value> = events.iter().rev().find(|ev| kind(ev) == "compact");
    let cutoff_n = cutoff_n(events);

    // ---- budget-derived retention walk (1052-1076) via F4a ----
    let tool_result_idx: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(i, ev)| kind(ev) == "tool_result" && ev_n(ev, *i) >= cutoff_n)
        .map(|(i, _)| i)
        .collect();
    let tb = tool_budget.unwrap_or(RECENT_TOOL_BUDGET);
    let skill_protected: HashSet<usize> = tool_result_idx
        .iter()
        .rev()
        .copied()
        .filter(|&i| {
            let ev = &events[i];
            let tool_name = ev
                .get("tool")
                .or_else(|| ev.get("name"))
                .and_then(Value::as_str);
            tool_name == Some("load_skill")
                && ev.get("status").and_then(Value::as_str) == Some("succeeded")
        })
        .take(4)
        .collect();
    let mut latest = HashSet::new();
    let mut duplicates = HashSet::new();
    let sizes_newest_first: Vec<u64> = tool_result_idx
        .iter()
        .rev()
        .map(|&i| {
            if skill_protected.contains(&i) {
                0
            } else if observation(&events[i]).is_some_and(|key| !latest.insert(key))
                && !events[i]["call_id"]
                    .as_str()
                    .is_some_and(|id| inputs.protected_call_ids.contains(id))
            {
                duplicates.insert(i);
                char_len(REPEATED_OBSERVATION)
            } else {
                char_len(text_of(&events[i]))
            }
        })
        .collect();
    let plan = select_inline_tool_results(&sizes_newest_first, tb);
    // plan indices are newest-first (0 == newest); map back to event indices.
    let last = tool_result_idx.len();
    let keep_inline: HashSet<usize> = plan
        .keep_inline
        .iter()
        .map(|&k| tool_result_idx[last - 1 - k])
        .collect();

    // ---- stable/volatile split (1078-1094), default `last` layout ----
    let anchor = inputs.anchor.unwrap_or("");
    let slate = inputs.slate.unwrap_or("");
    let mut msgs: Vec<PagerMessage> = Vec::new();
    if !anchor.is_empty() {
        msgs.push(PagerMessage::user(anchor));
    }
    // position == "last": the slate rides at the head only when there is no anchor.
    if !slate.is_empty() && anchor.is_empty() {
        msgs.push(PagerMessage::user(slate));
    }

    // ---- compaction summary / facts / interrupted actions (1097-1121) ----
    if let Some(cev) = compact_ev {
        let facts = cev.get("facts").and_then(Value::as_str).unwrap_or("");
        let covers = match cev.get("covers") {
            None => "?".to_owned(),
            Some(v) => py_display(Some(v)),
        };
        let block = if facts.is_empty() {
            String::new()
        } else {
            format!("<execution-facts covers=\"{covers}\">\n{facts}\n</execution-facts>\n")
        };
        let summary = text_of(cev);
        msgs.push(PagerMessage::user(format!(
            "{block}<session-summary covers=\"{covers}\">\n{summary}\n</session-summary>"
        )));
        let resolved_cids: HashSet<String> = events
            .iter()
            .filter(|e| kind(e) == "tool_result")
            .filter_map(|e| e.get("call_id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        for (i, ev) in events.iter().enumerate() {
            if ev_n(ev, i) < cutoff_n && kind(ev) == "action" {
                let reconciled = ev
                    .get("reconciled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let resolved = ev
                    .get("call_id")
                    .and_then(Value::as_str)
                    .map(|c| resolved_cids.contains(c))
                    .unwrap_or(false);
                if !reconciled && !resolved {
                    msgs.push(PagerMessage::user(interrupted_note(ev)));
                }
            }
        }
    }

    // ---- ONE BM25-ranked episode + index (1123-1157) ----
    if !episodes.is_empty() {
        let objective = anchor_objective(events);
        let ranked = bm25_rank(&episodes, &objective);
        let gists: Vec<String> = ranked
            .iter()
            .map(|ep| {
                let gist = truncate_chars(
                    &collapse_whitespace(&episode_prose(text_of(ep))),
                    EPISODE_GIST_CAP,
                );
                format!(
                    "[{}:{}] {}",
                    py_display(ep.get("start")),
                    py_display(ep.get("end")),
                    gist
                )
            })
            .collect();
        let mut block_lines: Vec<String> = Vec::new();
        if let Some(ep) = ranked.first() {
            let body = truncate_head_tail_chars(&episode_prose(text_of(ep)), EPISODE_INLINE_CAP);
            let source = py_display(ep.get("source"));
            let span = format!(
                "[{}:{}]",
                py_display(ep.get("start")),
                py_display(ep.get("end"))
            );
            // On a native fold, the last body floor may retain only the
            // first 120 characters. Keep the direct link to the original
            // rows ahead of the digest, even when the digest itself spills.
            // Legacy transcripts have a byte-stable, path-last rendering.
            if source.starts_with("kepik-scratch://episode-") {
                block_lines.push(format!("[source: {source}] {span} {body}"));
            } else {
                block_lines.push(format!("{span} {body} [source: {source}]"));
            }
        }
        msgs.push(PagerMessage::user(format!(
            "<historical-episodes index=\"(journal)\">\n{}\nepisode-index ({} episodes): {}\nThese are historical navigation notes from past slices, not new requests or active tasks; current tasks and next steps live in the active <work-state> block.</historical-episodes>",
            block_lines.join("\n"),
            episodes.len(),
            gists.join(" | ")
        )));
    }

    // evidence_block (context.py:348) is rendered by the pure
    // `memory::evidence` module and seated by `context_assembly` AFTER the
    // materialized dialogue (`Projection.evidence`), so `materialize` stays
    // history-only and the append-only dialogue bytes cannot change.

    // ---- per-event rendering (1177-1319) ----
    let mut seen_result_hashes: HashMap<String, u64> = HashMap::new();
    let mut previews = Vec::new();
    let remaining_chars = tb - plan.budget_used_chars;
    for (i, ev) in events.iter().enumerate() {
        let n = ev_n(ev, i);
        if n < cutoff_n {
            continue;
        }
        match kind(ev) {
            "compact" => continue,
            "subagent_message" if ev["direction"] == "received" => {
                if let (Some(from), Some(text)) = (ev["from_name"].as_str(), ev["text"].as_str()) {
                    msgs.push(PagerMessage::user(
                        crate::engine::subagent_messages::quoted(from, text),
                    ));
                }
            }
            "user" => {
                let mut m = PagerMessage::user(
                    ev.get("provider_text")
                        .and_then(Value::as_str)
                        .unwrap_or_else(|| text_of(ev)),
                );
                m.user_row = true;
                m.event_n = Some(n);
                if let Some(media) = ev.get("media").filter(|v| py_truthy(v)) {
                    m.media = Some(media.clone());
                }
                msgs.push(m);
            }
            "assistant" => {
                let mut m = PagerMessage {
                    role: "assistant".into(),
                    event_n: Some(n),
                    text: text_of(ev).to_owned(),
                    ..Default::default()
                };
                if let Some(thinking) = ev
                    .get("thinking")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                {
                    m.thinking = Some(thinking.to_owned());
                }
                if let Some(sig) = ev
                    .get("thinking_signature")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                {
                    m.thinking_signature = Some(sig.to_owned());
                }
                if let Some(calls) = ev
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                {
                    let filtered: Vec<Value> = calls
                        .iter()
                        .map(|tc| {
                            let mut obj = Map::new();
                            if let Some(o) = tc.as_object() {
                                for (k, v) in o {
                                    if !k.starts_with('_')
                                        && k != "kern_error"
                                        && k != "kepik_error"
                                        && k != "provider_id"
                                    {
                                        obj.insert(k.clone(), v.clone());
                                    }
                                }
                            }
                            Value::Object(obj)
                        })
                        .collect();
                    m.tool_calls = Some(filtered);
                }
                // Match wire serialization (`provider.rs:1938-1942`): empty non-tool-call
                // assistant turns (including thinking-only rows) cannot be sent or
                // serve as cache seats at history.last().
                if !m.text.is_empty() || m.tool_calls.is_some() {
                    msgs.push(m);
                }
            }
            "action" => {
                let reconciled = ev
                    .get("reconciled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let cid = ev.get("call_id").and_then(Value::as_str);
                let has_later_result = cid
                    .map(|c| {
                        events[i + 1..].iter().any(|e| {
                            kind(e) == "tool_result"
                                && e.get("call_id").and_then(Value::as_str) == Some(c)
                        })
                    })
                    .unwrap_or(false);
                if !reconciled && !has_later_result {
                    msgs.push(PagerMessage::user(interrupted_note(ev)));
                }
                continue;
            }
            "tool_result" => {
                let text = text_of(ev);
                let cid = ev.get("call_id").and_then(Value::as_str).unwrap_or("");
                // Enriched results keep their media payload: never folded
                // into a dedup stub or placeholder that would drop it.
                // (Transport of media itself is a provider-layer limit;
                // preservation here is about the projected IR.)
                let enriched = ev.get("media").is_some_and(py_truthy);
                let protected =
                    inputs.protected_call_ids.contains(cid) || skill_protected.contains(&i);
                if duplicates.contains(&i) && !enriched {
                    msgs.push(PagerMessage::tool(cid, REPEATED_OBSERVATION.to_owned()));
                    continue;
                }
                // Independent effects and errors need their own receipts.
                let rh = if native_result(ev) {
                    String::new()
                } else {
                    rhash(text)
                };
                if !enriched && !protected && !rh.is_empty() && seen_result_hashes.contains_key(&rh)
                {
                    let first_n = seen_result_hashes[&rh];
                    msgs.push(PagerMessage::tool(
                        cid,
                        format!(
                            "[identical to tool result #{first_n} above — {} bytes, not re-sent]",
                            thousands(char_len(text))
                        ),
                    ));
                    continue;
                }
                // The hash is registered ONLY where the body renders inline in
                // THIS pass (keep_inline branch + small-body else branch), NEVER
                // in the eviction branch — the pointer-to-pointer livelock fix
                // (pager.py:1228-1237, 1294-1295).
                // Enriched/media results keep their media payload: route
                // them through the inline branch (media attached below)
                // instead of placeholder eviction that would drop it.
                if keep_inline.contains(&i) || enriched || protected {
                    // Paging the oversized newest item must not shorten a
                    // different, recovered page or change a prior spill's hash.
                    let full = native_result(ev) && (!plan.newest_guard_applied || protected);
                    let mut out_text = if full {
                        text.to_owned()
                    } else {
                        shortened_result(ev, tb)
                    };
                    if !full && char_len(text) > BIG as u64 {
                        // A returned path is only a pointer after the writer
                        // proves that the complete UTF-8 body is stored. The
                        // eviction path already uses this gate; using the raw
                        // `offload` result here could render a dangling
                        // `full output` pointer when the write partially fails.
                        if let Some(cue) = scratch_page(ev, scratch) {
                            out_text.push_str(&format!("\n[Original page: {cue}]"));
                        } else if let Some(full) = spill_verified(scratch, &format!("t{n}"), text) {
                            out_text.push_str(&format!(
                                "\n[full output: {full} — read(path='{full}', offset=1, limit=400) shows the first page; offset/limit for any part]"
                            ));
                        }
                    }
                    if let Some(cov) = ev.get("coverage").filter(|v| py_truthy(v)) {
                        out_text.push_str(&format!("\n[{}]", py_display(Some(cov))));
                    }
                    let mut m = PagerMessage::tool(cid, out_text);
                    if let Some(media) = ev.get("media").filter(|v| py_truthy(v)) {
                        m.media = Some(media.clone());
                    }
                    msgs.push(m);
                    if !rh.is_empty() {
                        seen_result_hashes.insert(rh, n);
                    }
                } else if char_len(text) > STALE_MIN {
                    // Evict only on a VERIFIED spill; a failed spill keeps the
                    // body inline (fail-open — the dangling-pointer deadlock guard).
                    if let Some(cue) = scratch_page(ev, scratch) {
                        msgs.push(PagerMessage::tool(
                            cid,
                            format!("[old tool result cleared: read — original page: {cue}]"),
                        ));
                        continue;
                    }
                    match spill_verified(scratch, &format!("t{n}"), text) {
                        None => {
                            let mut out_text = shortened_result(ev, 0);
                            if let Some(cov) = ev.get("coverage").filter(|v| py_truthy(v)) {
                                out_text.push_str(&format!("\n[{}]", py_display(Some(cov))));
                            }
                            msgs.push(PagerMessage::tool(cid, out_text));
                            continue;
                        }
                        Some(path) => {
                            let head = collapse_whitespace(&truncate_chars(text, 140));
                            let name = match ev.get("name").or_else(|| ev.get("tool")) {
                                None => "?".to_owned(),
                                Some(v) => py_display(Some(v)),
                            };
                            let mut cleared = format!(
                                "[old tool result cleared: {name} — {} bytes -> {path}. Head: {}.",
                                thousands(char_len(text)),
                                python_repr(&head)
                            );
                            if name == "exec" {
                                let handles = extract_kepik_output_handles(text);
                                if !handles.is_empty() {
                                    cleared.push_str(&format!(
                                        " Output handle: {}.",
                                        handles.join(", ")
                                    ));
                                }
                            }
                            cleared.push_str(&format!(
                                " Nothing is lost: read(path='{path}') brings any part of it back.]"
                            ));
                            if let Some(cov) = ev.get("coverage").filter(|v| py_truthy(v)) {
                                cleared.push_str(&format!("\n[{}]", py_display(Some(cov))));
                            } else if plain_success(ev, text) {
                                // Only this branch has both the native receipt and a verified
                                // spill. Never infer a recovery handle from free-form text.
                                let folded = reserve_history
                                    && ev["executed"] == true
                                    && (ev["exit_code"].is_null() || ev["exit_code"] == 0);
                                let compact = format!(
                                    "[old tool result cleared: success. read(path='{path}')]"
                                );
                                if compact.len() < cleared.len() {
                                    if !plan.newest_guard_applied && remaining_chars > STALE_MIN {
                                        previews.push(SpillPreview {
                                            slot: msgs.len(),
                                            body: text,
                                            compact,
                                            folded,
                                        });
                                    } else if folded {
                                        cleared = compact;
                                    }
                                }
                            }
                            msgs.push(PagerMessage::tool(cid, cleared));
                            // Deliberately NOT registered: the body is gone.
                        }
                    }
                } else {
                    let mut sq_text = squash(text);
                    if let Some(cov) = ev.get("coverage").filter(|v| py_truthy(v)) {
                        sq_text.push_str(&format!("\n[{}]", py_display(Some(cov))));
                    }
                    msgs.push(PagerMessage::tool(cid, sq_text));
                    if !rh.is_empty() {
                        seen_result_hashes.insert(rh, n);
                    }
                }
            }
            "note" => {
                let note_text = match ev.get("text").and_then(Value::as_str) {
                    Some(t) => t.to_owned(),
                    None => ev
                        .get("items")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|it| it.as_object())
                                .map(|o| {
                                    o.get("text")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_owned()
                                })
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default(),
                };
                // Completion feedback is delivered once by the turn loop. Its
                // journal copy is for audit, including older untagged entries.
                if note_text.is_empty()
                    || ev.get("completion_review").and_then(Value::as_bool) == Some(true)
                    || (ev.get("turn_id").and_then(Value::as_str).is_some()
                        && note_text.starts_with("Completion review: "))
                {
                    continue;
                }
                msgs.push(PagerMessage::user(format!(
                    "<system-note>{note_text}</system-note>"
                )));
            }
            "thinking" => continue,
            _ => {}
        }
    }

    restore_small_results(&mut msgs, previews, remaining_chars);

    // ---- volatile tail (1320-1327): evidence lives in the assembler's
    // `Projection.evidence` (immediately before the tail), slate LAST ----
    if !slate.is_empty() && !anchor.is_empty() {
        msgs.push(PagerMessage::user(slate));
    }
    complete_exchanges(msgs)
}

/// `_complete_exchanges` (`pager.py:1460-1497`): every tool call receives exactly
/// one adjacent result, including crash gaps. Orphan receipts become
/// `[historical receipt]` user messages; a missing receipt gets the honest
/// `No receipt recorded` placeholder; duplicate wire ids are renumbered. This
/// projection NEVER claims a missing receipt means the effect did not occur.
pub fn complete_exchanges(messages: Vec<PagerMessage>) -> Vec<PagerMessage> {
    let mut output: Vec<PagerMessage> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut i = 0;
    while i < messages.len() {
        let msg = &messages[i];
        let has_calls = msg
            .tool_calls
            .as_ref()
            .map(|tc| !tc.is_empty())
            .unwrap_or(false);
        if msg.role == "assistant" && has_calls {
            let calls = msg.tool_calls.as_ref().expect("checked above");
            let mut wire_calls: Vec<Value> = Vec::new();
            for (index, call) in calls.iter().enumerate() {
                let orig = call
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let mut wire_id = orig.clone();
                if used_ids.contains(&wire_id) {
                    wire_id = format!("history_{i}_{index}_{wire_id}");
                }
                used_ids.insert(wire_id.clone());
                let mut wc = call.clone();
                if let Some(o) = wc.as_object_mut() {
                    o.insert("id".into(), Value::String(wire_id));
                }
                wire_calls.push(wc);
            }
            let mut assistant_msg = msg.clone();
            assistant_msg.tool_calls = Some(wire_calls.clone());
            output.push(assistant_msg);
            let mut j = i + 1;
            while j < messages.len() && messages[j].role != "assistant" {
                j += 1;
            }
            let tail = &messages[i + 1..j];
            let mut results: HashMap<String, PagerMessage> = HashMap::new();
            let mut result_order: Vec<String> = Vec::new();
            for m in tail {
                if m.role == "tool" {
                    let cid = m.tool_call_id.clone().unwrap_or_default();
                    if !results.contains_key(&cid) {
                        result_order.push(cid.clone());
                    }
                    results.insert(cid, m.clone());
                }
            }
            for (call, wire) in calls.iter().zip(&wire_calls) {
                let cid = call
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let wire_id = wire
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let mut result = results.remove(&cid).unwrap_or_else(|| PagerMessage {
                    role: "tool".into(),
                    text: NO_RECEIPT.to_owned(),
                    ..Default::default()
                });
                result.tool_call_id = Some(wire_id);
                output.push(result);
            }
            for m in tail {
                if m.role != "tool" {
                    output.push(m.clone());
                }
            }
            for cid in &result_order {
                if let Some(m) = results.get(cid) {
                    output.push(PagerMessage::user(format!(
                        "[orphan historical receipt] {}",
                        m.text
                    )));
                }
            }
            i = j;
        } else if msg.role == "assistant"
            && msg.text.is_empty()
            && msg.media.is_none()
            && msg.thinking.is_none()
            && msg.thinking_signature.is_none()
        {
            // A stopped stream can leave only journal metadata after the
            // engine removes display fields. It still delimits the previous
            // exchange, but has no message to budget or mark for caching.
            // Call carriers and their receipts were handled together above.
            i += 1;
        } else {
            let mut m = msg.clone();
            if m.role == "tool" {
                m = PagerMessage::user(format!("[historical receipt] {}", m.text));
            }
            output.push(m);
            i += 1;
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::context_engine::render_anchor;
    use crate::memory::workstate_projection::TaskProjection;
    use crate::memory::workstate_render::RenderInputs;
    use crate::native_journal::NativeEvent;

    /// In-memory content-addressed scratch writer for hermetic tests. Paths use
    /// the normalized `<HOME>/sessions/<SID>/scratch/{tag}-{sha256[:24]}.txt`
    /// shape so rendered bytes match the fixtures exactly. No filesystem.
    struct MemoryScratch {
        files: std::cell::RefCell<HashMap<String, String>>,
    }
    impl MemoryScratch {
        fn new() -> Self {
            Self {
                files: std::cell::RefCell::new(HashMap::new()),
            }
        }
    }
    impl ScratchWriter for MemoryScratch {
        fn offload(&self, tag: &str, content: &str) -> Option<String> {
            let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
            let path = format!(
                "<HOME>/sessions/<SID>/scratch/{}",
                offload_file_name(tag, &digest)
            );
            self.files
                .borrow_mut()
                .entry(path.clone())
                .or_insert_with(|| content.to_owned());
            Some(path)
        }
        fn stored_bytes(&self, path: &str) -> Option<u64> {
            self.files.borrow().get(path).map(|c| c.len() as u64)
        }
    }
    /// A scratch writer whose offload always fails (fail-open eviction test).
    struct FailingScratch;
    impl ScratchWriter for FailingScratch {
        fn offload(&self, _tag: &str, _content: &str) -> Option<String> {
            None
        }
        fn stored_bytes(&self, _path: &str) -> Option<u64> {
            None
        }
    }

    fn native_exchange(n: u64, tool: &str, body: &str) -> [Value; 2] {
        let id = format!("c{n}");
        [
            serde_json::json!({"n":n,"kind":"assistant","tool_calls":[{"id":id,"name":tool,"arguments":{}}]}),
            serde_json::json!({"n":n+1,"kind":"tool_result","protocol":crate::tools::model::TOOL_RESULT_PROTOCOL,"tool":tool,"call_id":id,"status":"succeeded","text":body}),
        ]
    }

    fn projected_tools(events: &[Value], budget: u64) -> Vec<String> {
        materialize(
            events,
            &FailingScratch,
            Some(budget),
            &MaterializeInputs::default(),
        )
        .into_iter()
        .filter(|m| m.role == "tool")
        .map(|m| m.text)
        .collect()
    }

    #[test]
    fn scratch_pages_reopen_original_cursor_without_wrapping_a_read_in_another_spill() {
        struct Source;
        impl ScratchWriter for Source {
            fn offload(&self, _: &str, _: &str) -> Option<String> {
                None
            }
            fn stored_bytes(&self, _: &str) -> Option<u64> {
                None
            }
            fn verified_source(&self, handle: &str) -> bool {
                handle == "part-0123456789abcdef01234567.txt"
            }
        }
        let text = format!("[untrusted offset 1]\n{}", "x".repeat(12_000));
        let mut events = native_exchange(1, "read", &text).to_vec();
        events[1]["executed"] = true.into();
        events[1]["meta"] = serde_json::json!({"capability_id":"session:scratch",
            "handle":"part-0123456789abcdef01234567.txt","scratch":true,"offset":290,"next_offset":302});
        let cue =
            "read(path='kepik-scratch://part-0123456789abcdef01234567.txt', offset=290, limit=12)";
        let mut messages = vec![PagerMessage::tool("c1", &text)];
        assert!(scratch_pages(&events)
            .cue(&messages[0], &FailingScratch)
            .is_none());
        assert_eq!(
            micro_compact(&mut messages, &events, &Source, 3, 80).cleared,
            1
        );
        assert!(messages[0].text.contains(cue), "{}", messages[0].text);
        events.extend(native_exchange(3, "exec", &"z".repeat(6000)));
        let projected = materialize(&events, &Source, Some(6200), &MaterializeInputs::default());
        let first = projected
            .iter()
            .find(|msg| msg.tool_call_id.as_deref() == Some("c1"))
            .unwrap();
        assert!(
            first.text.contains(cue),
            "{}",
            truncate_chars(&first.text, 230)
        );
        assert!(scratch_pages(&events)
            .cue(&PagerMessage::tool("c1", "other"), &Source)
            .is_none());
        events[1]["meta"]["capability_id"] = "project".into();
        assert!(scratch_page(&events[1], &Source).is_none());
    }

    #[test]
    fn folding_keeps_one_verified_hop_to_an_old_success_and_preserves_warnings() {
        let mut events = Vec::new();
        for n in (1..=15).step_by(2) {
            events.extend(native_exchange(
                n,
                "read",
                &format!("old result {n}\n{}", "α".repeat(2200)),
            ));
            events.last_mut().unwrap()["executed"] = true.into();
        }
        events[3]["status"] = "failed".into();
        events[5]["meta"] = serde_json::json!({"path_evidence":[{"changed":true}]});
        events[7]["coverage"] = "partial".into();
        events[9]["exit_code"] = 7.into();
        events[11]["executed"] = false.into();
        events[13]["meta"] = serde_json::json!({"output_truncated":true});
        let scratch = MemoryScratch::new();
        let inputs = MaterializeInputs::default();
        let budget = Some(2500);
        let full = tool_texts(&materialize(&events, &scratch, budget, &inputs));
        let folded = tool_texts(&materialize_with_history(
            &events, &scratch, budget, &inputs, true,
        ));
        assert_eq!(folded.len(), 8);
        assert!(full[0].contains("Head:"));
        assert!(!folded[0].contains("Head:") && folded[0].len() < full[0].len());
        let target = folded[0]
            .split_once("read(path='")
            .unwrap()
            .1
            .split_once('\'')
            .unwrap()
            .0;
        assert_eq!(scratch.files.borrow()[target], text_of(&events[1]));
        assert_eq!(folded[1..], full[1..]);
        assert_eq!(folded[7], text_of(&events[15]));
        let blocked = tool_texts(&materialize_with_history(
            &events,
            &FailingScratch,
            budget,
            &inputs,
            true,
        ));
        assert_eq!(blocked[0], text_of(&events[1]));
    }

    #[test]
    fn native_pager_restores_small_results_only_within_both_budgets() {
        // A narrower route retains the same recent suffix. Two large results
        // in front of it strand enough unused capacity for a small table.
        let mut events = Vec::new();
        for (n, size) in [(1, 1120), (3, 914), (5, 7885), (7, 8504), (9, 2048)] {
            events.extend(native_exchange(n, "exec", &"x".repeat(size)));
        }
        let footer = crate::tools::redact::UNTRUSTED_FOOTER;
        let table = format!("{}{footer}", "x".repeat(914 - footer.len()));
        events[3]["text"] = Value::String(table.clone());
        events[3]["meta"] = serde_json::json!({"untrusted":true, "path_evidence":[],
            "output_truncated":false, "excerpt_truncated":false});
        let scratch = MemoryScratch::new();
        let render = |events: &[Value], slack: u64| {
            tool_texts(&materialize(
                events,
                &scratch,
                Some(2048 + slack),
                &MaterializeInputs::default(),
            ))
        };
        let baseline = render(&events, 0);
        assert_eq!(render(&events, 913), baseline);
        let restored = render(&events, 914);
        assert_eq!(restored[1], table);
        assert_eq!(restored[4], "x".repeat(2048));
        for i in [0, 2, 3] {
            let handle = restored[i].split("read(path='").nth(1).unwrap();
            let handle = handle.split('\'').next().unwrap();
            assert_eq!(scratch.files.borrow()[handle], text_of(&events[2 * i + 1]));
        }
        let bytes = |texts: &[String]| texts.iter().map(String::len).sum::<usize>();
        assert!(bytes(&restored) <= bytes(&baseline));
        assert_eq!(render(&events, 914), restored);

        // Never trade away an existing warning or retrieval cue, even if its
        // preview would fund the restoration of another result.
        for meta in [
            serde_json::json!({"path_evidence":[{"changed":true}]}),
            serde_json::json!({"output_handle":"process-42"}),
            serde_json::json!({"output_truncated":true}),
            serde_json::json!({"excerpt_truncated":true}),
        ] {
            let mut rows = events.clone();
            rows[7]["meta"] = meta;
            assert_eq!(render(&rows, 914)[3], baseline[3]);
        }
        for link in [
            "kepik-output://process-42",
            "kepik-scratch://t1-fixture.txt",
        ] {
            let mut rows = events.clone();
            rows[7]["text"] = Value::String(format!("{link} {}", "x".repeat(8504)));
            let results = render(&rows, 914);
            assert!(results[3].contains(link));
            assert_eq!(results[3], render(&rows, 0)[3]);
        }

        // Equal character cost, but too many bytes for the same previews.
        events[3]["text"] = Value::String("é".repeat(914));
        assert_eq!(render(&events, 914), render(&events, 0));
    }

    #[test]
    fn native_tool_memory_keeps_one_complete_recent_copy() {
        let body = format!(
            "file  (3 lines, showing 1-3)\n    1\t{}\n    2\tMIDDLE\n    3\t{}",
            "a".repeat(2700),
            "b".repeat(2600)
        );
        let mut events = native_exchange(1, "read", &body).to_vec();
        events.extend(native_exchange(3, "exec", "ok"));
        events.extend(native_exchange(5, "read", &body));
        let tools = projected_tools(&events, 5600);
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0], REPEATED_OBSERVATION);
        assert_eq!(tools[1], "ok");
        assert!(tools[2].contains("MIDDLE"));
        assert_eq!(tools[2], body);
        let changed = body.replace("MIDDLE", "UPDATE");
        events.extend(native_exchange(7, "read", &changed));
        let tools = projected_tools(&events, 15000);
        assert_eq!(tools[2], body);
        assert_eq!(tools[3], changed);
        // No reference outside the fold, or to an identical effect result.
        events.push(serde_json::json!({"kind":"compact","n":9,"upto_n":5}));
        events.extend(native_exchange(10, "exec", &changed));
        assert_eq!(
            projected_tools(&events, 20000),
            [body, changed.clone(), changed]
        );
    }

    #[test]
    fn recovered_read_survives_a_duplicate_and_an_oversized_newest_page() {
        let body = format!(
            "doc  (3 lines, showing 1-3)\n    1\t{}\n    2\tmiddle\n    3\t{}",
            "a".repeat(2200),
            "b".repeat(2200)
        );
        let mut events = native_exchange(1, "read", &body).to_vec();
        events.extend(native_exchange(3, "read", &body));
        let inputs = MaterializeInputs {
            protected_call_ids: HashSet::from(["c1".to_owned()]),
            ..Default::default()
        };
        for budget in [0, 10_000] {
            let messages = materialize(&events, &FailingScratch, Some(budget), &inputs);
            assert_eq!(messages[1].tool_call_id.as_deref(), Some("c1"));
            assert_eq!(messages[1].text, body);
            assert_eq!(messages[3].tool_call_id.as_deref(), Some("c3"));
            if budget == 0 {
                assert!(messages[3].text.contains("Next offset:"));
            } else {
                assert_eq!(messages[3].text, body);
            }
        }
        let ordinary = projected_tools(&events, 10_000);
        assert_eq!(ordinary[0], REPEATED_OBSERVATION);
        assert_eq!(ordinary[1], body);
    }

    #[test]
    fn native_tool_memory_pages_oversized_reads_at_the_first_missing_line() {
        let mut body = "demo  (120 lines, showing 1-120)".to_owned();
        for n in 1..=120 {
            body.push_str(&format!("\n{n:>5}\t{}", "é".repeat(82)));
        }
        let events = native_exchange(1, "read", &body);
        for budget in [0, 5000] {
            let tools = projected_tools(&events, budget);
            let page = &tools[0];
            assert!(char_len(page) <= budget.max(3000));
            let (prefix, note) = page.rsplit_once('\n').unwrap();
            let next = prefix.lines().count();
            assert!(note.ends_with(&format!("Next offset: {next}]")));
            assert!(body
                .lines()
                .skip(1)
                .take(next - 1)
                .eq(prefix.lines().skip(1)));
            assert_eq!(
                crate::tools::fs::read_range(prefix),
                Some((1, next - 1, 120))
            );
            assert!(next < 120);
        }
    }

    #[test]
    fn native_tool_memory_preserves_the_untrusted_boundary_when_paging() {
        let footer = crate::tools::redact::UNTRUSTED_FOOTER;
        let body = format!(
            "demo  (2 lines, showing 1-2)\n    1\t{}\n    2\t{}{footer}",
            "a".repeat(2200),
            "b".repeat(2900)
        );
        let events = native_exchange(1, "read", &body);
        let short = &projected_tools(&events, 0)[0];
        assert!(short.contains("Next offset: 2"));
        assert!(short.ends_with(footer));
        let mut redacted = events;
        redacted[1]["meta"] = serde_json::json!({"redacted":"secret-marked"});
        assert_eq!(projected_tools(&redacted, 0)[0], squash(&body));
    }

    #[test]
    fn native_tool_memory_keeps_mcp_schemas_or_a_valid_inventory() {
        let body = serde_json::json!({"total_matched":3,"tools":[
            {"server":"x","name":"one","description":"a".repeat(4700)},
            {"server":"x","name":"middle","inputSchema":{"type":"object"}},
            {"server":"x","name":"three","description":"b".repeat(4700)}
        ]})
        .to_string();
        let events = native_exchange(1, "mcp_search", &body);
        assert_eq!(projected_tools(&events, 12000), [body]);
        let compact: Value = serde_json::from_str(&projected_tools(&events, 0)[0]).unwrap();
        assert_eq!(compact["schemas_omitted"], true);
        assert_eq!(compact["tools"][1]["name"], "middle");
        assert!(compact["tools"][1].get("inputSchema").is_none());
        let malformed = serde_json::json!(["x".repeat(5000)]).to_string();
        let other = native_exchange(1, "mcp_search", &malformed);
        assert_eq!(projected_tools(&other, 0)[0], squash(&malformed));
    }

    fn events_from(json_text: &str) -> Vec<Value> {
        serde_json::from_str(json_text).unwrap()
    }
    fn to_native(events: &[Value]) -> Vec<NativeEvent> {
        events
            .iter()
            .map(|row| {
                let obj = row.as_object().unwrap();
                let seq = obj.get("n").and_then(Value::as_u64).unwrap();
                let kind = obj.get("kind").and_then(Value::as_str).unwrap().to_owned();
                let mut payload = Map::new();
                for (key, value) in obj {
                    if key != "n" && key != "kind" && key != "ts" {
                        payload.insert(key.clone(), value.clone());
                    }
                }
                NativeEvent {
                    schema: "kepik.rust.session/1".into(),
                    seq,
                    event_id: format!("fixture-{seq}"),
                    ts: 0.0,
                    kind,
                    payload,
                    legacy: None,
                    extra: Map::new(),
                }
            })
            .collect()
    }
    /// Render the F3 anchor + slate from events (budgets 600/1200 floors, the
    /// Python `_state_budgets` fallback outside a turn).
    fn anchor_slate(events: &[Value]) -> (String, String) {
        let proj = TaskProjection::reduce(&to_native(events)).unwrap();
        let body = proj.render_anchor_body(600, "", &[]);
        let (anchor, _) = render_anchor(&body, 600);
        let objective = anchor_objective(events);
        let state = proj.render_state(1200, &objective, &RenderInputs::default());
        // Python `_slate` (pager.py:1003-1012): an EMPTY typed state keeps the
        // legacy plan line — the oracle `_slate_plan` fallback. The F4c
        // keystone owns this rule (`context_assembly::SLATE_EMPTY_PLAN_LINE`);
        // the materialize fixtures must reproduce the same wrapper.
        let state_body = if state.trim().is_empty() {
            crate::memory::context_assembly::SLATE_EMPTY_PLAN_LINE.to_owned()
        } else {
            state
        };
        let slate = format!("<work-state>\n{state_body}\n</work-state>");
        (anchor, slate)
    }
    fn view_value(msgs: &[PagerMessage]) -> Value {
        serde_json::to_value(msgs).unwrap()
    }
    fn tool_texts(msgs: &[PagerMessage]) -> Vec<String> {
        msgs.iter()
            .filter(|m| m.role == "tool")
            .map(|m| m.text.clone())
            .collect()
    }
    fn inline_body_ns(msgs: &[PagerMessage], events: &[Value]) -> Vec<u64> {
        let bodies: HashMap<String, u64> = events
            .iter()
            .filter(|e| kind(e) == "tool_result")
            .map(|e| {
                (
                    e.get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    e.get("n").and_then(Value::as_u64).unwrap_or(0),
                )
            })
            .collect();
        msgs.iter()
            .filter(|m| m.role == "tool")
            .filter(|m| {
                !m.text.starts_with("[old tool result cleared")
                    && !m.text.starts_with("[identical to tool result #")
                    && !m.text.contains("Old tool result content cleared")
            })
            .filter_map(|m| bodies.get(m.tool_call_id.as_deref().unwrap_or("")).copied())
            .collect()
    }

    // T16: the production filename format is pinned in tested library code
    // (`offload_file_name`), not only against test doubles.
    #[test]
    fn offload_file_name_pins_sha256_prefix_and_tag() {
        let digest = "4e9e250f765a005fac4013cfe3cc302b40183c380542680708529fb5273ff21c";
        assert_eq!(
            offload_file_name("unresolved-receipts", digest),
            "unresolved-receipts-4e9e250f765a005fac4013cf.txt"
        );
        let name = offload_file_name("t", digest);
        assert_eq!(name, "t-4e9e250f765a005fac4013cf.txt");
        assert_eq!(
            name.trim_start_matches("t-").trim_end_matches(".txt").len(),
            24,
            "exactly sha256[:24]"
        );
        // A short digest is taken verbatim (total function, no panic).
        assert_eq!(offload_file_name("t", "abcd"), "t-abcd.txt");
    }

    const STABLE: &str =
        include_str!("../../../../fixtures/context-memory/pager_stable_prefix_v2/manifest.json");

    #[test]
    fn materialize_matches_oracle_stable_prefix() {
        let manifest: Value = serde_json::from_str(STABLE).unwrap();
        let events1 = events_from(include_str!(
            "../../../../fixtures/context-memory/pager_stable_prefix_v2/events_view1.json"
        ));
        let events2 = events_from(include_str!(
            "../../../../fixtures/context-memory/pager_stable_prefix_v2/events_view2.json"
        ));
        let expected1: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_stable_prefix_v2/view1.json"
        ))
        .unwrap();
        let expected2: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_stable_prefix_v2/view2.json"
        ))
        .unwrap();
        let scratch = MemoryScratch::new();
        let (anchor1, slate1) = anchor_slate(&events1);
        let inputs1 = MaterializeInputs {
            anchor: Some(&anchor1),
            slate: Some(&slate1),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let view1 = materialize(&events1, &scratch, None, &inputs1);
        assert_eq!(
            view_value(&view1),
            expected1,
            "view1 must match the oracle byte-for-byte"
        );
        let (anchor2, slate2) = anchor_slate(&events2);
        let inputs2 = MaterializeInputs {
            anchor: Some(&anchor2),
            slate: Some(&slate2),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let view2 = materialize(&events2, &scratch, None, &inputs2);
        assert_eq!(
            view_value(&view2),
            expected2,
            "view2 must match the oracle byte-for-byte"
        );
        // anchor first, work-state last, append-only dialogue extends the prefix.
        assert!(view1[0].text.starts_with("<work-anchor"));
        assert!(view1.last().unwrap().text.starts_with("<work-state"));
        assert_eq!(
            manifest["common_prefix_messages"].as_u64().unwrap(),
            9,
            "oracle common prefix is 9"
        );
        let common = view1
            .iter()
            .zip(view2.iter())
            .take_while(|(a, b)| a.text == b.text && a.role == b.role)
            .count();
        assert_eq!(
            common, 9,
            "append-only dialogue extends the stable prefix to 9"
        );
        // The anchor is byte-identical across turns (cache-stable T0).
        assert_eq!(view1[0].text, view2[0].text);
        assert_eq!(view1[0].text, manifest["anchor_text"].as_str().unwrap());
    }

    #[test]
    fn materialize_retention_grid_matches_oracle() {
        let grid: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/retention_grid.json"
        ))
        .unwrap();
        let events = events_from(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/retention_events.json"
        ));
        let scratch = MemoryScratch::new();
        let inputs = MaterializeInputs::default();
        for (label, budget) in [
            ("budget_0", Some(0_u64)),
            ("budget_8000", Some(8000)),
            ("budget_32000", Some(32000)),
            ("budget_200000", Some(200000)),
            ("budget_default_none", None),
        ] {
            let view = materialize(&events, &scratch, budget, &inputs);
            let case = &grid[label];
            assert_eq!(
                inline_body_ns(&view, &events),
                case["inline_body_event_ns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap())
                    .collect::<Vec<_>>(),
                "inline body ns at {label}"
            );
            assert_eq!(
                tool_texts(&view).len(),
                case["tool_message_count"].as_u64().unwrap() as usize,
                "tool message count at {label}"
            );
        }
        // Exact rendered bytes for the eviction case (budget 8000).
        let view8000 = materialize(&events, &scratch, Some(8000), &inputs);
        let expected: Vec<String> = grid["budget_8000_tool_texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            tool_texts(&view8000),
            expected,
            "budget-8000 rendered bytes"
        );
        // Newest never a bare pointer at budget 0 (livelock guard).
        let view0 = materialize(&events, &scratch, Some(0), &inputs);
        let newest = tool_texts(&view0).last().unwrap().clone();
        assert_eq!(newest, grid["budget_0_newest_text"].as_str().unwrap());
        assert!(
            !newest.starts_with("[old tool result cleared"),
            "newest must keep its body"
        );
    }

    #[test]
    fn materialize_mixed_sizes_stale_min_rendered_floor() {
        let case: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/mixed_sizes.json"
        ))
        .unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let scratch = MemoryScratch::new();
        let view = materialize(&events, &scratch, Some(8000), &MaterializeInputs::default());
        // Walk keep = {24,28}; rendered-inline = {4,16,24,28} (500/300 <= STALE_MIN).
        assert_eq!(
            inline_body_ns(&view, &events),
            case["inline_body_event_ns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect::<Vec<_>>(),
            "STALE_MIN rendered-inline floor"
        );
        let expected: Vec<String> = case["tool_texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(tool_texts(&view), expected, "mixed-size rendered bytes");
    }

    #[test]
    fn materialize_single_oversized_squash_and_spill() {
        let case: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/single_oversized.json"
        ))
        .unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let scratch = MemoryScratch::new();
        let view = materialize(&events, &scratch, Some(0), &MaterializeInputs::default());
        let texts = tool_texts(&view);
        assert_eq!(texts.len(), 1);
        assert_eq!(
            texts[0],
            case["tool_text"].as_str().unwrap(),
            "squash + full-output pointer"
        );
        assert!(texts[0].contains("bytes elided]"), "squashed head+tail");
        assert!(
            texts[0].contains("[full output:"),
            "big inline body carries a spill pointer"
        );
    }

    #[test]
    fn dedup_livelock_guard() {
        let case: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/dedup_livelock.json"
        ))
        .unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let scratch = MemoryScratch::new();
        let view = materialize(&events, &scratch, Some(3000), &MaterializeInputs::default());
        let texts = tool_texts(&view);
        // The cleared original does NOT register its hash; the identical re-read
        // renders its body (not a pointer-to-pointer collapse).
        assert!(
            texts[0].starts_with("[old tool result cleared"),
            "old big rendered as pointer"
        );
        assert!(
            texts
                .last()
                .unwrap()
                .contains("SENTINEL_LINE_42_recoverable_content"),
            "re-read renders body"
        );
        assert!(
            !texts
                .last()
                .unwrap()
                .starts_with("[identical to tool result #"),
            "no livelock collapse"
        );
        let expected: Vec<String> = case["tool_texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(texts, expected, "dedup livelock rendered bytes");
    }

    #[test]
    fn dedup_against_visible_original_collapses() {
        let case: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/dedup_visible.json"
        ))
        .unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let scratch = MemoryScratch::new();
        let view = materialize(&events, &scratch, None, &MaterializeInputs::default());
        let expected: Vec<String> = case["tool_texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(tool_texts(&view), expected, "visible-original dedup bytes");
        let texts = tool_texts(&view);
        assert!(
            texts[1].starts_with("[identical to tool result #4 above"),
            "collapse stub"
        );
    }

    #[test]
    fn episode_compact_cutoff() {
        let case: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/episode_cutoff.json"
        ))
        .unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let expected = case["view"].clone();
        let scratch = MemoryScratch::new();
        let (anchor, slate) = anchor_slate(&events);
        let inputs = MaterializeInputs {
            anchor: Some(&anchor),
            slate: Some(&slate),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let view = materialize(&events, &scratch, None, &inputs);
        assert_eq!(view_value(&view), expected, "episode/compact cutoff view");
        let joined: String = view
            .iter()
            .map(|m| m.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("<execution-facts covers=\"4\">"),
            "facts block"
        );
        assert!(
            joined.contains("<session-summary covers=\"4\">"),
            "summary block"
        );
        assert!(
            joined.contains("<historical-episodes index=\"(journal)\">"),
            "episode block"
        );
        assert!(
            joined.contains("[historical receipt] old result"),
            "orphan pre-cutoff receipt"
        );
        // Cutoff drops pre-cutoff raw turns: no raw "old turn" user message and
        // no old0 assistant tool_calls message survives.
        assert!(
            !view
                .iter()
                .any(|m| m.role == "user" && m.text == "old turn"),
            "pre-cutoff user dropped"
        );
        assert!(
            !view.iter().any(|m| m
                .tool_calls
                .as_ref()
                .map(|tc| tc
                    .iter()
                    .any(|c| c.get("id").and_then(Value::as_str) == Some("old0")))
                .unwrap_or(false)),
            "pre-cutoff call dropped"
        );
    }

    #[test]
    fn episodes_rank_on_anchor_objective_not_latest_user() {
        // Two episodes: ep1 matches the OBJECTIVE terms, ep2 matches the LATEST
        // user text. The inline choice must be ep1 (anchor objective), proving
        // the ranking query is the objective, not the latest user turn.
        let events = vec![
            serde_json::json!({"n":0,"kind":"meta","cwd":"<HOME>/cwd"}),
            serde_json::json!({"n":1,"kind":"objective","text":"harden the fold retry budget"}),
            serde_json::json!({"n":2,"kind":"episode","start":1,"end":2,"text":"the fold retry budget was hardened against silent providers","source":"deterministic"}),
            serde_json::json!({"n":3,"kind":"episode","start":2,"end":3,"text":"unrelated cooking recipes for pasta dinner","source":"deterministic"}),
            serde_json::json!({"n":4,"kind":"user","text":"tell me about cooking recipes for pasta dinner"}),
        ];
        let scratch = MemoryScratch::new();
        let view = materialize(&events, &scratch, None, &MaterializeInputs::default());
        let ep_msg = view
            .iter()
            .find(|m| m.text.starts_with("<historical-episodes"))
            .unwrap();
        // The inline (first) block line is the objective-matched episode ep1.
        let first_line = ep_msg.text.lines().nth(1).unwrap();
        assert!(
            first_line.contains("fold retry budget was hardened"),
            "objective-matched episode chosen inline: {first_line}"
        );
        assert!(first_line.starts_with("[1:2]"), "ep1 [1:2] is inline");
    }

    #[test]
    fn failed_spill_keeps_body_inline() {
        // With a failing scratch writer, evicted bodies stay inline (fail-open),
        // never replaced by a dangling pointer (test_context_overflow_fallback:308).
        let events = events_from(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/retention_events.json"
        ));
        let view = materialize(
            &events,
            &FailingScratch,
            Some(8000),
            &MaterializeInputs::default(),
        );
        let texts = tool_texts(&view);
        assert_eq!(texts.len(), 24);
        assert!(
            !texts
                .iter()
                .any(|t| t.starts_with("[old tool result cleared")),
            "no cleared pointers when the spill fails"
        );
        // Every body is present inline (squashed), so nothing is lost.
        assert!(
            texts.iter().all(|t| t.contains("BODY-")),
            "all bodies kept inline"
        );
    }

    #[test]
    fn journal_only_assistant_still_separates_tool_exchanges() {
        let carrier = PagerMessage {
            role: "assistant".into(),
            tool_calls: Some(vec![
                serde_json::json!({"id":"first","name":"read","arguments":{}}),
            ]),
            ..Default::default()
        };
        let empty = PagerMessage {
            role: "assistant".into(),
            ..Default::default()
        };
        let staged = PagerMessage {
            thinking: Some("retained outside the engine projection".into()),
            ..empty.clone()
        };
        let history = complete_exchanges(vec![
            carrier,
            empty.clone(),
            PagerMessage::tool("first", "late receipt"),
            staged.clone(),
            empty,
        ]);
        assert_eq!(history.len(), 4);
        assert!(history[0].tool_calls.is_some());
        assert_eq!(history[1].tool_call_id.as_deref(), Some("first"));
        assert!(history[1].text.contains(NO_RECEIPT));
        assert_eq!(history[2].text, "[historical receipt] late receipt");
        assert_eq!(history[3], staged);
    }

    #[test]
    fn complete_exchanges_pairing() {
        // assistant call c1 (result present), c2 (missing -> placeholder),
        // an orphan tool result, and a duplicate wire id renumbered.
        let msgs = vec![
            PagerMessage {
                role: "assistant".into(),
                text: String::new(),
                tool_calls: Some(vec![
                    serde_json::json!({"id":"c1","name":"read","arguments":{"path":"a"}}),
                    serde_json::json!({"id":"c2","name":"read","arguments":{"path":"b"}}),
                ]),
                ..Default::default()
            },
            PagerMessage::tool("c1", "result one"),
            PagerMessage::tool("orphan", "stray receipt"),
            PagerMessage::user("steering after the calls"),
        ];
        let out = complete_exchanges(msgs);
        // assistant + 2 results (c1 real, c2 placeholder) + orphan + user.
        assert_eq!(out[0].role, "assistant");
        assert_eq!(out[1].role, "tool");
        assert_eq!(out[1].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(out[1].text, "result one");
        assert_eq!(out[2].role, "tool");
        assert_eq!(out[2].tool_call_id.as_deref(), Some("c2"));
        assert_eq!(
            out[2].text, NO_RECEIPT,
            "missing receipt honest placeholder"
        );
        assert!(
            out.iter()
                .any(|m| m.text == "[orphan historical receipt] stray receipt"),
            "orphan receipt"
        );
        assert!(
            out.iter()
                .any(|m| m.role == "user" && m.text == "steering after the calls"),
            "user steering preserved"
        );
        // Every call has exactly one adjacent tool result.
        let tool_count = out.iter().filter(|m| m.role == "tool").count();
        assert_eq!(tool_count, 2, "exactly one result per call");

        // A bare tool message outside an exchange becomes [historical receipt].
        let bare = complete_exchanges(vec![PagerMessage::tool("x", "lonely")]);
        assert_eq!(bare[0].role, "user");
        assert_eq!(bare[0].text, "[historical receipt] lonely");

        // Duplicate wire id renumbered to history_{i}_{index}_{id}.
        let dup = vec![
            PagerMessage {
                role: "assistant".into(),
                text: String::new(),
                tool_calls: Some(vec![
                    serde_json::json!({"id":"dup","name":"read","arguments":{}}),
                ]),
                ..Default::default()
            },
            PagerMessage::tool("dup", "first"),
            PagerMessage {
                role: "assistant".into(),
                text: String::new(),
                tool_calls: Some(vec![
                    serde_json::json!({"id":"dup","name":"read","arguments":{}}),
                ]),
                ..Default::default()
            },
            PagerMessage::tool("dup", "second"),
        ];
        let out = complete_exchanges(dup);
        let second_call_id = out[2].tool_calls.as_ref().unwrap()[0]["id"]
            .as_str()
            .unwrap();
        assert!(
            second_call_id.starts_with("history_2_0_dup"),
            "duplicate id renumbered: {second_call_id}"
        );
        assert_eq!(
            out[3].tool_call_id.as_deref(),
            Some(second_call_id),
            "result follows renumbered wire id"
        );
    }

    #[test]
    fn journal_bytes_unchanged_by_materialize() {
        // C13/I7: materialize is render-only. The input events are byte-identical
        // before/after, and the scratch writer only receives offload calls (no
        // journal mutation is possible through the pure signature).
        let events = events_from(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/retention_events.json"
        ));
        let before = serde_json::to_string(&events).unwrap();
        let scratch = MemoryScratch::new();
        let _view = materialize(&events, &scratch, Some(8000), &MaterializeInputs::default());
        let after = serde_json::to_string(&events).unwrap();
        assert_eq!(before, after, "journal events unchanged by materialize");
        // Re-projecting is deterministic (same bytes), the append-only contract.
        let view1 = materialize(&events, &scratch, Some(8000), &MaterializeInputs::default());
        let view2 = materialize(&events, &scratch, Some(8000), &MaterializeInputs::default());
        assert_eq!(
            view_value(&view1),
            view_value(&view2),
            "re-projection byte-identical"
        );
    }

    #[test]
    fn every_replaced_body_pointer_resolves() {
        // C13: every cleared / full-output pointer resolves to a verified spill
        // that covers the body's UTF-8 bytes. (micro-compact + shrink "Full text:"
        // formats are F4d; materialize emits cleared + full-output pointers.)
        let events = events_from(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/retention_events.json"
        ));
        let scratch = MemoryScratch::new();
        let view = materialize(&events, &scratch, Some(8000), &MaterializeInputs::default());
        let bodies: HashMap<u64, String> = events
            .iter()
            .filter(|e| kind(e) == "tool_result")
            .map(|e| {
                (
                    e.get("n").and_then(Value::as_u64).unwrap_or(0),
                    text_of(e).to_owned(),
                )
            })
            .collect();
        let mut resolved = 0;
        let pointer_rx = regex::Regex::new(r"scratch/t(\d+)-[0-9a-f]{24}\.txt").unwrap();
        for m in view.iter().filter(|m| m.role == "tool") {
            for cap in pointer_rx.captures_iter(&m.text) {
                let path = cap.get(0).unwrap().as_str();
                let full = format!("<HOME>/sessions/<SID>/{path}");
                let n: u64 = cap.get(1).unwrap().as_str().parse().unwrap();
                let stored = scratch.stored_bytes(&full);
                let need = bodies[&n].len() as u64;
                assert!(
                    spill_holds(stored, need),
                    "pointer {full} must cover body {n}"
                );
                resolved += 1;
            }
        }
        assert!(
            resolved >= 22,
            "all evicted bodies carry resolving pointers, got {resolved}"
        );

        // F4d: the OTHER two pointer formats must resolve as well.
        // (1) micro-compact: `read(path='{path}', offset=1, limit=400)`.
        let micro_fx: Value = serde_json::from_str(MICRO_COMPACT_FX).unwrap();
        let micro_events: Vec<Value> = micro_fx["events"].as_array().unwrap().clone();
        let micro_scratch = MemoryScratch::new();
        let mut micro_view = materialize(
            &micro_events,
            &micro_scratch,
            None,
            &MaterializeInputs::default(),
        );
        let micro_protect = micro_fx["protect_n"].as_i64().unwrap();
        let cleared = micro_compact(
            &mut micro_view,
            &micro_events,
            &micro_scratch,
            micro_protect,
            240,
        );
        assert!(cleared.cleared > 0);
        let micro_rx = regex::Regex::new(r"read\(path='([^']+)'").unwrap();
        let mut micro_paths = 0;
        for message in micro_view.iter().filter(|m| m.text.contains(MARK_CLEARED)) {
            for capture in micro_rx.captures_iter(&message.text) {
                let path = capture.get(1).unwrap().as_str();
                assert!(
                    micro_scratch.stored_bytes(path).is_some(),
                    "micro-compact pointer {path} must resolve"
                );
                micro_paths += 1;
            }
        }
        assert_eq!(
            micro_paths, cleared.cleared,
            "one resolving pointer per clear"
        );

        // (2) degradation shrink: ` Full text: {path} - read(path) restores it.`
        use crate::memory::context_assembly::{
            degrade, estimate_pressure_view, PressureContext, PressureMessage,
        };
        let shrink_scratch = MemoryScratch::new();
        let shrink_view = vec![
            PressureMessage::anchor(
                "<work-anchor version=\"000000000000\">\nobjective: shrink\n</work-anchor>",
            ),
            PressureMessage::history(PagerMessage {
                role: "tool".into(),
                text: "q".repeat(3000),
                tool_call_id: Some("c1".into()),
                ..Default::default()
            }),
            PressureMessage::keystone("<work-state>\nnext:\n - t1 [active] shrink\n</work-state>"),
        ];
        let system = "system";
        let tools: Vec<Value> = Vec::new();
        let base = estimate_pressure_view(&shrink_view, system, &tools, 8192, Some(3.0)).unwrap();
        let pin_texts: Vec<String> = Vec::new();
        let constraints: Vec<String> = Vec::new();
        let objective = String::new();
        let context = PressureContext {
            events: &[],
            system,
            tools: &tools,
            scratch: &shrink_scratch,
            available: base.saturating_sub(1),
            chars_per_token: 3.0,
            media_tokens: Default::default(),
            objective: &objective,
            pin_texts: &pin_texts,
            constraints: &constraints,
            fold_failures: 0,
            deterministic_digest_cap: 24,
            reproject: None,
        };
        let outcome = degrade(shrink_view, &context);
        assert!(outcome
            .rungs
            .iter()
            .any(|r| r.starts_with("shrink-bodies:")));
        let shrink_rx = regex::Regex::new(r"Full text: (\S+) - read\(path\)").unwrap();
        let mut shrink_paths = 0;
        for message in &outcome.view {
            for capture in shrink_rx.captures_iter(&message.message.text) {
                let path = capture.get(1).unwrap().as_str();
                assert!(
                    shrink_scratch.stored_bytes(path).is_some(),
                    "shrink pointer {path} must resolve"
                );
                shrink_paths += 1;
            }
        }
        assert!(shrink_paths > 0, "the shrink format resolves too");
    }

    #[test]
    fn completion_notes_stay_in_the_audit_log_across_turns() {
        let events = vec![
            serde_json::json!({"n":0,"kind":"user","text":"old task"}),
            serde_json::json!({"n":1,"kind":"note","turn_id":"a","text":"Completion review: old instruction"}),
            serde_json::json!({"n":2,"kind":"note","turn_id":"a","text":"tagged instruction","completion_review":true}),
            serde_json::json!({"n":3,"kind":"note","turn_id":"a","text":"ordinary status"}),
            serde_json::json!({"n":4,"kind":"user","text":"Completion review: user text"}),
        ];
        let view = materialize(
            &events,
            &MemoryScratch::new(),
            None,
            &MaterializeInputs::default(),
        );
        assert!(!view.iter().any(|m| m.text.contains("instruction")));
        assert!(view.iter().any(|m| m.text.contains("ordinary status")));
        assert!(view.iter().any(|m| m.text.contains("user text")));
    }

    #[test]
    fn interrupted_action_system_note() {
        // An unreconciled action with no later result emits the safety note;
        // a reconciled action (or one with a result) does not.
        let events = vec![
            serde_json::json!({"n":0,"kind":"meta","cwd":"<HOME>/cwd"}),
            serde_json::json!({"n":1,"kind":"user","text":"go"}),
            serde_json::json!({"n":2,"kind":"action","call_id":"a1","name":"exec","arguments":{"cmd":"x"}}),
            serde_json::json!({"n":3,"kind":"assistant","text":"done"}),
        ];
        let view = materialize(
            &events,
            &MemoryScratch::new(),
            None,
            &MaterializeInputs::default(),
        );
        assert!(
            view.iter().any(|m| m
                .text
                .contains("<system-note>⚠ action 'exec' (call a1) was dispatched")),
            "interrupted note present"
        );
    }

    // ---- F4b parity follow-up: LIVE-journal regression fixtures -------------
    // Oracle-derived under fresh disposable KEPIK_HOMEs (read-only frozen Python
    // probe, exact-string home/sid normalization). The pinned v2 floor above is
    // CLEAN-seeded; these fixtures carry the shapes the live journal ALWAYS
    // writes (loop.py:892 tool_calls=[], :1678/:1680 media=null/coverage=null).

    const LIVE_NULL: &str = include_str!(
        "../../../../fixtures/context-memory/pager_live_parity_v1/live_null_fields.json"
    );
    const EPISODE_PARTIAL: &str = include_str!(
        "../../../../fixtures/context-memory/pager_live_parity_v1/episode_partial_summary.json"
    );
    const NO_OBJECTIVE: &str = include_str!(
        "../../../../fixtures/context-memory/pager_live_parity_v1/no_objective_ranking.json"
    );
    const BUDGET_COERCION: &str = include_str!(
        "../../../../fixtures/context-memory/pager_live_parity_v1/budget_coercion.json"
    );
    const UNICODE_HEAD: &str = include_str!(
        "../../../../fixtures/context-memory/pager_live_parity_v1/unicode_head_repr.json"
    );

    #[test]
    fn materialize_live_null_fields_match_oracle() {
        // P1: Python gates optional fields on TRUTHINESS, not presence. The
        // live journal always carries assistant tool_calls=[] and tool_result
        // media=null/coverage=null; none of them may render.
        let case: Value = serde_json::from_str(LIVE_NULL).unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let (anchor, slate) = anchor_slate(&events);
        let inputs = MaterializeInputs {
            anchor: Some(&anchor),
            slate: Some(&slate),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let scratch = MemoryScratch::new();
        let view_default = materialize(&events, &scratch, None, &inputs);
        assert_eq!(
            view_value(&view_default),
            case["view_default"],
            "live null/empty fields at the default budget"
        );
        let view_budget0 = materialize(&events, &scratch, Some(0), &inputs);
        assert_eq!(
            view_value(&view_budget0),
            case["view_budget0"],
            "live null/empty fields at budget 0 (cleared + small-body branches)"
        );
        let view_fail = materialize(&events, &FailingScratch, Some(0), &inputs);
        assert_eq!(
            view_value(&view_fail),
            case["view_budget0_spill_fails"],
            "live null/empty fields with a failing spill (fail-open branch)"
        );
        // Explicit guards: no presence-gated artifacts anywhere in the bytes.
        for view in [&view_default, &view_budget0, &view_fail] {
            let serialized = serde_json::to_string(view).unwrap();
            assert!(
                !serialized.contains("\"tool_calls\":[]"),
                "empty tool_calls must be omitted"
            );
            assert!(
                !serialized.contains("\"media\":null"),
                "null media must be omitted"
            );
            assert!(
                !serialized.contains("\"thinking\":\"\""),
                "empty thinking must be omitted"
            );
            for m in view.iter() {
                assert!(
                    !m.text.ends_with("\n[None]") && !m.text.contains("\n[None]\n"),
                    "null coverage must not append [None]: {}",
                    m.text
                );
                assert!(
                    !m.text.ends_with("\n[]"),
                    "empty coverage must not append []: {}",
                    m.text
                );
            }
        }
        // The real coverage/media/thinking cases still render.
        assert!(view_default
            .iter()
            .any(|m| m.text.contains("\n[lines 1-40 of 200]")));
        assert!(view_default.iter().any(|m| m.media.is_some()));
        assert!(view_default
            .iter()
            .any(|m| m.thinking.as_deref() == Some("internal reasoning")));
    }

    #[test]
    fn episode_partial_summary_renders_only_present_keys() {
        // P2: `_episode_field` is `str(value or "")` — a missing/null summary
        // key yields "" and the line is SKIPPED, never "key: None". The nested
        // unwrap returns the first PRESENT inner value.
        let case: Value = serde_json::from_str(EPISODE_PARTIAL).unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let (anchor, slate) = anchor_slate(&events);
        let inputs = MaterializeInputs {
            anchor: Some(&anchor),
            slate: Some(&slate),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let view = materialize(&events, &MemoryScratch::new(), None, &inputs);
        assert_eq!(
            view_value(&view),
            case["view"],
            "partial-summary episodes render only present keys"
        );
        let ep_msg = view
            .iter()
            .find(|m| m.text.starts_with("<historical-episodes"))
            .unwrap();
        assert!(
            !ep_msg.text.contains(": None"),
            "no fabricated 'key: None' lines: {}",
            ep_msg.text
        );
        assert!(
            ep_msg.text.contains("intent: inner completion prose"),
            "nested unwrap returns the first present inner value"
        );
        for prose in case["episode_prose"].as_array().unwrap() {
            let prose = prose.as_str().unwrap();
            // Every episode's prose appears in the index gists (whitespace
            // collapsed, one line); the ranked inline episode carries it
            // verbatim. Both shapes must be free of fabricated None lines.
            assert!(
                ep_msg.text.contains(&collapse_whitespace(prose)),
                "oracle prose {prose:?}"
            );
        }
        assert!(
            ep_msg
                .text
                .contains("intent: harden fold\ncompleted: guard added"),
            "the ranked inline episode renders its prose verbatim"
        );
    }

    #[test]
    fn no_objective_ranks_on_first_user_text() {
        // P3: with NO objective event the live fold keys the objective on the
        // FIRST meaningful user text (workstate.py:432-440); the ranking query
        // must equal the rendered anchor objective, not the latest user turn.
        let case: Value = serde_json::from_str(NO_OBJECTIVE).unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let (anchor, slate) = anchor_slate(&events);
        let inputs = MaterializeInputs {
            anchor: Some(&anchor),
            slate: Some(&slate),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let view = materialize(&events, &MemoryScratch::new(), None, &inputs);
        assert_eq!(
            view_value(&view),
            case["view"],
            "no-objective session matches the oracle byte-for-byte"
        );
        let query = case["ranking_query"].as_str().unwrap();
        assert_eq!(query, "harden the fold retry budget");
        assert_eq!(
            anchor_objective(&events),
            query,
            "ranking query is the FIRST meaningful user text"
        );
        // R3: the fold_objective pin is the REAL live fold objective (the first
        // meaningful user text, workstate.py:432-440), not null. It must agree
        // with the ranking query and the rendered anchor objective.
        assert_eq!(
            case["fold_objective"].as_str(),
            Some(query),
            "fold_objective pin is the live fold objective, not null"
        );
        let proj = TaskProjection::reduce(&to_native(&events)).unwrap();
        assert_eq!(
            proj.objective, query,
            "the live TaskProjection fold objective matches the pin"
        );
        assert!(
            anchor.contains(&format!("objective: {query}")),
            "rendered anchor objective agrees with the ranking query"
        );
        let ep_msg = view
            .iter()
            .find(|m| m.text.starts_with("<historical-episodes"))
            .unwrap();
        let first_line = ep_msg.text.lines().nth(1).unwrap();
        assert!(
            first_line.starts_with("[1:2]"),
            "the fold-retry episode inlines, got: {first_line}"
        );
    }

    #[test]
    fn tool_budget_coercion_matches_python() {
        // P4: `max(0, int(tool_budget))` — negative clamps to 0, float
        // truncates toward zero, integer passes through, None keeps default.
        let case: Value = serde_json::from_str(BUDGET_COERCION).unwrap();
        for c in case["cases"].as_array().unwrap() {
            let expected = c["expected"].as_u64().unwrap();
            assert_eq!(
                python_tool_budget(Some(&c["input"])),
                Some(expected),
                "coercion of {:?}",
                c["input"]
            );
        }
        assert_eq!(python_tool_budget(None), None, "absent keeps the default");
        assert_eq!(
            python_tool_budget(Some(&Value::Null)),
            None,
            "null keeps the default"
        );
        assert_eq!(
            case["default_when_none"].as_u64().unwrap(),
            RECENT_TOOL_BUDGET
        );
        // The coerced budgets reproduce the pinned retention floor exactly.
        let events = events_from(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/retention_events.json"
        ));
        let grid: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/pager_overflow_v2/retention_grid.json"
        ))
        .unwrap();
        let scratch = MemoryScratch::new();
        for (input, label) in [
            (serde_json::json!(-1), "budget_0"),
            (serde_json::json!(8000.9), "budget_8000"),
        ] {
            let view = materialize(
                &events,
                &scratch,
                python_tool_budget(Some(&input)),
                &MaterializeInputs::default(),
            );
            assert_eq!(
                inline_body_ns(&view, &events),
                grid[label]["inline_body_event_ns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap())
                    .collect::<Vec<_>>(),
                "coerced {input:?} matches the pinned {label} floor"
            );
        }
    }

    #[test]
    fn unicode_head_repr_matches_oracle() {
        // P5: Python repr escapes non-printable Unicode (U+200B -> ​,
        // U+0085 -> \x85) and re \s matches \x1c-\x1f. Pin the oracle Head.
        let case: Value = serde_json::from_str(UNICODE_HEAD).unwrap();
        let body = case["head_body"].as_str().unwrap();
        let head = collapse_whitespace(&truncate_chars(body, 140));
        assert_eq!(
            head,
            case["head_collapsed"].as_str().unwrap(),
            "whitespace collapse matches re.sub(r'\\s+', ' ', ...).strip()"
        );
        assert_eq!(
            python_repr(&head),
            case["head_repr"].as_str().unwrap(),
            "cleared Head repr matches the oracle"
        );
        for c in case["cases"].as_array().unwrap() {
            let input = c["input"].as_str().unwrap();
            assert_eq!(
                python_repr(input),
                c["repr"].as_str().unwrap(),
                "repr of {input:?}"
            );
            assert_eq!(
                collapse_whitespace(input),
                c["collapsed"].as_str().unwrap(),
                "collapse of {input:?}"
            );
        }
    }

    // ---- F4c residuals R1/R2: oracle-derived regression fixtures ------------

    const REPR_CO: &str =
        include_str!("../../../../fixtures/context-memory/f4c_residuals_v1/repr_private_use.json");
    const NESTED_SEP: &str = include_str!(
        "../../../../fixtures/context-memory/f4c_residuals_v1/nested_intent_separators.json"
    );

    #[test]
    fn r1_python_repr_escapes_private_use_co_glyphs() {
        // R1: Nerd Font glyphs live in the Unicode PRIVATE-USE area (Co,
        // U+E000-U+F8FF and the supplementary planes). Python str.isprintable()
        // is False for Co, so repr escapes them (). The earlier curated
        // Cc/Cf/Zs/Zl/Zp table missed Co; the residual doc mislabeled it
        // "unassigned" (Cn) — it is ASSIGNED private-use. Pin the oracle bytes.
        assert_eq!(python_repr("\u{e000}"), "'\\ue000'");
        assert_eq!(python_repr("HEAD \u{e000} GLYPH"), "'HEAD \\ue000 GLYPH'");
        assert_eq!(python_repr("\u{f0000}"), "'\\U000f0000'");
        assert_eq!(python_repr("\u{10fffd}"), "'\\U0010fffd'");
        // The fixture's cleared-Head must match the oracle byte-for-byte.
        let case: Value = serde_json::from_str(REPR_CO).unwrap();
        let events = case["events"].as_array().unwrap().clone();
        let (anchor, slate) = anchor_slate(&events);
        let inputs = MaterializeInputs {
            anchor: Some(&anchor),
            slate: Some(&slate),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let budget = python_tool_budget(case.get("tool_budget"));
        let view = materialize(&events, &MemoryScratch::new(), budget, &inputs);
        assert_eq!(
            view_value(&view),
            case["view"],
            "R1 cleared-Head repr of a private-use glyph matches the oracle"
        );
    }

    #[test]
    fn r2_nested_intent_salvage_matches_information_separators() {
        // R2: the nested-intent salvage regex uses Python `\s`, which matches
        // U+001C..U+001F (information separators). Rust's `\s` does not, so the
        // class must add them explicitly. A truncated inner document whose
        // colon is surrounded by \x1c/\x1f is only reachable via the salvage.
        let raw = "{\"intent\"\u{1c}:\u{1f}\"salvaged nested goal\"}";
        assert_eq!(
            episode_field(Some(&Value::String(raw.to_owned()))),
            "salvaged nested goal"
        );
        let case: Value = serde_json::from_str(NESTED_SEP).unwrap();
        assert_eq!(
            episode_field(case.get("raw_field")),
            case["episode_field_out"].as_str().unwrap(),
            "salvage with information separators matches the oracle"
        );
        let events = case["events"].as_array().unwrap().clone();
        let (anchor, slate) = anchor_slate(&events);
        let inputs = MaterializeInputs {
            anchor: Some(&anchor),
            slate: Some(&slate),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let view = materialize(&events, &MemoryScratch::new(), None, &inputs);
        assert_eq!(
            view_value(&view),
            case["view"],
            "R2 episode view with salvaged nested intent matches the oracle"
        );
    }

    // ---- F4c M3/M4: ONE Python-space predicate for every whitespace seam ----

    #[test]
    fn py_space_predicate_matches_python_isspace_separators() {
        // Rust `char::is_whitespace` (White_Space) excludes U+001C..U+001F;
        // Python `str.isspace()`/`\s`/`split()` include them.
        assert!(is_py_space('\u{1c}'));
        assert!(is_py_space('\u{1d}'));
        assert!(is_py_space('\u{1e}'));
        assert!(is_py_space('\u{1f}'));
        assert!(is_py_space('\u{85}'));
        assert!(is_py_space(' '));
        assert!(!is_py_space('a'));
        assert!(!is_py_space('\u{2026}'));
        // The regex spelling of the SAME set: a boundary class built from
        // PY_SPACE_CLASS matches the separators the char predicate matches.
        let re = regex::Regex::new(&format!("[{PY_SPACE_CLASS}]")).unwrap();
        for c in [
            '\u{1c}', '\u{1d}', '\u{1e}', '\u{1f}', '\u{85}', ' ', '\t', '\n',
        ] {
            assert!(re.is_match(&c.to_string()), "regex class misses {c:?}");
        }
        assert!(!re.is_match("a"));
    }

    #[test]
    fn py_split_normalize_matches_python_str_split_join() {
        // Oracle values recorded under fix1/oracle-out.json m4_pin_normalize
        // (kern/pager.py `" ".join(str(x).split())` semantics).
        let cases = [
            (
                "contract\u{1c}needs\u{1c}two spaces",
                "contract needs two spaces",
            ),
            ("  a  b\tc\nnext", "a b c next"),
            ("keep\u{1f}the\u{1f}pin", "keep the pin"),
            ("nel\u{85}split", "nel split"),
            ("plain   spaces   here", "plain spaces here"),
            ("\u{1c}", ""),
        ];
        for (input, expected) in cases {
            assert_eq!(py_split_normalize(input), expected, "input {input:?}");
        }
        // collapse_whitespace shares the helper (same Python `\s+` set).
        assert_eq!(
            collapse_whitespace("keep\u{1f}the\u{1f}pin"),
            "keep the pin"
        );
    }

    // ---- F4d: verdict_digest + micro_compact (oracle-pinned) --------------

    const VERDICT_CASES: &str =
        include_str!("../../../../fixtures/context-memory/pager_verdict_v1/verdict_cases.json");
    const MICRO_COMPACT_FX: &str =
        include_str!("../../../../fixtures/context-memory/pager_verdict_v1/micro_compact.json");

    #[test]
    fn verdict_digest_matches_oracle() {
        let fixture: Value = serde_json::from_str(VERDICT_CASES).unwrap();
        // The fixture carries the contract constants; a drift between the code
        // and the corpus must fail here (L6: the constants were unread before).
        assert_eq!(
            fixture["constants"]["verdict_cap"].as_u64().unwrap() as usize,
            VERDICT_CAP,
            "fixture verdict_cap matches the code constant"
        );
        assert_eq!(
            fixture["constants"]["verdict_chars"].as_u64().unwrap() as usize,
            VERDICT_CHARS,
            "fixture verdict_chars matches the code constant"
        );
        let cases = fixture["cases"].as_array().unwrap();
        // 25 real session cases + 27 Python-oracle Unicode word-class/boundary
        // cases (H1) + 2 stable-sort tie cases (L6).
        assert_eq!(cases.len(), 54, "the verdict corpus size");
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let expected: Vec<String> = case["digest"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect();
            let got = verdict_digest(text);
            assert_eq!(got, expected, "case n={} name={}", case["n"], case["name"]);
            assert!(got.len() <= VERDICT_CAP);
            assert!(
                got.iter().all(|line| line.chars().count() <= VERDICT_CHARS),
                "verdict lines are char-trimmed to {VERDICT_CHARS}"
            );
        }
        // The 10-body contract golden: exception beats failure; source-echo and
        // metavariables are rejected; pytest E-gutter stripped; cap 3; 240 trim.
        for case in fixture["contract"].as_array().unwrap() {
            let label = case["label"].as_str().unwrap();
            let body = case["body"].as_str().unwrap();
            let expected: Vec<String> = case["verdict"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(verdict_digest(body), expected, "contract body {label}");
        }
        // Python splitlines: U+001C..U+001E split, U+001F does NOT.
        assert_eq!(
            verdict_digest("ValueError: a\u{1c}b"),
            vec!["ValueError: a".to_owned()],
            "U+001C is a Python line boundary"
        );
        assert_eq!(
            verdict_digest("ValueError: a\u{1f}b"),
            vec!["ValueError: a\u{1f}b".to_owned()],
            "U+001F is not a Python line boundary"
        );
        // `ERROR:` only matches when a word character follows the colon.
        assert!(verdict_digest("ERROR:").is_empty());
        assert!(verdict_digest("ERROR: bad").is_empty());
        assert_eq!(verdict_digest("ERROR:bad"), vec!["ERROR:bad".to_owned()]);
        // The exception test runs BEFORE the metavar guard (genuine repr kept).
        assert_eq!(
            verdict_digest("StylesheetParseError: <Errors object at 0x7f>"),
            vec!["StylesheetParseError: <Errors object at 0x7f>".to_owned()]
        );
        // `_CODE_LINE` suppresses source read back as a failure.
        assert!(verdict_digest("FAILED x - assert 1 == 2").is_empty());
        // Digest suffix bytes, including the double space produced when empty.
        assert_eq!(digest_suffix(&[]), "");
        assert_eq!(
            digest_suffix(&["A: x".to_owned(), "B: y".to_owned()]),
            " · VERDICT: A: x · B: y"
        );
    }

    /// H1: Python `\w` is `str.isalnum()` + `_` (general categories L, Nd, Nl,
    /// No) and Python `\b` follows that set — NOT Rust's `\w`
    /// (Alphabetic + M + Nd + Pc + Join_Control). The 27 fixture cases below
    /// pin every direction of the hole: combining marks (Mn), spacing marks
    /// (Mc), connector punctuation (Pc), join controls (ZWJ), other numbers
    /// (No: ½ and ²), letter numbers (Nl: Ⅻ), a mark after a source-echo
    /// keyword, the `ERROR:` colon boundary, pytest E-gutter stripping, and
    /// bucket precedence where a fake exception must lose to a real failure.
    /// The 400-case seeded fuzz corpus is the randomized counterpart against
    /// the live Python oracle (fixpass/fixa/gen_fuzz.py, seed 20261114).
    #[test]
    fn verdict_digest_python_word_class_and_boundaries() {
        let fixture: Value = serde_json::from_str(VERDICT_CASES).unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        let names: Vec<&str> = cases
            .iter()
            .map(|case| case["name"].as_str().unwrap())
            .collect();
        // The reviewed shapes must all be present by name (a truncated fixture
        // must not silently weaken the regression).
        for required in [
            "mn_fake_exception",
            "mn_failed_tail",
            "mn_summary_tail",
            "pc_fake_exception",
            "pc_failed_tail",
            "pc_summary_tail",
            "zwj_fake_exception",
            "zwj_failed_tail",
            "zwj_summary_tail",
            "no_fake_exception",
            "no_failed_tail",
            "no_summary_tail",
            "no_sup2_fake_exception",
            "no_sup2_failed_tail",
            "no_sup2_summary_tail",
            "mn_source_echo_raise",
            "mn_precedence_real_failure_wins",
            "mc_fake_exception",
            "mc_failed_tail",
            "mc_summary_tail",
            "nl_fake_exception",
            "nl_failed_tail",
            "nl_summary_tail",
            "mn_source_echo_except",
            "mn_error_colon_no_boundary",
            "mn_e_gutter_exception",
            "plain_unicode_exception_still_kept",
        ] {
            assert!(names.contains(&required), "missing case {required}");
        }
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let expected: Vec<String> = case["digest"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(
                verdict_digest(text),
                expected,
                "unicode case {}",
                case["name"]
            );
        }
        let fuzz = fixture["unicode_fuzz"]["cases"].as_array().unwrap();
        assert_eq!(fuzz.len(), 400, "the seeded fuzz corpus size");
        for case in fuzz {
            let text = case["text"].as_str().unwrap();
            let expected: Vec<String> = case["digest"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(
                verdict_digest(text),
                expected,
                "fuzz i={} text={text:?}",
                case["i"]
            );
        }
    }

    /// L6: Python `sorted(dict.fromkeys(picked), key=lambda s: -len(s))` is a
    /// STABLE sort, so equal-length verdicts keep first-appearance order. The
    /// four-line case appears in reverse-lexicographic order, so any content
    /// tie-break (the plausible alternative to the stable call) changes the
    /// emitted bytes.
    #[test]
    fn verdict_digest_stable_sort_tie_keeps_first_appearance() {
        let fixture: Value = serde_json::from_str(VERDICT_CASES).unwrap();
        let case = fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == "stable_sort_tie_four_equal")
            .expect("stable-sort tie case");
        let text = case["text"].as_str().unwrap();
        assert_eq!(
            verdict_digest(text),
            vec![
                "FAILED test_d - x".to_owned(),
                "FAILED test_c - x".to_owned(),
                "FAILED test_b - x".to_owned(),
            ],
            "equal-length verdicts keep appearance order through the cap"
        );
        // Every tied line has the same char length, so the sort key cannot
        // explain the order: it is the stable first-appearance tie-break.
        let lens: Vec<usize> = text.lines().map(|line| line.chars().count()).collect();
        assert!(lens.windows(2).all(|w| w[0] == w[1]), "all four lines tie");

        // The 33-line mixed-length corpus is the unstable-sort killer: the
        // first three emitted verdicts are the longest lines (34 chars), and
        // Rust's `sort_unstable_by_key(Reverse(len))` reorders them relative
        // to first-appearance order on THIS corpus. A 2- or 4-element tie is
        // insertion-sorted and would not expose the mutation.
        let case = fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == "stable_sort_tie_33_lines")
            .expect("33-line tie case");
        let text = case["text"].as_str().unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 33);
        let expected: Vec<String> = case["digest"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            verdict_digest(text),
            expected,
            "stable first-appearance order survives the cap on a large tie corpus"
        );
        let longest = lines.iter().map(|line| line.chars().count()).max().unwrap();
        let kept: Vec<&&str> = lines
            .iter()
            .filter(|line| line.chars().count() == longest)
            .collect();
        assert!(kept.len() > 3, "more tied-longest lines than the cap");
        assert_eq!(
            expected,
            kept[..3]
                .iter()
                .map(|line| (**line).to_owned())
                .collect::<Vec<String>>(),
            "the cap keeps the FIRST three appearance-ordered longest lines"
        );
    }

    #[test]
    fn micro_compact_idempotent_and_ratio_bar() {
        let fixture: Value = serde_json::from_str(MICRO_COMPACT_FX).unwrap();
        // L6/M6: read the fixture's contract constants and require the code to
        // agree; the gate test below uses the same values (never literals).
        let min_chars = fixture["min_chars"].as_u64().unwrap() as usize;
        assert_eq!(
            min_chars, MICRO_COMPACT_MIN_CHARS,
            "fixture min_chars matches the code constant"
        );
        let clear_min_ratio = fixture["clear_min_ratio"].as_f64().unwrap();
        assert_eq!(
            clear_min_ratio, CLEAR_MIN_RATIO,
            "fixture clear_min_ratio matches the code constant"
        );
        assert_eq!(
            fixture["expected"]["clear_min_ratio"].as_f64().unwrap(),
            CLEAR_MIN_RATIO
        );
        assert_eq!(
            fixture["expected"]["min_chars"].as_u64().unwrap() as usize,
            MICRO_COMPACT_MIN_CHARS
        );
        assert_eq!(
            fixture["expected"]["mark_cleared"].as_str().unwrap(),
            MARK_CLEARED
        );
        let events: Vec<Value> = fixture["events"].as_array().unwrap().clone();
        let before = serde_json::to_string(&events).unwrap();
        let scratch = MemoryScratch::new();
        let mut view = materialize(&events, &scratch, None, &MaterializeInputs::default());
        let protect_n = fixture["protect_n"].as_i64().unwrap();
        let first = micro_compact(&mut view, &events, &scratch, protect_n, min_chars);
        assert_eq!(first.cleared, 5, "oracle cleared count");
        assert!(first.cleared_chars > 0);
        let expected: Vec<String> = fixture["expected_tool_texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .unwrap()
                    .replace("<SESSION_DIR>/scratch/", "<HOME>/sessions/<SID>/scratch/")
            })
            .collect();
        assert_eq!(
            tool_texts(&view),
            expected,
            "placeholders byte-identical (verdict suffix, two-space seams)"
        );
        // Idempotent on re-projection: MARK_CLEARED / pointer / dedup markers skip.
        let second = micro_compact(&mut view, &events, &scratch, protect_n, min_chars);
        assert_eq!(second.cleared, 0, "second pass is a no-op");
        // Every cleared placeholder carries its VERDICT.
        let cleared_messages: Vec<&PagerMessage> = view
            .iter()
            .filter(|m| m.text.contains(MARK_CLEARED))
            .collect();
        assert_eq!(cleared_messages.len(), 5);
        assert!(
            cleared_messages
                .iter()
                .all(|m| m.text.contains(" · VERDICT: ")),
            "the placeholder keeps the verdict (h194-m)"
        );
        // The newest result is protected working memory (action-n age keys).
        let newest_n = fixture["newest_n"].as_u64().unwrap();
        let newest_cid = events
            .iter()
            .find(|ev| {
                ev.get("kind").and_then(Value::as_str) == Some("tool_result")
                    && ev.get("n").and_then(Value::as_u64) == Some(newest_n)
            })
            .and_then(|ev| ev.get("call_id"))
            .and_then(Value::as_str)
            .unwrap()
            .to_owned();
        let newest = view
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some(newest_cid.as_str()))
            .unwrap();
        assert!(!newest.text.contains(MARK_CLEARED), "newest result kept");
        assert!(newest.text.contains("RuntimeError:"), "newest verdict kept");
        // CLEAR_MIN_RATIO: a modest body stays inline (clearing must earn its keep).
        let modest = view
            .iter()
            .find(|m| m.text.contains("ALL_OK") && m.text.chars().count() > 240)
            .expect("modest body still inline");
        assert!(!modest.text.contains(MARK_CLEARED));
        // Fail-open: a failing spill keeps every body inline and clears nothing.
        let mut fail_view = materialize(&events, &scratch, None, &MaterializeInputs::default());
        let failed = micro_compact(
            &mut fail_view,
            &events,
            &FailingScratch,
            protect_n,
            min_chars,
        );
        assert_eq!(failed.cleared, 0, "failed spill is fail-open");
        assert!(fail_view.iter().all(|m| !m.text.contains(MARK_CLEARED)));
        // min_chars boundary: len 240 is kept; protect_n <= 0 disables the pass.
        let action = serde_json::json!({
            "n": 1, "kind": "action", "call_id": "c1", "name": "exec",
            "arguments": {"cmd": "x"}
        });
        let mut boundary = vec![PagerMessage::tool("c1", "x".repeat(min_chars))];
        let at_floor = micro_compact(&mut boundary, &[action], &scratch, 2, min_chars);
        assert_eq!(at_floor.cleared, 0, "len min_chars is not cleared");
        let mut disabled = view.clone();
        let off = micro_compact(&mut disabled, &events, &scratch, 0, min_chars);
        assert_eq!(off.cleared, 0, "protect_n <= 0 disables the pass");
        // C13/I7: journal bytes unchanged by the render-only pass.
        assert_eq!(serde_json::to_string(&events).unwrap(), before);
    }

    #[test]
    fn run1_b_micro_compact_matches_oracle() {
        // H3: the embedded run1 §B_micro_compact case (probe_f4_output.json,
        // sha256 8790d6ba…). The fixture carries the expectations but no
        // events; reconstruct them exactly as `probe_f4.py` built its
        // `f4microcompact1` session (meta + 4 q/call_pair exchanges + the
        // protected newest exchange). protect_n = the newest ACTION event n.
        let fixture: Value = serde_json::from_str(MICRO_COMPACT_FX).unwrap();
        let case = &fixture["run1_b_micro_compact"];
        let body0 = format!(
            "exit=0\n{}AttributeError: property 'name' of 'ToolCard' object has no setter\n",
            "line of output\n".repeat(120)
        );
        assert_eq!(body0.len(), 1874, "the oracle's 1,874-byte body");
        let bodies = [
            body0,
            "exit=1\nTraceback (most recent call last):\n  File \"x.py\", line 1, in <module>\nModuleNotFoundError: No module named 'cairosvg'\n".to_owned(),
            format!("small body under the ratio bar {}", "s".repeat(400)),
            "exit=0\nALL_OK 12 passed\n".to_owned(),
        ];
        let newest = format!("newest result {}", "n".repeat(1500));
        let mut events: Vec<Value> = vec![
            serde_json::json!({"n": 0, "kind": "meta", "cwd": ".", "parent": null, "model": null}),
        ];
        let pair = |events: &mut Vec<Value>, base: u64, cid: &str, body: &str| {
            events.push(
                serde_json::json!({"n": base, "kind": "user", "text": format!("q{}", base / 5)}),
            );
            events.push(serde_json::json!({
                "n": base + 1, "kind": "assistant", "text": "",
                "tool_calls": [{"id": cid, "name": "exec", "arguments": {"path": "probe.py"}}]
            }));
            events.push(serde_json::json!({
                "n": base + 2, "kind": "action", "call_id": cid, "name": "exec",
                "arguments": {"path": "probe.py"}
            }));
            events.push(serde_json::json!({
                "n": base + 3, "kind": "tool_result", "call_id": cid, "name": "exec",
                "status": "succeeded", "text": body, "path": "probe.py"
            }));
        };
        for (index, body) in bodies.iter().enumerate() {
            pair(
                &mut events,
                1 + 5 * index as u64,
                &format!("g{index}"),
                body,
            );
        }
        pair(&mut events, 17, "gnew", &newest);
        assert_eq!(events.len(), 21);
        let protect_n = events[events.len() - 2]["n"].as_i64().unwrap();
        assert_eq!(protect_n, 19, "protect_n = the newest action event n");
        assert_eq!(protect_n, case["protect_n"].as_i64().unwrap());

        let scratch = MemoryScratch::new();
        let mut view = materialize(
            &events,
            &scratch,
            Some(200_000),
            &MaterializeInputs::default(),
        );
        let before = serde_json::to_string(&events).unwrap();
        let first = micro_compact(&mut view, &events, &scratch, protect_n, 240);
        assert_eq!(
            first.cleared,
            case["cleared_first_pass"].as_u64().unwrap() as usize,
            "run1 §B: exactly one old body clears"
        );
        assert_eq!(first.cleared_chars, 1874, "the cleared char mass");
        let expected: Vec<String> = case["tool_texts_after"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            tool_texts(&view),
            expected,
            "run1 §B placeholder bytes (ev:3, target probe.py, 1,874 bytes, \
             two-space seams, AttributeError verdict) and the 4 kept bodies"
        );
        let second = micro_compact(&mut view, &events, &scratch, protect_n, 240);
        assert_eq!(
            second.cleared,
            case["cleared_second_pass_idempotent"].as_u64().unwrap() as usize,
            "run1 §B second pass is idempotent"
        );
        assert_eq!(first.cleared, 1);
        // C13/I7: the journal bytes are untouched by the render-only pass.
        assert_eq!(serde_json::to_string(&events).unwrap(), before);
        assert_eq!(case["journal_bytes_unchanged"].as_bool(), Some(true));
    }

    /// M6: the micro-compact ratio gate, `min_chars` boundary, ACTION-event age
    /// key and char-vs-byte semantics are pinned against Python-oracle values.
    /// Each case is an inverse-mutation kill:
    ///   * `ratio_exact_equality_clears` / `ratio_one_char_under_refuses` —
    ///     placeholder == 0.75 x body clears (strict `>`), one char under
    ///     refuses; `>` -> `>=` refuses the first, and CLEAR_MIN_RATIO -> 0.5
    ///     refuses it too.
    ///   * `ratio_060_clears` — 0.6 clears; a 0.5 threshold refuses it.
    ///   * `ratio_090_refuses` — 0.9 is kept; a 1.0 threshold clears it.
    ///   * `min_chars_1200_equal_kept` / `_plus_one_clears` — `<=` keeps the
    ///     exact boundary; `<` (or a hardcoded 1000) clears it.
    ///   * `age_key_action_n_between_clears` / `protect_n_equal_action_n_kept`
    ///     — protect_n sits between the ACTION n and its receipt n, so a
    ///     receipt-keyed or `n + 1 >= protect_n` port clears nothing.
    ///   * `non_ascii_*` — the gate and the reported size use Python `len()`
    ///     (CHARACTERS): the 300-char/600-byte body is refused while the
    ///     600-char/1200-byte body clears and prints "600 bytes"; a
    ///     `chars().count()` -> `len()` mutation flips both.
    #[test]
    fn micro_compact_gate_boundaries_age_key_and_charset() {
        let fixture: Value = serde_json::from_str(MICRO_COMPACT_FX).unwrap();
        let cases = fixture["gate_cases"].as_array().unwrap();
        assert_eq!(cases.len(), 12, "gate-case corpus size");
        let scratch = MemoryScratch::new();
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let body = case["body"].as_str().unwrap();
            let action_n = case["action_n"].as_i64().unwrap();
            let protect_n = case["protect_n"].as_i64().unwrap();
            let min_chars = case["min_chars"].as_u64().unwrap() as usize;
            let target = case["target"].as_str().unwrap();
            let body_chars = body.chars().count();
            assert_eq!(
                body_chars,
                case["body_chars"].as_u64().unwrap() as usize,
                "case {name}: fixture body size"
            );
            let arguments = if target.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::json!({"cmd": target})
            };
            let mut events = vec![serde_json::json!({
                "n": action_n, "kind": "action", "call_id": "c1", "name": "exec",
                "arguments": arguments,
            })];
            if let Some(result_n) = case["result_n"].as_i64() {
                events.push(serde_json::json!({
                    "n": result_n, "kind": "tool_result", "call_id": "c1",
                    "name": "exec", "status": "succeeded", "text": body
                }));
            }
            let mut view = vec![PagerMessage::tool("c1", body)];
            let result = micro_compact(&mut view, &events, &scratch, protect_n, min_chars);
            assert_eq!(
                result.cleared,
                case["cleared"].as_u64().unwrap() as usize,
                "case {name}: cleared decision"
            );
            if let Some(placeholder) = case["placeholder"].as_str() {
                assert_eq!(view[0].text, placeholder, "case {name}: placeholder bytes");
                assert_eq!(
                    view[0].text.chars().count(),
                    case["placeholder_chars"].as_u64().unwrap() as usize,
                    "case {name}: placeholder char length"
                );
            } else {
                assert_eq!(view[0].text, body, "case {name}: body stays inline");
            }
            if name == "ratio_exact_equality_clears" {
                // The correctness of this case is arithmetic, not a magic body:
                // the placeholder sits EXACTLY at 0.75 x the body char count and
                // the strict `>` gate still clears it.
                let placeholder_chars = view[0].text.chars().count() as u64;
                assert_eq!(
                    placeholder_chars * 4,
                    case["body_chars"].as_u64().unwrap() * 3,
                    "the exact-equality case sits at P == 0.75 * body"
                );
            }
            if name == "non_ascii_chars_gate_refuses" {
                assert_eq!(body.len(), 2 * body_chars, "two bytes per char");
                assert_eq!(view[0].text, body, "kept inline under the char gate");
            }
            if name == "non_ascii_clears_reports_chars" {
                assert_eq!(body.len(), 2 * body_chars, "two bytes per char");
                assert!(
                    view[0].text.contains("— 1,200 bytes ->"),
                    "the placeholder reports the real UTF-8 byte count, got {}",
                    view[0].text
                );
            }
            if name == "age_key_action_n_between_clears" {
                let result_n = case["result_n"].as_i64().unwrap();
                assert!(
                    action_n < protect_n && protect_n <= result_n,
                    "case {name}: protect_n sits between the action n and its receipt n"
                );
            }
        }
    }

    #[test]
    fn micro_compact_to_target_stops_at_the_stop_target_oldest_first() {
        let scratch = MemoryScratch::new();
        let mut events = Vec::new();
        let mut view = Vec::new();
        for i in 0..5_u64 {
            let call_id = format!("c{i}");
            events.push(serde_json::json!({
                "n": i * 2 + 1, "kind": "action", "call_id": call_id, "name": "exec",
                "arguments": {"cmd": format!("cmd{i}")},
            }));
            events.push(serde_json::json!({
                "n": i * 2 + 2, "kind": "tool_result", "call_id": call_id,
                "name": "exec", "status": "succeeded",
                "text": format!("{}{}", (b'a' + i as u8) as char, "x".repeat(1999)),
            }));
            view.push(PagerMessage::tool(
                &call_id,
                format!("{}{}", (b'a' + i as u8) as char, "x".repeat(1999)),
            ));
        }
        // protect_n = 9: action n=9 (last exchange) is protected; the
        // first four bodies (2000 chars each, 10000 total) are eligible.
        // Stop at 7000 total chars: two oldest clears (net ~1700 each)
        // reach the band; the third is never touched.
        let result = micro_compact_to_target(
            &mut view,
            &events,
            &scratch,
            9,
            1000,
            7000,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
        );
        assert_eq!(result.cleared, 2);
        assert_eq!(result.cleared_chars, 4000);
        assert!(result.placeholder_chars > 0 && result.placeholder_chars < 4000);
        assert!(view[0].text.contains(MARK_CLEARED));
        assert!(view[1].text.contains(MARK_CLEARED));
        assert!(view[2].text.starts_with('c'));
        assert!(view[3].text.starts_with('d'));
        assert!(
            view[4].text.starts_with('e'),
            "protected newest body intact"
        );
        // Deterministic reapplication: identical input, identical outcome.
        let mut view2 = Vec::new();
        for i in 0..5_u64 {
            view2.push(PagerMessage::tool(
                &format!("c{i}"),
                format!("{}{}", (b'a' + i as u8) as char, "x".repeat(1999)),
            ));
        }
        let result2 = micro_compact_to_target(
            &mut view2,
            &events,
            &scratch,
            9,
            1000,
            7000,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
        );
        assert_eq!(result2, result);
        assert_eq!(
            view2.iter().map(|m| m.text.clone()).collect::<Vec<_>>(),
            view.iter().map(|m| m.text.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn micro_compact_forced_selection_reapplies_without_extending_under_target() {
        let scratch = MemoryScratch::new();
        let mut events = Vec::new();
        for i in 0..5_u64 {
            let call_id = format!("c{i}");
            events.push(serde_json::json!({
                "n": i * 2 + 1, "kind": "action", "call_id": call_id, "name": "exec",
                "arguments": {"cmd": format!("cmd{i}")},
            }));
            events.push(serde_json::json!({
                "n": i * 2 + 2, "kind": "tool_result", "call_id": call_id,
                "name": "exec", "status": "succeeded",
                "text": format!("{}{}", (b'a' + i as u8) as char, "x".repeat(1999)),
            }));
        }
        let fresh_view = || {
            (0..5_u64)
                .map(|i| {
                    PagerMessage::tool(
                        &format!("c{i}"),
                        format!("{}{}", (b'a' + i as u8) as char, "x".repeat(1999)),
                    )
                })
                .collect::<Vec<_>>()
        };
        // Previous selection {c0, c1} journaled; total (10000) already
        // under the stop target: forced bodies re-clear, nothing extends.
        let forced: std::collections::HashSet<String> =
            ["c0".to_owned(), "c1".to_owned()].into_iter().collect();
        let mut view = fresh_view();
        let result = micro_compact_to_target(
            &mut view,
            &events,
            &scratch,
            9,
            1000,
            10_000,
            &forced,
            &std::collections::HashSet::new(),
        );
        assert_eq!(result.cleared, 2);
        assert!(view[0].text.contains(MARK_CLEARED));
        assert!(view[1].text.contains(MARK_CLEARED));
        assert!(view[2].text.starts_with('c'), "no extension under target");
        assert!(view[3].text.starts_with('d'));
        assert!(
            view[4].text.starts_with('e'),
            "protected newest body intact"
        );
    }

    #[test]
    fn micro_compact_native_receipt_placeholder_uses_tool_name_and_utf8_bytes() {
        let scratch = MemoryScratch::new();
        let body = "é".repeat(800);
        let events = vec![
            // Faithful native pair (tools/receipt.rs writer shapes): BOTH
            // rows carry `tool`, neither carries `name`.
            serde_json::json!({
                "n": 1, "kind": "action", "call_id": "c1", "tool": "exec",
                "arguments": {"cmd": "x"},
            }),
            serde_json::json!({
                "n": 2, "kind": "tool_result", "call_id": "c1", "tool": "exec",
                "status": "succeeded", "text": body,
            }),
        ];
        let mut view = vec![PagerMessage::tool("c1", &body)];
        let result = micro_compact(&mut view, &events, &scratch, 5, 100);
        assert_eq!(result.cleared, 1);
        assert!(
            view[0].text.contains("tool `exec`"),
            "native placeholder names the tool: {}",
            view[0].text
        );
        assert!(
            view[0].text.contains("— 1,600 bytes ->"),
            "placeholder reports real UTF-8 bytes (800 chars × 2): {}",
            view[0].text
        );
    }

    /// H1 propagation: the micro-compact placeholder embeds `verdict_digest`.
    /// The fixture body's only verdict-shaped line is `Value<Mn>Error: ...`,
    /// which Python does NOT report (the combining mark is a non-word char, so
    /// the class name ends before `Error`). The Rust placeholder must therefore
    /// carry NO `VERDICT:` — inventing one is the failure the oracle calls
    /// worse than missing — while the control body with a real `ValueError:`
    /// keeps its verdict.
    #[test]
    fn micro_compact_placeholder_never_invents_unicode_verdict() {
        let fixture: Value = serde_json::from_str(MICRO_COMPACT_FX).unwrap();
        let cases = fixture["gate_cases"].as_array().unwrap();
        let get = |name: &str| {
            cases
                .iter()
                .find(|case| case["name"] == name)
                .expect("gate case")
        };
        let scratch = MemoryScratch::new();
        let events = vec![serde_json::json!({
            "n": 5, "kind": "action", "call_id": "c1", "name": "exec",
            "arguments": {"cmd": "xxx"}
        })];
        let fake = get("unicode_word_class_no_verdict");
        let body = fake["body"].as_str().unwrap();
        assert!(
            verdict_digest(body).is_empty(),
            "the Python oracle reports no verdict for the fake-exception body"
        );
        let mut view = vec![PagerMessage::tool("c1", body)];
        let result = micro_compact(
            &mut view,
            &events,
            &scratch,
            fake["protect_n"].as_i64().unwrap(),
            fake["min_chars"].as_u64().unwrap() as usize,
        );
        assert_eq!(result.cleared, 1, "the body is still cleared");
        assert_eq!(view[0].text, fake["placeholder"].as_str().unwrap());
        assert!(
            !view[0].text.contains("VERDICT"),
            "the placeholder must not invent a verdict: {}",
            view[0].text
        );
        // Control: the same shape with a REAL exception keeps its verdict.
        let real = get("unicode_control_real_verdict");
        let real_body = real["body"].as_str().unwrap();
        assert_eq!(
            verdict_digest(real_body),
            vec!["ValueError: bad hex color".to_owned()]
        );
        let mut real_view = vec![PagerMessage::tool("c1", real_body)];
        micro_compact(
            &mut real_view,
            &events,
            &scratch,
            real["protect_n"].as_i64().unwrap(),
            real["min_chars"].as_u64().unwrap() as usize,
        );
        assert!(
            real_view[0]
                .text
                .contains(" · VERDICT: ValueError: bad hex color"),
            "the control body keeps its real verdict: {}",
            real_view[0].text
        );
    }

    #[test]
    fn probe_session_validation_mirrors_journal_rules_and_rejects_traversal() {
        // Same rules as storage/journal.rs::validate_session_id.
        assert!(validate_probe_session("fixture").is_ok());
        assert!(validate_probe_session("rust-child_2").is_ok());
        assert!(validate_probe_session(&"a".repeat(120)).is_ok());
        for bad in [
            "",
            &"a".repeat(121),
            "../../../../home/marty/.kern/sessions/x",
            "a/b",
            "a\\b",
            "a.b",
            "..",
            "sess ion",
        ] {
            let error = validate_probe_session(bad).expect_err(bad);
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    #[test]
    fn py_display_renders_python_float_str() {
        // H2-R2: every expected string is `repr(value)` from the live oracle
        // (`.venv/bin/python -I` with a disposable KEPIK_HOME), covering the
        // full 27-shape sweep: the nine zmij divergences plus the controls.
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (-1.0, "-1.0"),
            (2.5, "2.5"),
            (100.0, "100.0"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1e-4, "0.0001"),
            // zmij renders these fixed/unpadded; Python uses scientific with
            // a two-digit exponent.
            (1e-5, "1e-05"),
            (1e-6, "1e-06"),
            (1e-7, "1e-07"),
            (9.999e-5, "9.999e-05"),
            (1.5e-5, "1.5e-05"),
            (1.5e-6, "1.5e-06"),
            (1.5e-9, "1.5e-09"),
            (1.5e-10, "1.5e-10"),
            (1e-300, "1e-300"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (std::f64::consts::PI, "3.141592653589793"),
            (1.2345678901234567, "1.2345678901234567"),
            (123456789012345.6, "123456789012345.6"),
            (2.5e-7, "2.5e-07"),
            (1e20, "1e+20"),
            (1e300, "1e+300"),
            (-2.5e-5, "-2.5e-05"),
            // Shortest-tie case (H2-R2): Python dtoa and zmij both pick .2;
            // Rust std's Display/LowerExp picks .3. The digits must come from
            // zmij, never from std formatting.
            (f64::from_bits(0x431d_663b_5b34_78d9), "2068794860969526.2"),
        ];
        for (value, expected) in cases {
            assert_eq!(
                py_display(Some(&serde_json::json!(value))),
                *expected,
                "Python str({value:?})"
            );
        }
        // A JSON integer is a Python int, never a float: plain digits.
        assert_eq!(py_display(Some(&serde_json::json!(5))), "5");
        assert_eq!(
            py_display(Some(&serde_json::json!(1_000_000_000_000_000_i64))),
            "1000000000000000"
        );
        // Invalid JSON cannot carry non-finite values; direct callers still
        // get a total function.
        assert_eq!(
            py_number_str(&serde_json::Number::from_f64(1.5).unwrap()),
            "1.5"
        );
    }

    #[test]
    fn materialize_skips_trailing_empty_and_thinking_only_assistant_rows() {
        let events = vec![
            serde_json::json!({"n": 0, "kind": "objective", "text": "goal"}),
            serde_json::json!({"n": 1, "kind": "user", "text": "hello"}),
            serde_json::json!({"n": 2, "kind": "assistant", "text": "", "thinking": "silent thought"}),
            serde_json::json!({"n": 3, "kind": "assistant", "text": ""}),
        ];
        let msgs = materialize(
            &events,
            &FailingScratch,
            None,
            &MaterializeInputs::default(),
        );
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[0].text, "hello");
    }

    #[test]
    fn load_skill_results_are_protected_and_exec_kepik_output_handles_preserved() {
        let skill_body = format!("Skill playbook:\n{}", "step ".repeat(500));
        let exec_body = format!(
            "output prefix {}\n[... output truncated; retrieve without re-running: read {{\"path\":\"kepik-output://process-42\",\"offset\":10}} ...]",
            "line\n".repeat(400)
        );
        let events = vec![
            serde_json::json!({
                "n": 0, "kind": "assistant", "text": "",
                "tool_calls": [{"id": "c_skill", "name": "load_skill", "arguments": {"name": "blender"}}]
            }),
            serde_json::json!({
                "n": 1, "kind": "action", "call_id": "c_skill", "name": "load_skill",
                "arguments": {"name": "blender"}
            }),
            serde_json::json!({
                "n": 2, "kind": "tool_result", "protocol": crate::tools::model::TOOL_RESULT_PROTOCOL,
                "call_id": "c_skill", "tool": "load_skill", "status": "succeeded", "text": skill_body
            }),
            serde_json::json!({
                "n": 3, "kind": "assistant", "text": "",
                "tool_calls": [{"id": "c_exec", "name": "exec", "arguments": {"cmd": "cargo test"}}]
            }),
            serde_json::json!({
                "n": 4, "kind": "action", "call_id": "c_exec", "name": "exec",
                "arguments": {"cmd": "cargo test"}
            }),
            serde_json::json!({
                "n": 5, "kind": "tool_result", "protocol": crate::tools::model::TOOL_RESULT_PROTOCOL,
                "call_id": "c_exec", "tool": "exec", "status": "succeeded", "text": exec_body
            }),
            serde_json::json!({
                "n": 6, "kind": "assistant", "text": "",
                "tool_calls": [{"id": "c_read", "name": "read", "arguments": {"path": "a.rs"}}]
            }),
            serde_json::json!({
                "n": 7, "kind": "action", "call_id": "c_read", "name": "read",
                "arguments": {"path": "a.rs"}
            }),
            serde_json::json!({
                "n": 8, "kind": "tool_result", "protocol": crate::tools::model::TOOL_RESULT_PROTOCOL,
                "call_id": "c_read", "tool": "read", "status": "succeeded", "text": "x".repeat(2000)
            }),
        ];
        let scratch = MemoryScratch::new();
        // Tiny budget (100 chars): load_skill stays full, exec is evicted with kepik-output:// preserved.
        let msgs = materialize(&events, &scratch, Some(100), &MaterializeInputs::default());
        let skill_msg = msgs
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c_skill"))
            .unwrap();
        assert_eq!(skill_msg.text, skill_body);
        let exec_msg = msgs
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c_exec"))
            .unwrap();
        assert!(exec_msg.text.contains("old tool result cleared"));
        assert!(exec_msg.text.contains("kepik-output://process-42"));

        // Also test micro_compact directly when exec is inline and compacted later.
        let mut full_msgs = materialize(
            &events,
            &scratch,
            Some(100_000),
            &MaterializeInputs::default(),
        );
        let mc = micro_compact(&mut full_msgs, &events, &scratch, 99, 240);
        assert!(mc.cleared >= 1);
        let skill_after_mc = full_msgs
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c_skill"))
            .unwrap();
        assert_eq!(skill_after_mc.text, skill_body);
        let exec_after_mc = full_msgs
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c_exec"))
            .unwrap();
        assert!(exec_after_mc.text.contains(MARK_CLEARED));
        assert!(exec_after_mc.text.contains("kepik-output://process-42"));
    }
}
